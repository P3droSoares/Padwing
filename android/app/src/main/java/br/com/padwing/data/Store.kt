package br.com.padwing.data

import android.content.Context
import android.content.SharedPreferences
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import org.json.JSONObject

data class PairedHost(
    val hostId: String,
    val name: String,
    val fingerprint: String,
    val lastAddress: String,
    val lastPort: Int,
    val lastSeen: Long,
)

data class Settings(
    val profile: Int = 0,           // 0 automatic, 1 sharp, 2 smooth
    val autoConnect: Boolean = true,
    val orientation: Int = 0,       // 0 landscape, 1 portrait, 2 automatic
    val codec: String = "auto",     // auto | h264
    val showStats: Boolean = false,
    val hintShown: Boolean = false,
    val input: Int = INPUT_ALL,     // which touches reach the computer
)

const val INPUT_ALL = 0     // fingers and pen
const val INPUT_PEN = 1     // pen only: fingers and palm are ignored
const val INPUT_NONE = 2    // view only

/** Small persistent store (SharedPreferences). */
class Store(ctx: Context) {
    private val p: SharedPreferences = ctx.getSharedPreferences("padwing", Context.MODE_PRIVATE)

    private val _hosts = MutableStateFlow(loadHosts())
    val hosts: StateFlow<Map<String, PairedHost>> = _hosts
    private val _settings = MutableStateFlow(loadSettings())
    val settings: StateFlow<Settings> = _settings

    private fun loadHosts(): Map<String, PairedHost> {
        val o = JSONObject(p.getString("hosts", "{}") ?: "{}")
        return o.keys().asSequence().associateWith { id ->
            val h = o.getJSONObject(id)
            PairedHost(id, h.optString("name"), h.optString("fp"), h.optString("addr"), h.optInt("port", 47800), h.optLong("seen"))
        }
    }

    private fun saveHosts(m: Map<String, PairedHost>) {
        val o = JSONObject()
        for ((id, h) in m) o.put(id, JSONObject().put("name", h.name).put("fp", h.fingerprint).put("addr", h.lastAddress).put("port", h.lastPort).put("seen", h.lastSeen))
        p.edit().putString("hosts", o.toString()).apply()
        _hosts.value = m
    }

    fun host(id: String): PairedHost? = _hosts.value[id]

    fun putHost(h: PairedHost) = saveHosts(_hosts.value + (h.hostId to h))

    fun removeHost(id: String) = saveHosts(_hosts.value - id)

    fun lastHost(): PairedHost? = _hosts.value.values.maxByOrNull { it.lastSeen }

    private fun loadSettings() = Settings(
        profile = p.getInt("profile", 0),
        autoConnect = p.getBoolean("autoConnect", true),
        orientation = p.getInt("orientation", 0),
        codec = p.getString("codec", "auto") ?: "auto",
        showStats = p.getBoolean("showStats", false),
        hintShown = p.getBoolean("hintShown", false),
        input = p.getInt("input", INPUT_ALL).coerceIn(INPUT_ALL, INPUT_NONE),
    )

    fun update(f: (Settings) -> Settings) {
        val s = f(_settings.value)
        p.edit()
            .putInt("profile", s.profile)
            .putBoolean("autoConnect", s.autoConnect)
            .putInt("orientation", s.orientation)
            .putString("codec", s.codec)
            .putBoolean("showStats", s.showStats)
            .putBoolean("hintShown", s.hintShown)
            .putInt("input", s.input)
            .apply()
        _settings.value = s
    }
}
