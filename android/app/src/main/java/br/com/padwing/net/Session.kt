package br.com.padwing.net

import android.content.res.Resources
import android.os.Build
import br.com.padwing.R
import android.os.Process
import android.util.Log
import android.view.Surface
import br.com.padwing.data.PairedHost
import br.com.padwing.data.Store
import br.com.padwing.proto.ByeReason
import br.com.padwing.proto.Crypto
import br.com.padwing.proto.FrameDecoder
import br.com.padwing.proto.FrameSlot
import br.com.padwing.proto.Message
import br.com.padwing.proto.PROTOCOL_VERSION
import br.com.padwing.proto.Reassembler
import br.com.padwing.proto.TouchPoint
import br.com.padwing.proto.VIDEO_PORT
import br.com.padwing.proto.Video
import br.com.padwing.proto.VideoCipher
import br.com.padwing.video.DecoderSupport
import br.com.padwing.video.VideoDecoder
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.ConnectException
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.NoRouteToHostException
import java.net.Socket
import java.net.SocketTimeoutException
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import javax.net.ssl.SSLException
import javax.net.ssl.SSLSocket

private const val TAG = "PadwingSession"

/** [shortFp]: first 16 hex chars of the certificate hash, as announced over mDNS (optional). */
data class HostTarget(val address: String, val port: Int, val hostId: String?, val name: String, val shortFp: String? = null)

data class DisplayInfo(val width: Int, val height: Int, val dpi: Int, val refreshHz: Int)

enum class Step { CONNECTING, CREATING_SCREEN, STARTING_VIDEO }

sealed interface SessionState {
    data class Connecting(val hostName: String, val step: Step) : SessionState
    data class NeedPin(val hostName: String, val attemptsLeft: Int, val wrong: Boolean) : SessionState
    data class Streaming(val hostName: String, val width: Int, val height: Int, val codec: String, val firstFrame: Boolean) : SessionState
    data class Reconnecting(val hostName: String, val sinceMs: Long) : SessionState
    data class Failed(val message: String, val canRetry: Boolean) : SessionState
    data object Ended : SessionState
}

data class LiveStats(
    val fps: Int = 0,
    val mbps: Float = 0f,
    val latencyMs: Int = 0,
    val rttMs: Float = 0f,
    val decoder: String = "",
    /** 2 good, 1 fair, 0 poor */
    val quality: Int = 2,
    val dropped: Int = 0,
)

private class Fatal(msg: String, val canRetry: Boolean = false) : Exception(msg)
private class HostBye(msg: String, val canRetry: Boolean) : Exception(msg)

/**
 * One connection to a computer, from TLS handshake to video, with automatic
 * reconnection after a short network loss.
 */
