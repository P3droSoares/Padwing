package br.com.padwing.ui

import android.view.Surface
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import br.com.padwing.AppModel
import br.com.padwing.R
import br.com.padwing.net.LiveStats
import br.com.padwing.net.Session
import br.com.padwing.net.SessionState
import br.com.padwing.net.Step
import br.com.padwing.proto.TouchPoint
import br.com.padwing.video.VideoView
import kotlinx.coroutines.delay

@Composable
fun SessionScreen(model: AppModel, session: Session, onStreaming: (Boolean) -> Unit) {
    val state by session.state.collectAsState()
    val stats by session.stats.collectAsState()
    val settings by model.store.settings.collectAsState()
    var panelUntil by remember { mutableLongStateOf(0L) }
    var videoView by remember { mutableStateOf<VideoView?>(null) }
    val panelRequest by model.panelRequests.collectAsState()
    LaunchedEffect(panelRequest) { if (panelRequest > 0) panelUntil = System.currentTimeMillis() + 4_000 }

    val streaming = state is SessionState.Streaming && (state as SessionState.Streaming).firstFrame
    LaunchedEffect(streaming) { onStreaming(streaming) }
    DisposableEffect(Unit) { onDispose { onStreaming(false) } }

    Box(Modifier.fillMaxSize().background(Color.Black)) {
        // The video surface lives for the whole session so the decoder can attach early.
        AndroidView(
            modifier = Modifier.fillMaxSize().semantics { contentDescription = "Padwing" },
            factory = { ctx ->
                FrameHolder(ctx).also { holder ->
                    val v = VideoView(ctx, object : VideoView.Callbacks {
                        override fun onSurface(surface: Surface?) = session.setSurface(surface)
                        override fun onTouch(events: List<TouchPoint>) = session.sendInput(events)
                        override fun onThreeFingerTap() { panelUntil = System.currentTimeMillis() + 4_000 }
                    })
                    holder.addView(v, android.widget.FrameLayout.LayoutParams(-1, -1, android.view.Gravity.CENTER))
                    videoView = v
                }
            },
        )
        LaunchedEffect(state, videoView) {
            val s = state
            if (s is SessionState.Streaming) videoView?.setVideoSize(s.width, s.height, 60)
        }
        LaunchedEffect(settings.input, videoView) { videoView?.inputMode = settings.input }

        // Black cover until the first frame, then a 200 ms fade.
        val cover = remember { Animatable(1f) }
        LaunchedEffect(streaming) {
            if (streaming) cover.animateTo(0f, tween(T.ANIM, easing = T.easing)) else cover.snapTo(1f)
        }
        val s = state
        if (cover.value > 0f && s !is SessionState.Reconnecting) {
            Box(Modifier.fillMaxSize().alpha(cover.value).background(T.bg), contentAlignment = Alignment.Center) {
                when (s) {
                    is SessionState.Connecting -> ConnectingView(s.hostName, s.step)
                    is SessionState.Streaming -> ConnectingView(s.hostName, Step.STARTING_VIDEO)
                    is SessionState.NeedPin -> PinView(s, onPin = session::submitPin, onCancel = model::backHome)
                    is SessionState.Failed -> FailedView(s, onRetry = { model.connect(session.target) }, onHome = model::backHome)
                    else -> {}
                }
            }
        }
        if (s is SessionState.Failed && streaming.not() && cover.value == 0f) {
            Box(Modifier.fillMaxSize().background(T.bg)) { FailedView(s, onRetry = { model.connect(session.target) }, onHome = model::backHome) }
        }

        if (s is SessionState.Reconnecting) ReconnectingView(s, onHome = model::backHome)

        if (streaming) {
            if (settings.showStats) StatsOverlay(stats, Modifier.align(Alignment.TopStart))
            InstabilityBadge(stats, Modifier.align(Alignment.TopEnd))
            FirstRunHint(model, Modifier.align(Alignment.BottomCenter))
        }

        QuickPanel(
            visibleUntil = panelUntil,
            stats = stats,
            profile = settings.profile,
            input = settings.input,
            onProfile = { p -> model.store.update { it.copy(profile = p) }; session.setProfile(p); panelUntil = System.currentTimeMillis() + 4_000 },
            onInput = { model.store.update { it.copy(input = (it.input + 1) % 3) }; panelUntil = System.currentTimeMillis() + 4_000 },
            onDisconnect = model::disconnect,
            onSettings = model::openSettings,
            modifier = Modifier.align(Alignment.TopCenter),
        )
    }
}

