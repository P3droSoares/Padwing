package br.com.padwing.video

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.Process
import android.util.Log
import android.view.Surface
import br.com.padwing.proto.CodecMask
import br.com.padwing.proto.FrameSlot
import br.com.padwing.proto.VideoCipher
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.TimeUnit

private const val TAG = "PadwingDecoder"

/** Codec ids of the protocol (StreamConfig.codec). */
fun mimeOf(codec: Int) = when (codec) {
    1 -> MediaFormat.MIMETYPE_VIDEO_HEVC
    2 -> MediaFormat.MIMETYPE_VIDEO_AV1
    else -> MediaFormat.MIMETYPE_VIDEO_AVC
}

object DecoderSupport {
    private fun isHardware(info: MediaCodecInfo): Boolean =
        if (Build.VERSION.SDK_INT >= 29) info.isHardwareAccelerated && !info.isSoftwareOnly
        else !info.name.startsWith("OMX.google.") && !info.name.startsWith("c2.android.")

    /** Decoders for [mime], best first: hardware, then low-latency capable. */
    fun decodersFor(mime: String): List<MediaCodecInfo> =
        MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
            .filter { !it.isEncoder && it.supportedTypes.any { t -> t.equals(mime, true) } }
            .sortedWith(compareByDescending<MediaCodecInfo> { isHardware(it) }.thenByDescending { lowLatency(it, mime) })

    private fun lowLatency(info: MediaCodecInfo, mime: String): Boolean = try {
        Build.VERSION.SDK_INT >= 30 &&
            info.getCapabilitiesForType(mime).isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)
    } catch (e: Exception) { false }

    /** Codec mask for Hello: hardware decoders only; H.264 always (software fallback). */
    fun codecMask(preference: String): Int {
        var m = CodecMask.H264
        if (preference != "h264" && decodersFor(MediaFormat.MIMETYPE_VIDEO_HEVC).firstOrNull()?.let(::isHardware) == true) m = m or CodecMask.HEVC
        return m
    }

    fun describe(info: MediaCodecInfo) = info.name + if (isHardware(info)) " (HW)" else " (SW)"
}

/**
 * MediaCodec in async mode decoding straight into a SurfaceView surface.
 * Frames are decrypted directly into codec input buffers (no extra copy) and
 * rendered as soon as they are decoded.
 */
class VideoDecoder(private val listener: Listener) {
    interface Listener {
        fun onFirstFrame()
        fun onFrameRendered(captureUs: Long, decodeUs: Long)
        fun onDecoderError(message: String)
    }

    private val thread = HandlerThread("padwing-codec", Process.THREAD_PRIORITY_DISPLAY).apply { start() }
    private val handler = Handler(thread.looper)
    private val freeInputs = ArrayBlockingQueue<Int>(64)
    @Volatile private var codec: MediaCodec? = null
    @Volatile private var firstShown = false
    var name: String = ""
        private set
    val ready: Boolean get() = codec != null
    var width = 0
        private set
    var height = 0
        private set
    var codecId = -1
        private set

    // pts -> (capture time, submit time); small ring, no allocation.
    private val ringPts = LongArray(64)
    private val ringCap = LongArray(64)
    private var ringPos = 0
    private var lastPts = 0L

    /** Frames refused because the codec had no free input buffer (decoder too slow). */
    @Volatile var busyDrops = 0

