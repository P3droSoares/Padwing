package br.com.padwing

import android.app.Application
import android.content.Context
import android.net.wifi.WifiManager
import android.os.Build
import android.provider.Settings as AndroidSettings
import br.com.padwing.data.Store
import br.com.padwing.discovery.Discovery
import br.com.padwing.discovery.FoundHost
import br.com.padwing.net.DisplayInfo
import br.com.padwing.net.HostTarget
import br.com.padwing.net.Session
import br.com.padwing.net.SessionState
import br.com.padwing.proto.CONTROL_PORT
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

enum class Screen { HOME, SESSION, SETTINGS }

/** Process-wide state: discovery, the current session and navigation. */
class AppModel(private val app: Application) {
    val store = Store(app)
    val discovery = Discovery(app)

    private val _screen = MutableStateFlow(Screen.HOME)
    val screen: StateFlow<Screen> = _screen
    private val _session = MutableStateFlow<Session?>(null)
    val session: StateFlow<Session?> = _session

    /** Set when the user ended a session: no auto-connect until the app is reopened. */
    @Volatile var suppressAutoConnect = false

    /** Bumped to open the quick panel (debug intents; the gesture is handled in the view). */
    val panelRequests = MutableStateFlow(0L)

    var displayInfo: () -> DisplayInfo = { DisplayInfo(1920, 1200, 240, 60) }

    private var wifiLock: WifiManager.WifiLock? = null

    private val deviceName: String
        get() = AndroidSettings.Global.getString(app.contentResolver, AndroidSettings.Global.DEVICE_NAME)
            ?: "${Build.MANUFACTURER.replaceFirstChar { it.uppercase() }} ${Build.MODEL}"

    fun connect(found: FoundHost) = connect(HostTarget(found.address, found.port, found.hostId, found.name, found.fingerprint))

    fun connectManual(address: String) {
        val a = address.trim()
        val (host, port) = if (a.count { it == ':' } == 1) a.substringBefore(':') to (a.substringAfter(':').toIntOrNull() ?: CONTROL_PORT) else a to CONTROL_PORT
        connect(HostTarget(host, port, null, host))
    }

    fun connect(target: HostTarget) {
        _session.value?.stop()
        val s = Session(app.resources, store, target, deviceName, { displayInfo() }, object : Session.Listener {
            override fun onStreamingChanged(active: Boolean) = setWifiLock(active)
        })
        _session.value = s
        _screen.value = Screen.SESSION
        s.start()
    }

    /** User ends the session (button or back). */
    fun disconnect() {
        _session.value?.stop()
        _session.value = null
        suppressAutoConnect = true
        _screen.value = Screen.HOME
    }

    /** Leaves a failed/ended session screen. */
    fun backHome() {
        val s = _session.value
        if (s != null && s.state.value !is SessionState.Failed && s.state.value != SessionState.Ended) s.stop()
        _session.value = null
        suppressAutoConnect = true
        _screen.value = Screen.HOME
    }

    fun openSettings() { _screen.value = Screen.SETTINGS }
    fun closeSettings() { _screen.value = if (_session.value != null) Screen.SESSION else Screen.HOME }

    private fun setWifiLock(on: Boolean) {
        synchronized(this) {
            if (on) {
                if (wifiLock == null) {
                    val wm = app.getSystemService(Context.WIFI_SERVICE) as WifiManager
                    wifiLock = wm.createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "padwing").apply {
                        setReferenceCounted(false)
                        acquire()
                    }
                }
            } else {
                wifiLock?.let { if (it.isHeld) it.release() }
                wifiLock = null
            }
        }
    }
}

class PadwingApp : Application() {
    lateinit var model: AppModel
        private set

    override fun onCreate() {
        super.onCreate()
        model = AppModel(this)
    }
}
