package br.com.padwing.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.Canvas
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import br.com.padwing.AppModel
import br.com.padwing.R
import br.com.padwing.discovery.FoundHost
import br.com.padwing.data.PairedHost
import br.com.padwing.net.HostTarget
import kotlinx.coroutines.delay

private data class HostRow(val id: String, val name: String, val paired: Boolean, val found: FoundHost?, val known: PairedHost?)

@Composable
fun HomeScreen(model: AppModel) {
    val found by model.discovery.hosts.collectAsState()
    val paired by model.store.hosts.collectAsState()
    val settings by model.store.settings.collectAsState()
    var showIp by rememberSaveable { mutableStateOf(false) }
    var searchingFor by remember { mutableIntStateOf(0) }

    LaunchedEffect(Unit) {
        while (true) { delay(1000); searchingFor++ }
    }

    val rows = buildList {
        for (f in found.values.sortedBy { it.name.lowercase() }) add(HostRow(f.hostId, f.name, paired.containsKey(f.hostId), f, paired[f.hostId]))
        for (p in paired.values.sortedByDescending { it.lastSeen }) if (!found.containsKey(p.hostId)) add(HostRow(p.hostId, p.name, true, null, p))
    }

    // Auto-connect: a paired computer is visible → connect after 2 s unless cancelled.
    // If discovery finds nothing in 3 s (multicast blocked on some networks), try the
    // last computer at its last known address.
    val fallbackReady = searchingFor >= 3
    val autoTarget: HostTarget? = remember(found, paired, settings.autoConnect, fallbackReady) {
        if (!settings.autoConnect || model.suppressAutoConnect) null
        else found.values.filter { paired.containsKey(it.hostId) }.maxByOrNull { paired[it.hostId]!!.lastSeen }
            ?.let { HostTarget(it.address, it.port, it.hostId, it.name, it.fingerprint) }
            ?: if (fallbackReady && found.isEmpty()) model.store.lastHost()?.let { HostTarget(it.lastAddress, it.lastPort, it.hostId, it.name) } else null
    }
    var cancelledAuto by rememberSaveable { mutableStateOf(false) }
    var countdown by remember { mutableIntStateOf(2) }
    LaunchedEffect(autoTarget, cancelledAuto) {
        val t = autoTarget ?: return@LaunchedEffect
        if (cancelledAuto) return@LaunchedEffect
        countdown = 2
        while (countdown > 0) { delay(1000); countdown-- }
        model.connect(t)
    }

    Box(Modifier.fillMaxSize().background(T.bg).safeDrawingPadding()) {
        Column(
            Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 32.dp, vertical = 24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Row(Modifier.fillMaxWidth().widthIn(max = 640.dp), verticalAlignment = Alignment.CenterVertically) {
                AppMark()
                Spacer(Modifier.size(12.dp))
                Text(stringResource(R.string.app_name), style = MaterialTheme.typography.titleLarge, color = T.text, modifier = Modifier.weight(1f))
                QuietButton(stringResource(R.string.settings), onClick = model::openSettings)
            }
            Spacer(Modifier.height(32.dp))
            Column(Modifier.widthIn(max = 640.dp).fillMaxWidth()) {
                Text(
                    stringResource(R.string.home_title), style = MaterialTheme.typography.headlineMedium, color = T.text,
                    modifier = Modifier.semantics { heading() },
                )
                Spacer(Modifier.height(8.dp))
                Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite }) {
                    CircularProgressIndicator(Modifier.size(14.dp), color = T.text2, strokeWidth = 2.dp)
                    Spacer(Modifier.size(8.dp))
                    Text(stringResource(R.string.home_searching), color = T.text2, style = MaterialTheme.typography.bodyMedium)
                }
                Spacer(Modifier.height(24.dp))

                AnimatedVisibility(autoTarget != null && !cancelledAuto, enter = fadeIn(tween(T.ANIM)), exit = fadeOut(tween(T.ANIM))) {
                    Card(Modifier.fillMaxWidth().padding(bottom = 16.dp)) {
                        Row(Modifier.padding(16.dp), verticalAlignment = Alignment.CenterVertically) {
                            Text(
                                stringResource(R.string.home_auto_connect, autoTarget?.name ?: "", countdown),
                                color = T.text, style = MaterialTheme.typography.bodyLarge, modifier = Modifier.weight(1f)
                                    .semantics { liveRegion = LiveRegionMode.Polite },
                            )
                            SecondaryButton(stringResource(R.string.cancel), onClick = { cancelledAuto = true })
                        }
                    }
                }

                if (rows.isNotEmpty()) {
                    Card(Modifier.fillMaxWidth()) {
                        Column {
                            rows.forEachIndexed { i, r ->
                                if (i > 0) Box(Modifier.fillMaxWidth().height(1.dp).background(T.border))
                                HostItem(r) {
                                    cancelledAuto = true
                                    val f = r.found
                                    val k = r.known
                                    if (f != null) model.connect(f) else if (k != null) model.connect(HostTarget(k.lastAddress, k.lastPort, k.hostId, k.name))
                                }
                            }
                        }
                    }
                    Spacer(Modifier.height(16.dp))
                }

                AnimatedVisibility(found.isEmpty() && searchingFor >= 6, enter = fadeIn(tween(T.ANIM))) {
                    Card(Modifier.fillMaxWidth()) {
                        Column(Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                            Text(stringResource(R.string.home_help_title), style = MaterialTheme.typography.titleLarge, color = T.text)
                            HelpLine(1, stringResource(R.string.home_help_wifi))
                            HelpLine(2, stringResource(R.string.home_help_usb))
                            HelpLine(3, stringResource(R.string.home_help_open))
                            HelpLine(4, stringResource(R.string.home_help_firewall))
                            SecondaryButton(stringResource(R.string.home_type_ip), onClick = { showIp = true })
                        }
                    }
                }
                if (found.isNotEmpty() || searchingFor < 6) {
                    QuietButton(stringResource(R.string.home_type_ip), onClick = { showIp = true })
                }
            }
        }
    }

    if (showIp) IpDialog(onDismiss = { showIp = false }, onConnect = { showIp = false; model.connectManual(it) })
}