    @Synchronized
    fun configure(surface: Surface, codecId: Int, width: Int, height: Int, fps: Int) {
        release()
        val mime = mimeOf(codecId)
        val candidates = DecoderSupport.decodersFor(mime)
        if (candidates.isEmpty()) throw IllegalStateException("Este tablet não decodifica $mime")
        var lastError: Exception? = null
        for (info in candidates) {
            for (vendorKeys in listOf(true, false)) {
                var created: MediaCodec? = null
                try {
                    val c = MediaCodec.createByCodecName(info.name)
                    created = c
                    val f = MediaFormat.createVideoFormat(mime, width, height)
                    f.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, (width * height * 2).coerceIn(2 shl 20, 16 shl 20))
                    f.setInteger(MediaFormat.KEY_PRIORITY, 0)
                    f.setInteger(MediaFormat.KEY_OPERATING_RATE, maxOf(fps, 60) * 2)
                    if (Build.VERSION.SDK_INT >= 30) f.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
                    if (vendorKeys) {
                        for (k in listOf(
                            "vendor.qti-ext-dec-low-latency.enable",
                            "vendor.rtc-ext-dec-low-latency.enable",
                            "vendor.low-latency.enable",
                            "vdec-lowlatency",
                        )) f.setInteger(k, 1)
                        f.setInteger("vendor.hisi-ext-low-latency-video-dec.video-scene-for-low-latency-req", 1)
                        f.setInteger("vendor.qti-ext-dec-picture-order.enable", 1)
                    }
                    c.setCallback(callback, handler)
                    c.configure(f, surface, null, 0)
                    // Publish before start(): input-buffer callbacks fire right away and
                    // are ignored unless they come from the current codec.
                    codec = c
                    try {
                        c.start()
                    } catch (e: Exception) {
                        codec = null
                        freeInputs.clear()
                        throw e
                    }
                    name = DecoderSupport.describe(info)
                    this.width = width; this.height = height; this.codecId = codecId
                    firstShown = false
                    Log.i(TAG, "decoder $name ${width}x$height@$fps vendorKeys=$vendorKeys")
                    return
                } catch (e: Exception) {
                    lastError = e
                    try { created?.release() } catch (_: Exception) {}
                    Log.w(TAG, "configure ${info.name} vendorKeys=$vendorKeys: $e")
                }
            }
        }
        throw IllegalStateException("Falha ao iniciar o decodificador de vídeo: ${lastError?.message}")
    }

    private val callback = object : MediaCodec.Callback() {
        override fun onInputBufferAvailable(c: MediaCodec, index: Int) {
            if (c === codec) freeInputs.offer(index)
        }

        override fun onOutputBufferAvailable(c: MediaCodec, index: Int, info: MediaCodec.BufferInfo) {
            if (c !== codec) return
            try {
                // Render now; if two frames target the same vsync only the newest shows.
                c.releaseOutputBuffer(index, System.nanoTime())
            } catch (e: IllegalStateException) { return }
            val nowUs = System.nanoTime() / 1000
            var cap = -1L
            for (i in 0 until 64) if (ringPts[i] == info.presentationTimeUs) { cap = ringCap[i]; break }
            listener.onFrameRendered(cap, nowUs - info.presentationTimeUs)
            if (!firstShown) { firstShown = true; listener.onFirstFrame() }
        }

        override fun onError(c: MediaCodec, e: MediaCodec.CodecException) {
            Log.e(TAG, "codec error", e)
            if (c === codec) listener.onDecoderError(e.diagnosticInfo ?: e.toString())
        }

        override fun onOutputFormatChanged(c: MediaCodec, format: MediaFormat) {
            Log.i(TAG, "output format $format")
        }
    }

    /** Called from the UDP thread for each complete frame. */
    fun submit(slot: FrameSlot, cipher: VideoCipher): Boolean {
        val c = codec ?: return false
        val index = freeInputs.poll(20, TimeUnit.MILLISECONDS) ?: run { busyDrops++; return false }
        return try {
            val buf = c.getInputBuffer(index) ?: return false
            buf.clear()
            val n = cipher.open(slot.frameId, slot.flags, slot.data, slot.length, buf)
            if (n < 0) {
                c.queueInputBuffer(index, 0, 0, 0, 0)
                return false
            }
            var pts = System.nanoTime() / 1000
            if (pts <= lastPts) pts = lastPts + 1
            lastPts = pts
            ringPts[ringPos] = pts
            ringCap[ringPos] = slot.captureUs
            ringPos = (ringPos + 1) and 63
            c.queueInputBuffer(index, 0, n, pts, 0)
            true
        } catch (e: IllegalStateException) {
            false
        }
    }

    @Synchronized
    fun release() {
        val c = codec ?: return
        codec = null
        freeInputs.clear()
        try { c.stop() } catch (_: Exception) {}
        try { c.release() } catch (_: Exception) {}
    }

    fun shutdown() {
        release()
        thread.quitSafely()
    }
}
