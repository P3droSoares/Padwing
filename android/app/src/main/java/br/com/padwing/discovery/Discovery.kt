package br.com.padwing.discovery

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log
import br.com.padwing.proto.SERVICE_TYPE
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import br.com.padwing.proto.VIDEO_PORT
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.util.concurrent.Executors

data class FoundHost(
    val hostId: String,
    val name: String,
    val address: String,
    val port: Int,
    val fingerprint: String,
    val seenAt: Long,
)

/** Public host data a DISCOVER broadcast gets back (docs/protocol.md §1.1). */
data class Announce(val id: String, val name: String, val fp: String, val port: Int)

object Broadcast {
    const val DISCOVER = 4
    const val ANNOUNCE = 5
    const val DISCOVER_LEN = 256
    private const val HEADER_LEN = 24

    fun discover(): ByteArray = ByteArray(DISCOVER_LEN).also { it[0] = DISCOVER.toByte() }

    fun decodeAnnounce(b: ByteArray, len: Int): Announce? {
        if (len < HEADER_LEN || b[0].toInt() != ANNOUNCE) return null
        val text = try { String(b, HEADER_LEN, len - HEADER_LEN, Charsets.UTF_8) } catch (_: Exception) { return null }
        var v = ""; var id = ""; var name = ""; var fp = ""; var port = 0
        for (line in text.split('\n')) {
            val i = line.indexOf('=')
            if (i < 0) continue
            val value = line.substring(i + 1)
            when (line.substring(0, i)) {
                "v" -> v = value
                "id" -> id = value
                "name" -> name = value
                "fp" -> fp = value
                "port" -> port = value.toIntOrNull() ?: return null
            }
        }
        if (v != "1" || id.isEmpty() || port !in 1..65535) return null
        return Announce(id, name.ifEmpty { id }, fp, port)
    }
}

/**
 * Finds hosts two ways at once: NsdManager browse for _padwing._tcp (TXT id, name, fp),
 * and a UDP DISCOVER broadcast on every interface. The broadcast also covers USB
 * tethering and networks that drop multicast.
 */
class Discovery(ctx: Context) {
    private val nsd = ctx.getSystemService(Context.NSD_SERVICE) as NsdManager
    private val wifi = ctx.applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
    private val main = Handler(Looper.getMainLooper())
    private val executor = Executors.newSingleThreadExecutor()
    private val _hosts = MutableStateFlow<Map<String, FoundHost>>(emptyMap())
    val hosts: StateFlow<Map<String, FoundHost>> = _hosts
    private var listener: NsdManager.DiscoveryListener? = null
    private var multicastLock: WifiManager.MulticastLock? = null
    private val callbacks = mutableMapOf<String, Any>()
    @Volatile private var broadcastThread: Thread? = null
    @Volatile private var broadcastSocket: DatagramSocket? = null