class Session(
    private val res: Resources,
    private val store: Store,
    val target: HostTarget,
    private val deviceName: String,
    private val displayInfo: () -> DisplayInfo,
    private val listener: Listener,
) {
    interface Listener {
        fun onStreamingChanged(active: Boolean)
    }

    private val _state = MutableStateFlow<SessionState>(SessionState.Connecting(target.name, Step.CONNECTING))
    val state: StateFlow<SessionState> = _state
    private val _stats = MutableStateFlow(LiveStats())
    val stats: StateFlow<LiveStats> = _stats

    @Volatile private var stopped = false
    @Volatile private var socket: SSLSocket? = null
    @Volatile private var out: OutputStream? = null
    private val outLock = Any()
    private val writer = Executors.newSingleThreadExecutor { r -> Thread(r, "padwing-tx") }
    private val pins = LinkedBlockingQueue<String>()
    @Volatile private var hostName = target.name

    // surface handoff
    private val surfaceLock = Object()
    @Volatile private var surface: Surface? = null

    // video
    private val decoder = VideoDecoder(object : VideoDecoder.Listener {
        override fun onFirstFrame() {
            val s = _state.value
            if (s is SessionState.Streaming) _state.value = s.copy(firstFrame = true)
        }
        override fun onFrameRendered(captureUs: Long, decodeUs: Long) {
            framesRendered++
            decodeUsSum += decodeUs
            if (captureUs >= 0 && clockOffsetUs != Long.MIN_VALUE) {
                val hostNow = (System.nanoTime() / 1000 + clockOffsetUs) and 0xffffffffL
                val lat = (hostNow - captureUs) and 0xffffffffL
                if (lat < 2_000_000) { latencySum += lat; latencyN++ }
            }
        }
        override fun onDecoderError(message: String) {
            Log.w(TAG, "decoder error: $message")
            sendAsync(Message.RequestIdr)
        }
    })
    @Volatile private var udp: UdpReceiver? = null
    @Volatile private var clockOffsetUs = Long.MIN_VALUE
    @Volatile private var rttUs = 5_000L
    @Volatile private var framesRendered = 0
    @Volatile private var decodeUsSum = 0L
    @Volatile private var latencySum = 0L
    @Volatile private var latencyN = 0

    private val control = Thread({ runControl() }, "padwing-control")

    fun start() = control.start()

    fun setSurface(s: Surface?) {
        synchronized(surfaceLock) {
            surface = s
            surfaceLock.notifyAll()
        }
        if (s == null) decoder.release()
        else if (_state.value is SessionState.Streaming) {
            udp?.reassembler?.forceKeyframe = true
            reconfigureFromLast(s)
        }
    }

    fun submitPin(pin: String) { pins.offer(pin) }

    fun sendInput(events: List<TouchPoint>) { if (events.isNotEmpty()) sendAsync(Message.Input(events)) }

    fun setProfile(p: Int) = sendAsync(Message.SetProfile(p))

    fun displayChanged(w: Int, h: Int) = sendAsync(Message.DisplayChanged(w, h))

    /** User-initiated end. */
    fun stop() {
        if (stopped) return
        stopped = true
        pins.offer("")
        writer.execute {
            try { write(Message.Bye(ByeReason.NORMAL, "Desconectado no tablet")) } catch (_: Exception) {}
            closeSocket()
        }
        writer.shutdown()
        control.interrupt()
        udp?.stop()
        decoder.shutdown()
        _state.value = SessionState.Ended
        listener.onStreamingChanged(false)
    }

    // ------------------------------------------------------------------

    private fun write(m: Message) {
        val o = out ?: throw IOException("sem conexão")
        val b = m.encode()
        synchronized(outLock) { o.write(b); o.flush() }
    }

    private fun sendAsync(m: Message) {
        if (stopped || writer.isShutdown) return
        try {
            writer.execute { try { write(m) } catch (e: IOException) { Log.d(TAG, "send: $e"); closeSocket() } }
        } catch (_: Exception) {}
    }

    private fun closeSocket() {
        try { socket?.close() } catch (_: Exception) {}
    }

    private fun runControl() {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY)
        var everStreamed = false
        var reconnectSince = 0L
        var backoff = 500L
        while (!stopped) {
            try {
                runOnce(reconnecting = reconnectSince != 0L) { everStreamed = true; reconnectSince = 0; backoff = 500 }
                if (stopped) break
                throw IOException("conexão encerrada")
            } catch (e: HostBye) {
                if (!stopped) _state.value = SessionState.Failed(e.message ?: "", e.canRetry)
                break
            } catch (e: Fatal) {
                if (!stopped) _state.value = SessionState.Failed(e.message ?: "", e.canRetry)
                break
            } catch (e: Exception) {
                Log.i(TAG, "connection: $e")
                closeSocket()
                udp?.stop(); udp = null
                if (stopped) break
                listener.onStreamingChanged(false)
                if (!everStreamed) {
                    _state.value = SessionState.Failed(friendly(e), true)
                    break
                }
                if (reconnectSince == 0L) reconnectSince = System.currentTimeMillis()
                _state.value = SessionState.Reconnecting(hostName, reconnectSince)
                try { Thread.sleep(backoff) } catch (_: InterruptedException) { break }
                backoff = (backoff * 2).coerceAtMost(5_000)
            }
        }
        closeSocket()
        udp?.stop()
        if (!stopped) listener.onStreamingChanged(false)
    }

    private fun friendly(e: Exception): String = when (e) {
        is ConnectException -> res.getString(R.string.err_refused)
        is SocketTimeoutException, is NoRouteToHostException, is java.net.UnknownHostException -> res.getString(R.string.err_timeout)
        is SSLException -> res.getString(R.string.err_tls)
        else -> res.getString(R.string.err_dropped, e.message ?: e.javaClass.simpleName)
    }

    private fun readMsg(input: InputStream, dec: FrameDecoder, buf: ByteArray): Message {
        while (true) {
            dec.next()?.let { return it }
            val n = input.read(buf)
            if (n < 0) throw IOException("conexão fechada pelo computador")
            dec.push(buf, 0, n)
        }
    }

    private fun handleBye(m: Message.Bye): Nothing {
        when (m.reason) {
            ByeReason.VERSION -> throw Fatal(m.message.ifEmpty { res.getString(R.string.err_version) })
            ByeReason.PAIRING_FAILED -> throw HostBye(m.message.ifEmpty { res.getString(R.string.err_pairing) }, true)
            ByeReason.BUSY, ByeReason.REJECTED -> throw HostBye(m.message.ifEmpty { res.getString(R.string.err_refused) }, true)
            ByeReason.NORMAL -> throw HostBye(m.message.ifEmpty { res.getString(R.string.err_host_ended) }, true)
            else -> throw IOException(m.message)
        }
    }

    private fun runOnce(reconnecting: Boolean, onStreaming: () -> Unit) {
        if (!reconnecting) _state.value = SessionState.Connecting(hostName, Step.CONNECTING)
        val raw = Socket()
        raw.tcpNoDelay = true
        raw.connect(InetSocketAddress(target.address, target.port), 4_000)
        val ssl = Identity.socketFactory.createSocket(raw, target.address, target.port, true) as SSLSocket
        ssl.enabledProtocols = arrayOf("TLSv1.3")
        ssl.soTimeout = 10_000
        ssl.startHandshake()
        socket = ssl
        val hostFp = Crypto.sha256(ssl.session.peerCertificates[0].encoded)
        val input = ssl.inputStream
        out = ssl.outputStream
        val dec = FrameDecoder()
        val buf = ByteArray(16384)

        val di = displayInfo()
        val settings = store.settings.value
        write(
            Message.Hello(
                PROTOCOL_VERSION, deviceName, "${Build.MANUFACTURER} ${Build.MODEL}",
                di.width, di.height, di.dpi, di.refreshHz, DecoderSupport.codecMask(settings.codec), settings.profile,
            ),
        )
        val welcome = when (val m = readMsg(input, dec, buf)) {
            is Message.Welcome -> m
            is Message.Bye -> handleBye(m)
            else -> throw IOException("resposta inesperada")
        }
        if (welcome.version != PROTOCOL_VERSION) throw Fatal(res.getString(R.string.err_version))
        hostName = welcome.hostName.ifEmpty { target.name }
        val known = store.host(welcome.hostId)
        val fpHex = Crypto.hex(hostFp)
        val announced = target.shortFp
        if (known != null && known.fingerprint != fpHex ||
            known == null && !announced.isNullOrEmpty() && !fpHex.startsWith(announced.lowercase())) {
            throw Fatal(res.getString(R.string.err_identity, known?.name ?: hostName))
        }

        if (!welcome.paired) {
            ssl.soTimeout = 0
            var attempts = 3
            var wrong = false
            while (true) {
                _state.value = SessionState.NeedPin(hostName, attempts, wrong)
                pins.clear()
                val pin = pins.take()
                if (stopped || pin.isEmpty()) throw InterruptedException()
                write(Message.PairProof(Crypto.pairProof(pin, welcome.pairNonce, hostFp, Identity.fingerprint)))
                val r = when (val m = readMsg(input, dec, buf)) {
                    is Message.PairResult -> m
                    is Message.Bye -> handleBye(m)
                    else -> continue
                }
                if (r.ok) break
                attempts = r.attemptsLeft
                wrong = true
                if (attempts == 0) {
                    val m = readMsg(input, dec, buf)
                    if (m is Message.Bye) handleBye(m)
                    throw HostBye(res.getString(R.string.err_pin_3x), true)
                }
            }
            ssl.soTimeout = 10_000
            _state.value = SessionState.Connecting(hostName, Step.CREATING_SCREEN)
        } else if (!reconnecting) {
            _state.value = SessionState.Connecting(hostName, Step.CREATING_SCREEN)
        }
        store.putHost(PairedHost(welcome.hostId, hostName, fpHex, target.address, target.port, System.currentTimeMillis()))

        // Wait for the stream configuration.
        var cfg: Message.StreamConfig? = null
        while (cfg == null) {
            when (val m = readMsg(input, dec, buf)) {
                is Message.StreamConfig -> cfg = m
                is Message.Bye -> handleBye(m)
                is Message.Status -> Log.w(TAG, "status ${m.code}: ${m.message}")
                is Message.Ping -> write(Message.Pong(m.time, System.nanoTime() / 1000))
                else -> {}
            }
        }
        if (!reconnecting) _state.value = SessionState.Connecting(hostName, Step.STARTING_VIDEO)
        startStream(cfg, ssl.inetAddress)
        onStreaming()
        listener.onStreamingChanged(true)

        // Main loop.
        ssl.soTimeout = 1_000
        var lastRx = System.currentTimeMillis()
        var lastPing = 0L
        while (!stopped) {
            val m = try {
                readMsg(input, dec, buf)
            } catch (e: SocketTimeoutException) {
                null
            }
            val now = System.currentTimeMillis()
            if (m != null) {
                lastRx = now
                when (m) {
                    is Message.Ping -> sendAsync(Message.Pong(m.time, System.nanoTime() / 1000))
                    is Message.Pong -> {
                        val t1 = System.nanoTime() / 1000
                        val rtt = (t1 - m.echoed).coerceAtLeast(0)
                        rttUs = rtt
                        udp?.reassembler?.rttUs = rtt.coerceAtLeast(1_000)
                        clockOffsetUs = m.responder - (m.echoed + rtt / 2)
                    }
                    is Message.StreamConfig -> startStream(m, ssl.inetAddress)
                    is Message.Status -> Log.w(TAG, "status ${m.code}: ${m.message}")
                    is Message.Bye -> handleBye(m)
                    else -> {}
                }
            }
            if (now - lastRx > 4_000) throw IOException("o computador parou de responder")
            if (now - lastPing >= 1_000) {
                lastPing = now
                sendAsync(Message.Ping(System.nanoTime() / 1000))
            }
        }
    }

    private var lastCfg: Message.StreamConfig? = null

    private fun reconfigureFromLast(s: Surface) {
        val cfg = lastCfg ?: return
        Thread {
            try {
                decoder.configure(s, cfg.codec, cfg.width, cfg.height, cfg.fps)
                udp?.reassembler?.forceKeyframe = true
                sendAsync(Message.RequestIdr)
            } catch (e: Exception) { Log.w(TAG, "reconfigure: $e") }
        }.start()
    }

    private fun startStream(cfg: Message.StreamConfig, host: InetAddress) {
        lastCfg = cfg
        // Surface comes from the UI; wait for it briefly.
        val s = synchronized(surfaceLock) {
            val end = System.currentTimeMillis() + 5_000
            while (surface == null && System.currentTimeMillis() < end && !stopped) surfaceLock.wait(200)
            surface
        } ?: throw Fatal(res.getString(R.string.err_surface), true)
        if (decoder.codecId != cfg.codec || decoder.width != cfg.width || decoder.height != cfg.height) {
            try {
                decoder.configure(s, cfg.codec, cfg.width, cfg.height, cfg.fps)
            } catch (e: Exception) {
                Log.e(TAG, "decoder", e)
                throw Fatal(res.getString(R.string.err_decoder), true)
            }
        }
        udp?.stop()
        val r = UdpReceiver(cfg, host)
        udp = r
        r.start()
        val codecName = when (cfg.codec) { 1 -> "HEVC"; 2 -> "AV1"; else -> "H.264" }
        val prev = _state.value
        _state.value = SessionState.Streaming(hostName, cfg.width, cfg.height, codecName, firstFrame = prev is SessionState.Streaming && prev.firstFrame || prev is SessionState.Reconnecting)
    }

    /** UDP reception thread: reassembly, NACKs, decoder feed, 1 Hz stats. */
    private inner class UdpReceiver(private val cfg: Message.StreamConfig, private val host: InetAddress) : Reassembler.Sink {
        private val sock = DatagramSocket().apply {
            receiveBufferSize = 4 shl 20
            soTimeout = 4
            trafficClass = 0x88
        }
        private val cipher = VideoCipher(cfg.videoKey, cfg.generation)
        val reassembler = Reassembler(cfg.generation, this)
        private val nackBuf = ByteArray(Video.MAX_DATAGRAM)
        private val nackPacket = DatagramPacket(nackBuf, 0, host, VIDEO_PORT)
        private val probe = Video.probe(cfg.sessionId)
        private val probePacket = DatagramPacket(probe, probe.size, host, VIDEO_PORT)
        @Volatile private var running = true
        private val thread = Thread({ loop() }, "padwing-udp")

        fun start() = thread.start()
        fun stop() {
            running = false
            sock.close()
        }

        // No surface (app in background): discard quietly instead of asking for keyframes.
        override fun onFrame(slot: FrameSlot): Boolean = if (!decoder.ready) true else decoder.submit(slot, cipher)

        override fun sendNack(frameId: Long, missing: IntArray, n: Int) {
            val len = Video.nack(nackBuf, cfg.generation, frameId, missing, n)
            nackPacket.setData(nackBuf, 0, len)
            try { sock.send(nackPacket) } catch (_: IOException) {}
        }

        override fun requestIdr() = sendAsync(Message.RequestIdr)

        private fun loop() {
            Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY)
            val buf = ByteArray(2048)
            val packet = DatagramPacket(buf, buf.size)
            var gotVideo = false
            var lastProbe = 0L
            var lastStats = System.nanoTime()
            var bytes = 0L
            reassembler.rttUs = rttUs.coerceAtLeast(1_000)
            while (running) {
                val nowNs = System.nanoTime()
                if (nowNs - lastProbe > (if (gotVideo) 5_000_000_000L else 250_000_000L)) {
                    lastProbe = nowNs
                    try { sock.send(probePacket) } catch (_: IOException) {}
                }
                try {
                    packet.setLength(buf.size)
                    sock.receive(packet)
                    gotVideo = true
                    bytes += packet.length
                    reassembler.push(buf, packet.length, nowNs / 1000)
                } catch (_: SocketTimeoutException) {
                } catch (e: IOException) {
                    if (!running) break
                }
                reassembler.poll(System.nanoTime() / 1000)
                if (nowNs - lastStats >= 1_000_000_000L) {
                    val dt = (nowNs - lastStats) / 1e9f
                    lastStats = nowNs
                    val r = reassembler
                    val frames = framesRendered; framesRendered = 0
                    val decUs = decodeUsSum; decodeUsSum = 0
                    val latN = latencyN; latencyN = 0
                    val lat = if (latN > 0) (latencySum / latN / 1000).toInt() else 0
                    latencySum = 0
                    val loss = if (r.statPackets > 0) r.statRecovered.toFloat() / r.statPackets else 0f
                    val quality = when {
                        // "recovered" counts every retransmission (including reordering), so
                        // only a lost frame or heavy retransmission means a poor link.
                        r.statDropped > 0 || loss > 0.15f -> 0
                        loss > 0.03f || rttUs > 30_000 -> 1
                        else -> 2
                    }
                    if (r.statDropped > 0 || r.statRecovered > 0) Log.d(TAG, "stats frames=${r.statFrames} dropped=${r.statDropped} busy=${decoder.busyDrops} packets=${r.statPackets} recovered=${r.statRecovered} rtt=${rttUs}")
                    sendAsync(
                        Message.Stats(
                            r.statFrames, r.statDropped, r.statPackets, r.statRecovered,
                            if (frames > 0) (decUs / frames / 10).toInt().coerceAtMost(65535) else 0, lat.coerceIn(0, 65535),
                        ),
                    )
                    _stats.value = LiveStats(
                        fps = (frames / dt).toInt(), mbps = bytes * 8 / 1e6f / dt, latencyMs = lat,
                        rttMs = rttUs / 1000f, decoder = decoder.name, quality = quality, dropped = r.statDropped,
                    )
                    bytes = 0
                    r.statFrames = 0; r.statDropped = 0; r.statPackets = 0; r.statRecovered = 0
                }
            }
            sock.close()
        }
    }
}