/** Plain FrameLayout so the SurfaceView can be centred with its own aspect ratio. */
private class FrameHolder(ctx: android.content.Context) : android.widget.FrameLayout(ctx) {
    init { setBackgroundColor(android.graphics.Color.BLACK) }
}

@Composable
private fun ConnectingView(host: String, step: Step) {
    Column(horizontalAlignment = Alignment.CenterHorizontally, modifier = Modifier.semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite }) {
        CircularProgressIndicator(Modifier.size(28.dp), color = T.accent, strokeWidth = 3.dp)
        Spacer(Modifier.height(24.dp))
        Text(host, color = T.text, style = MaterialTheme.typography.titleLarge)
        Spacer(Modifier.height(8.dp))
        Text(
            stringResource(when (step) { Step.CONNECTING -> R.string.step_connecting; Step.CREATING_SCREEN -> R.string.step_screen; Step.STARTING_VIDEO -> R.string.step_video }),
            color = T.text2, style = MaterialTheme.typography.bodyMedium,
        )
    }
}

@Composable
private fun PinView(s: SessionState.NeedPin, onPin: (String) -> Unit, onCancel: () -> Unit) {
    var value by remember { mutableStateOf(TextFieldValue("")) }
    var sent by remember { mutableStateOf(false) }
    val focus = remember { FocusRequester() }
    val keyboard = LocalSoftwareKeyboardController.current
    val shake = remember { Animatable(0f) }
    LaunchedEffect(s) {
        // New prompt (first or after a wrong code): clear, shake once if wrong.
        value = TextFieldValue("")
        sent = false
        if (s.wrong) {
            for (x in listOf(12f, -10f, 8f, -6f, 3f, 0f)) shake.animateTo(x, tween(45))
        }
        focus.requestFocus()
        keyboard?.show()
    }
    Column(
        Modifier.safeDrawingPadding().padding(32.dp).widthIn(max = 560.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(
            stringResource(R.string.pair_title), color = T.text, style = MaterialTheme.typography.headlineMedium, textAlign = TextAlign.Center,
            modifier = Modifier.semantics { heading() },
        )
        Spacer(Modifier.height(8.dp))
        Text(stringResource(R.string.pair_subtitle, s.hostName), color = T.text2, style = MaterialTheme.typography.bodyLarge, textAlign = TextAlign.Center)
        Spacer(Modifier.height(32.dp))
        BasicTextField(
            value = value,
            onValueChange = { v ->
                if (sent) return@BasicTextField
                val digits = v.text.filter { it.isDigit() }.take(6)
                value = TextFieldValue(digits, TextRange(digits.length))
                if (digits.length == 6) { sent = true; onPin(digits) }
            },
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword),
            modifier = Modifier.focusRequester(focus).offset { IntOffset(shake.value.dp.roundToPx(), 0) },
            decorationBox = {
                Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    for (i in 0 until 6) {
                        val ch = value.text.getOrNull(i)?.toString() ?: ""
                        val current = i == value.text.length && !sent
                        val label = stringResource(R.string.pair_digit, i + 1)
                        Box(
                            Modifier.size(width = 56.dp, height = 72.dp).clip(T.card)
                                .background(T.surface)
                                .border(if (current) 2.dp else 1.dp, if (s.wrong && value.text.isEmpty()) T.error else if (current) T.accent else T.border, T.card)
                                .semantics { contentDescription = label },
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(ch, color = T.text, style = TextStyle(fontSize = 32.sp, fontWeight = FontWeight.SemiBold, fontFeatureSettings = "tnum"))
                        }
                    }
                }
            },
        )
        Spacer(Modifier.height(20.dp))
        Box(Modifier.height(24.dp)) {
            if (s.wrong) {
                Text(
                    if (s.attemptsLeft == 1) stringResource(R.string.pair_wrong_one) else stringResource(R.string.pair_wrong, s.attemptsLeft),
                    color = T.error, style = MaterialTheme.typography.bodyMedium,
                    modifier = Modifier.semantics { liveRegion = LiveRegionMode.Assertive },
                )
            } else if (sent) {
                CircularProgressIndicator(Modifier.size(20.dp), color = T.text2, strokeWidth = 2.dp)
            }
        }
        Spacer(Modifier.height(16.dp))
        QuietButton(stringResource(R.string.cancel), onClick = onCancel)
    }
}