    fun start() {
        if (listener != null) return
        multicastLock = wifi.createMulticastLock("padwing-mdns").apply { setReferenceCounted(false); acquire() }
        val l = object : NsdManager.DiscoveryListener {
            override fun onDiscoveryStarted(serviceType: String) {}
            override fun onDiscoveryStopped(serviceType: String) {}
            override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) { Log.w(TAG, "discovery failed $errorCode") }
            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) {}
            override fun onServiceFound(info: NsdServiceInfo) = resolve(info)
            override fun onServiceLost(info: NsdServiceInfo) {
                main.post {
                    _hosts.value = _hosts.value.filterValues { it.name != info.serviceName && it.hostId != info.serviceName }
                }
            }
        }
        listener = l
        try { nsd.discoverServices(SERVICE_TYPE, NsdManager.PROTOCOL_DNS_SD, l) } catch (e: Exception) { Log.w(TAG, "discover: $e") }
        startBroadcast()
    }

    private fun startBroadcast() {
        val sock = try {
            DatagramSocket(null).apply {
                reuseAddress = true
                broadcast = true
                soTimeout = 500
                bind(InetSocketAddress(0))
            }
        } catch (e: Exception) { Log.w(TAG, "broadcast socket: $e"); return }
        broadcastSocket = sock
        val t = Thread({
            val probe = Broadcast.discover()
            val buf = ByteArray(512)
            var next = 0L
            while (broadcastSocket === sock) {
                val now = System.currentTimeMillis()
                if (now >= next) {
                    // Every 2 s, the first 10 s; then every 5 s.
                    next = now + if (now - startedAt < 10_000) 2_000 else 5_000
                    for (dst in broadcastTargets()) {
                        try { sock.send(DatagramPacket(probe, probe.size, dst, VIDEO_PORT)) } catch (_: Exception) {}
                    }
                }
                val pkt = DatagramPacket(buf, buf.size)
                try { sock.receive(pkt) } catch (_: java.net.SocketTimeoutException) { continue } catch (_: Exception) { break }
                val a = Broadcast.decodeAnnounce(buf, pkt.length) ?: continue
                val addr = pkt.address.hostAddress ?: continue
                val h = FoundHost(a.id, a.name, addr, a.port, a.fp, System.currentTimeMillis())
                main.post {
                    val old = _hosts.value[a.id]
                    // Prefer a mDNS/Wi-Fi entry already shown unless it is the same address.
                    if (old == null || old.address == addr || System.currentTimeMillis() - old.seenAt > 15_000) {
                        _hosts.value = _hosts.value + (a.id to h)
                    }
                }
            }
            try { sock.close() } catch (_: Exception) {}
        }, "padwing-discover")
        startedAt = System.currentTimeMillis()
        t.isDaemon = true
        broadcastThread = t
        t.start()
    }

    @Volatile private var startedAt = 0L

    private fun broadcastTargets(): List<InetAddress> {
        val out = LinkedHashSet<InetAddress>()
        try {
            for (ni in NetworkInterface.getNetworkInterfaces()) {
                if (!ni.isUp || ni.isLoopback) continue
                for (ia in ni.interfaceAddresses) {
                    if (ia.address is Inet4Address) ia.broadcast?.let { out += it }
                }
            }
        } catch (_: Exception) {}
        try { out += InetAddress.getByName("255.255.255.255") } catch (_: Exception) {}
        return out.toList()
    }

    fun stop() {
        broadcastSocket?.let { s -> broadcastSocket = null; try { s.close() } catch (_: Exception) {} }
        broadcastThread = null
        listener?.let { try { nsd.stopServiceDiscovery(it) } catch (_: Exception) {} }
        listener = null
        if (Build.VERSION.SDK_INT >= 34) {
            for (cb in callbacks.values) try { nsd.unregisterServiceInfoCallback(cb as NsdManager.ServiceInfoCallback) } catch (_: Exception) {}
        }
        callbacks.clear()
        multicastLock?.let { if (it.isHeld) it.release() }
        multicastLock = null
    }

    private fun publish(info: NsdServiceInfo) {
        val attrs = info.attributes
        fun txt(k: String) = attrs[k]?.let { String(it, Charsets.UTF_8) } ?: ""
        val addr = if (Build.VERSION.SDK_INT >= 34) {
            info.hostAddresses.firstOrNull { it is Inet4Address } ?: info.hostAddresses.firstOrNull()
        } else {
            @Suppress("DEPRECATION") info.host
        } ?: return
        if (txt("v").isNotEmpty() && txt("v") != "1") return
        val id = txt("id").ifEmpty { info.serviceName }
        val h = FoundHost(id, txt("name").ifEmpty { info.serviceName }, addr.hostAddress ?: return, info.port, txt("fp"), System.currentTimeMillis())
        main.post { _hosts.value = _hosts.value + (id to h) }
    }

    private fun resolve(info: NsdServiceInfo) {
        if (Build.VERSION.SDK_INT >= 34) {
            if (callbacks.containsKey(info.serviceName)) return
            val cb = object : NsdManager.ServiceInfoCallback {
                override fun onServiceInfoCallbackRegistrationFailed(errorCode: Int) { callbacks.remove(info.serviceName) }
                override fun onServiceUpdated(si: NsdServiceInfo) = publish(si)
                override fun onServiceLost() {
                    main.post { _hosts.value = _hosts.value.filterValues { it.name != info.serviceName } }
                }
                override fun onServiceInfoCallbackUnregistered() {}
            }
            callbacks[info.serviceName] = cb
            try { nsd.registerServiceInfoCallback(info, executor, cb) } catch (e: Exception) { callbacks.remove(info.serviceName) }
        } else {
            @Suppress("DEPRECATION")
            nsd.resolveService(info, object : NsdManager.ResolveListener {
                override fun onResolveFailed(si: NsdServiceInfo, errorCode: Int) {
                    // FAILURE_ALREADY_ACTIVE: retry shortly (old API resolves one at a time).
                    if (errorCode == NsdManager.FAILURE_ALREADY_ACTIVE) main.postDelayed({ resolve(info) }, 300)
                }
                override fun onServiceResolved(si: NsdServiceInfo) = publish(si)
            })
        }
    }

    companion object { private const val TAG = "PadwingDiscovery" }
}
