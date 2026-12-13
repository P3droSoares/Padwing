package br.com.padwing

import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.os.Build
import android.os.Bundle
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.tween
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import br.com.padwing.net.DisplayInfo
import br.com.padwing.ui.HomeScreen
import br.com.padwing.ui.SessionScreen
import br.com.padwing.ui.SettingsScreen
import br.com.padwing.ui.T
import br.com.padwing.ui.PadwingTheme
import kotlinx.coroutines.flow.collectLatest
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    private val model get() = (application as PadwingApp).model
    @Volatile private var lastSize = 0L

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        model.displayInfo = ::helloDisplayInfo
        preferHighestRefreshRate()
        immersive(true)

        lifecycleScope.launch {
            model.store.settings.collectLatest { s ->
                requestedOrientation = when (s.orientation) {
                    1 -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                    2 -> ActivityInfo.SCREEN_ORIENTATION_FULL_USER
                    else -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                }
            }
        }

        // Debug builds only: `am start ... --es connect 10.0.2.2` for automated tests.
        if (BuildConfig.DEBUG && savedInstanceState == null) intent?.getStringExtra("connect")?.let { model.connectManual(it) }

        setContent {
            PadwingTheme {
                val screen by model.screen.collectAsState()
                val session by model.session.collectAsState()
                BackHandler(enabled = screen != Screen.HOME) {
                    when (screen) {
                        Screen.SETTINGS -> model.closeSettings()
                        else -> model.disconnect()
                    }
                }
                Crossfade(screen, animationSpec = tween(T.ANIM), label = "screen") { sc ->
                    when (sc) {
                        Screen.HOME -> HomeScreen(model)
                        Screen.SETTINGS -> SettingsScreen(model)
                        Screen.SESSION -> session?.let { s -> SessionScreen(model, s, ::setStreaming) } ?: HomeScreen(model)
                    }
                }
            }
        }
    }

    override fun onNewIntent(intent: android.content.Intent) {
        super.onNewIntent(intent)
        if (BuildConfig.DEBUG && intent.hasExtra("panel")) model.panelRequests.value = System.currentTimeMillis()
    }

    override fun onStart() {
        super.onStart()
        model.discovery.start()
    }

    override fun onStop() {
        super.onStop()
        model.discovery.stop()
    }

    override fun onResume() {
        super.onResume()
        immersive(true)
    }

    override fun onDestroy() {
        super.onDestroy()
        if (isFinishing) model.backHome()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) immersive(true)
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        // Rotation / resize: tell the computer so it recreates the virtual screen.
        val d = displayInfo()
        val key = (d.width.toLong() shl 32) or d.height.toLong()
        if (key != lastSize) {
            lastSize = key
            model.session.value?.displayChanged(d.width, d.height)
        }
    }

    /** Size sent in Hello (via [AppModel.displayInfo]); remembered to detect rotation. */
    private fun helloDisplayInfo(): DisplayInfo = displayInfo().also { lastSize = (it.width.toLong() shl 32) or it.height.toLong() }

    private fun displayInfo(): DisplayInfo {
        val bounds = windowManager.currentWindowMetrics.bounds
        @Suppress("DEPRECATION")
        val hz = (if (Build.VERSION.SDK_INT >= 30) display?.refreshRate else windowManager.defaultDisplay.refreshRate) ?: 60f
        return DisplayInfo(bounds.width(), bounds.height(), resources.displayMetrics.densityDpi, hz.toInt().coerceIn(30, 240))
    }

    private fun preferHighestRefreshRate() {
        @Suppress("DEPRECATION")
        val d = (if (Build.VERSION.SDK_INT >= 30) display else windowManager.defaultDisplay) ?: return
        val cur = d.mode
        val best = d.supportedModes
            .filter { it.physicalWidth == cur.physicalWidth && it.physicalHeight == cur.physicalHeight }
            .maxByOrNull { it.refreshRate } ?: return
        window.attributes = window.attributes.apply { preferredDisplayModeId = best.modeId }
    }

    private fun immersive(on: Boolean) {
        WindowCompat.setDecorFitsSystemWindows(window, false)
        val c = WindowInsetsControllerCompat(window, window.decorView)
        c.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        if (on) c.hide(WindowInsetsCompat.Type.systemBars()) else c.show(WindowInsetsCompat.Type.systemBars())
    }

    /** Screen stays on and the frame rate is pinned only while video is showing. */
    private fun setStreaming(active: Boolean) {
        if (active) window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        else window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
    }
}