@Composable
private fun FailedView(s: SessionState.Failed, onRetry: () -> Unit, onHome: () -> Unit) {
    Box(Modifier.fillMaxSize().safeDrawingPadding(), contentAlignment = Alignment.Center) {
        Column(Modifier.padding(32.dp).widthIn(max = 560.dp), horizontalAlignment = Alignment.CenterHorizontally) {
            Box(Modifier.size(48.dp).clip(T.pill).background(T.raised), contentAlignment = Alignment.Center) {
                Text("!", color = T.warning, style = MaterialTheme.typography.titleLarge)
            }
            Spacer(Modifier.height(20.dp))
            Text(stringResource(R.string.err_title), color = T.text, style = MaterialTheme.typography.headlineMedium, modifier = Modifier.semantics { heading() })
            Spacer(Modifier.height(12.dp))
            Text(s.message, color = T.text2, style = MaterialTheme.typography.bodyLarge, textAlign = TextAlign.Center,
                modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
            Spacer(Modifier.height(28.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                SecondaryButton(stringResource(R.string.back_home), onClick = onHome)
                if (s.canRetry) PrimaryButton(stringResource(R.string.try_again), onClick = onRetry)
            }
        }
    }
}

@Composable
private fun ReconnectingView(s: SessionState.Reconnecting, onHome: () -> Unit) {
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(s.sinceMs) { while (true) { now = System.currentTimeMillis(); delay(1000) } }
    val long = now - s.sinceMs > 30_000
    Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.6f)), contentAlignment = Alignment.Center) {
        Column(horizontalAlignment = Alignment.CenterHorizontally, modifier = Modifier.padding(32.dp).semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite }) {
            CircularProgressIndicator(Modifier.size(28.dp), color = T.text, strokeWidth = 3.dp)
            Spacer(Modifier.height(20.dp))
            Text(stringResource(R.string.reconnecting), color = T.text, style = MaterialTheme.typography.titleLarge)
            if (long) {
                Spacer(Modifier.height(8.dp))
                Text(stringResource(R.string.reconnecting_long), color = T.text2, style = MaterialTheme.typography.bodyMedium, textAlign = TextAlign.Center)
                Spacer(Modifier.height(20.dp))
                SecondaryButton(stringResource(R.string.back_home), onClick = onHome)
            }
        }
    }
}

@Composable
private fun InstabilityBadge(stats: LiveStats, modifier: Modifier) {
    // Shown for at most 3 s each time the link degrades to "poor" (at most every 10 s).
    var shownAt by remember { mutableLongStateOf(0L) }
    var visible by remember { mutableStateOf(false) }
    LaunchedEffect(stats) {
        val now = System.currentTimeMillis()
        if (stats.quality == 0 && now - shownAt > 10_000) shownAt = now
    }
    LaunchedEffect(shownAt) {
        if (shownAt == 0L) return@LaunchedEffect
        visible = true
        delay(3_000)
        visible = false
    }
    AnimatedVisibility(visible, modifier = modifier.safeDrawingPadding().padding(16.dp), enter = fadeIn(tween(T.ANIM)), exit = fadeOut(tween(T.ANIM))) {
        Row(
            Modifier.clip(T.pill).background(T.surface.copy(alpha = 0.92f)).border(1.dp, T.border, T.pill).padding(horizontal = 14.dp, vertical = 8.dp)
                .semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite },
            verticalAlignment = Alignment.CenterVertically,
        ) {
            StatusDot(T.warning)
            Spacer(Modifier.width(8.dp))
            Text(stringResource(R.string.unstable), color = T.text, style = MaterialTheme.typography.labelMedium)
        }
    }
}

@Composable
private fun FirstRunHint(model: AppModel, modifier: Modifier) {
    val settings by model.store.settings.collectAsState()
    var visible by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        if (settings.hintShown) return@LaunchedEffect
        visible = true
        delay(5_000)
        visible = false
        model.store.update { it.copy(hintShown = true) }
    }
    AnimatedVisibility(visible, modifier = modifier.safeDrawingPadding().padding(24.dp), enter = fadeIn(tween(T.ANIM)), exit = fadeOut(tween(T.ANIM))) {
        Text(
            stringResource(R.string.hint_panel), color = T.text, style = MaterialTheme.typography.bodyMedium,
            modifier = Modifier.clip(T.pill).background(T.surface.copy(alpha = 0.92f)).border(1.dp, T.border, T.pill).padding(horizontal = 16.dp, vertical = 10.dp),
        )
    }
}