@Composable
private fun HelpLine(n: Int, text: String) {
    Row(verticalAlignment = Alignment.Top) {
        Box(Modifier.size(24.dp).clip(RoundedCornerShape(12.dp)).background(T.raised), contentAlignment = Alignment.Center) {
            Text("$n", color = T.text2, style = MaterialTheme.typography.labelMedium)
        }
        Spacer(Modifier.size(12.dp))
        Text(text, color = T.text, style = MaterialTheme.typography.bodyLarge)
    }
}

@Composable
private fun HostItem(r: HostRow, onClick: () -> Unit) {
    val online = r.found != null
    val status = if (!online) stringResource(R.string.home_offline) else if (r.paired) stringResource(R.string.home_paired) else stringResource(R.string.home_new)
    Row(
        Modifier.fillMaxWidth().heightIn(min = 72.dp)
            .clickable(enabled = online || r.known != null, role = Role.Button, onClick = onClick)
            .semantics(mergeDescendants = true) { contentDescription = "${r.name}, $status" }
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(44.dp).clip(RoundedCornerShape(10.dp)).background(T.raised), contentAlignment = Alignment.Center) {
            ComputerGlyph(if (online) T.text else T.text2)
        }
        Spacer(Modifier.size(16.dp))
        Column(Modifier.weight(1f)) {
            Text(r.name, color = if (online) T.text else T.text2, style = MaterialTheme.typography.bodyLarge, maxLines = 1)
            Row(verticalAlignment = Alignment.CenterVertically) {
                StatusDot(if (!online) T.border else if (r.paired) T.success else T.accent)
                Spacer(Modifier.size(6.dp))
                Text(status, color = T.text2, style = MaterialTheme.typography.bodyMedium)
            }
        }
        if (online || r.known != null) Text(stringResource(R.string.connect), color = if (online) T.accent else T.text2, style = MaterialTheme.typography.labelLarge)
    }
}

@Composable
private fun ComputerGlyph(color: Color) {
    Canvas(Modifier.size(24.dp)) {
        val w = size.width
        drawRoundRect(color, Offset(w * 0.08f, w * 0.15f), Size(w * 0.84f, w * 0.56f), CornerRadius(w * 0.08f), style = Stroke(w * 0.09f))
        drawRect(color, Offset(w * 0.32f, w * 0.78f), Size(w * 0.36f, w * 0.08f))
    }
}

@Composable
fun AppMark(size: Int = 32) {
    Canvas(Modifier.size(size.dp)) {
        val s = this.size.width
        drawRoundRect(T.text2, Offset(s * 0.06f, s * 0.12f), Size(s * 0.62f, s * 0.46f), CornerRadius(s * 0.08f), style = Stroke(s * 0.08f))
        drawRoundRect(T.accent, Offset(s * 0.56f, s * 0.38f), Size(s * 0.38f, s * 0.52f), CornerRadius(s * 0.08f))
    }
}

@Composable
private fun IpDialog(onDismiss: () -> Unit, onConnect: (String) -> Unit) {
    var text by rememberSaveable { mutableStateOf("") }
    val valid = text.trim().isNotEmpty()
    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = T.surface,
        title = { Text(stringResource(R.string.ip_dialog_title), color = T.text) },
        text = {
            Column {
                Text(stringResource(R.string.ip_dialog_body), color = T.text2, style = MaterialTheme.typography.bodyMedium)
                Spacer(Modifier.height(16.dp))
                OutlinedTextField(
                    value = text, onValueChange = { text = it.take(64) }, singleLine = true,
                    placeholder = { Text(stringResource(R.string.ip_dialog_hint), color = T.text2) },
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Go),
                    keyboardActions = KeyboardActions(onGo = { if (valid) onConnect(text) }),
                    colors = OutlinedTextFieldDefaults.colors(focusedBorderColor = T.accent, unfocusedBorderColor = T.border, focusedTextColor = T.text, unfocusedTextColor = T.text),
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        },
        confirmButton = { PrimaryButton(stringResource(R.string.connect), onClick = { onConnect(text) }, enabled = valid) },
        dismissButton = { QuietButton(stringResource(R.string.cancel), onClick = onDismiss) },
    )
}