@Composable
private fun StatsOverlay(stats: LiveStats, modifier: Modifier) {
    Text(
        "${stats.fps} fps · ${"%.1f".format(stats.mbps)} Mbit/s · ${stats.latencyMs} ms · rtt ${"%.1f".format(stats.rttMs)} ms · ${stats.decoder}",
        color = Color.White, fontSize = 12.sp, style = TextStyle(fontFeatureSettings = "tnum"),
        modifier = modifier.safeDrawingPadding().padding(8.dp).background(Color.Black.copy(alpha = 0.55f)).padding(horizontal = 8.dp, vertical = 4.dp),
    )
}

@Composable
private fun QuickPanel(
    visibleUntil: Long, stats: LiveStats, profile: Int, input: Int,
    onProfile: (Int) -> Unit, onInput: () -> Unit, onDisconnect: () -> Unit, onSettings: () -> Unit, modifier: Modifier,
) {
    var visible by remember { mutableStateOf(false) }
    LaunchedEffect(visibleUntil) {
        val left = visibleUntil - System.currentTimeMillis()
        if (left > 0) { visible = true; delay(left); visible = false }
    }
    AnimatedVisibility(visible, modifier = modifier.safeDrawingPadding().padding(top = 16.dp), enter = fadeIn(tween(T.ANIM)), exit = fadeOut(tween(T.ANIM))) {
        androidx.compose.foundation.layout.BoxWithConstraints {
            val wide = maxWidth >= 1000.dp
            val quality: @Composable () -> Unit = {
                val (qColor, qText) = when (stats.quality) {
                    2 -> T.success to stringResource(R.string.panel_quality_good)
                    1 -> T.warning to stringResource(R.string.panel_quality_fair)
                    else -> T.error to stringResource(R.string.panel_quality_poor)
                }
                Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.semantics(mergeDescendants = true) {}) {
                    QualityBars(stats.quality, qColor)
                    Spacer(Modifier.width(8.dp))
                    Column {
                        Text(qText, color = T.text, style = MaterialTheme.typography.labelMedium)
                        Text(stringResource(R.string.panel_latency, stats.latencyMs), color = T.text2, style = MaterialTheme.typography.labelMedium.copy(fontFeatureSettings = "tnum"))
                    }
                }
            }
            val profiles: @Composable (Modifier) -> Unit = { m ->
                Segmented(
                    listOf(stringResource(R.string.profile_auto), stringResource(R.string.profile_sharp), stringResource(R.string.profile_smooth)),
                    profile, onProfile, m,
                )
            }
            val actions: @Composable () -> Unit = {
                // One button that cycles: fingers and pen › pen only › off.
                val label = stringResource(when (input) {
                    br.com.padwing.data.INPUT_PEN -> R.string.panel_input_pen
                    br.com.padwing.data.INPUT_NONE -> R.string.panel_input_none
                    else -> R.string.panel_input_all
                })
                SecondaryButton(label, onClick = onInput)
                QuietButton(stringResource(R.string.settings), onClick = onSettings)
                SecondaryButton(stringResource(R.string.disconnect), onClick = onDisconnect, danger = true)
            }
            val shape = if (wide) T.pill else T.card
            val base = Modifier.clip(shape).background(T.surface.copy(alpha = 0.96f)).border(1.dp, T.border, shape)
            if (wide) {
                Row(base.padding(horizontal = 12.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    quality(); profiles(Modifier.width(360.dp)); actions()
                }
            } else {
                Column(base.padding(12.dp).widthIn(max = 560.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    quality(); profiles(Modifier.fillMaxWidth())
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) { actions() }
                }
            }
        }
    }
}

@Composable
private fun QualityBars(level: Int, color: Color) {
    Row(verticalAlignment = Alignment.Bottom, horizontalArrangement = Arrangement.spacedBy(3.dp)) {
        for (i in 0..2) {
            Box(Modifier.size(width = 5.dp, height = (8 + i * 5).dp).clip(T.card).background(if (i <= level) color else T.border))
        }
    }
}
