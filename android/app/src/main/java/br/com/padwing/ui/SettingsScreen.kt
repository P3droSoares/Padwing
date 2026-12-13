package br.com.padwing.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import br.com.padwing.AppModel
import br.com.padwing.BuildConfig
import br.com.padwing.R

@Composable
fun SettingsScreen(model: AppModel) {
    val s by model.store.settings.collectAsState()
    val hosts by model.store.hosts.collectAsState()
    val session by model.session.collectAsState()
    val decoder = session?.stats?.collectAsState()?.value?.decoder.orEmpty()

    Box(Modifier.fillMaxSize().background(T.bg).safeDrawingPadding()) {
        Column(
            Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 32.dp, vertical = 24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Column(Modifier.widthIn(max = 640.dp).fillMaxWidth()) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    QuietButton("‹ " + stringResource(R.string.back), onClick = model::closeSettings)
                }
                Spacer(Modifier.height(8.dp))
                Text(stringResource(R.string.settings_title), style = MaterialTheme.typography.headlineMedium, color = T.text, modifier = Modifier.semantics { heading() })
                Spacer(Modifier.height(24.dp))

                Section(stringResource(R.string.settings_quality))
                Text(stringResource(R.string.settings_quality_desc), color = T.text2, style = MaterialTheme.typography.bodyMedium)
                Spacer(Modifier.height(12.dp))
                Segmented(
                    listOf(stringResource(R.string.profile_auto), stringResource(R.string.profile_sharp), stringResource(R.string.profile_smooth)),
                    s.profile, { p -> model.store.update { it.copy(profile = p) }; session?.setProfile(p) }, Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(24.dp))

                Card(Modifier.fillMaxWidth()) {
                    Column {
                        SettingRow(stringResource(R.string.settings_auto_connect), stringResource(R.string.settings_auto_connect_desc), {
                            model.store.update { it.copy(autoConnect = !it.autoConnect) }
                        }) { PadwingSwitch(s.autoConnect) { v -> model.store.update { it.copy(autoConnect = v) } } }
                    }
                }
                Spacer(Modifier.height(24.dp))

                Section(stringResource(R.string.settings_input))
                Text(stringResource(R.string.settings_input_desc), color = T.text2, style = MaterialTheme.typography.bodyMedium)
                Spacer(Modifier.height(12.dp))
                Segmented(
                    listOf(stringResource(R.string.input_all), stringResource(R.string.input_pen), stringResource(R.string.input_none)),
                    s.input, { v -> model.store.update { it.copy(input = v) } }, Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(24.dp))

                Section(stringResource(R.string.settings_orientation))
                Segmented(
                    listOf(stringResource(R.string.orientation_landscape), stringResource(R.string.orientation_portrait), stringResource(R.string.orientation_auto)),
                    s.orientation, { o -> model.store.update { it.copy(orientation = o) } }, Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(24.dp))

                Section(stringResource(R.string.settings_paired))
                Card(Modifier.fillMaxWidth()) {
                    Column {
                        if (hosts.isEmpty()) {
                            Text(stringResource(R.string.settings_paired_none), color = T.text2, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.padding(16.dp))
                        }
                        hosts.values.sortedByDescending { it.lastSeen }.forEachIndexed { i, h ->
                            if (i > 0) Box(Modifier.fillMaxWidth().height(1.dp).background(T.border))
                            val desc = stringResource(R.string.settings_forget_desc, h.name)
                            SettingRow(h.name, h.lastAddress, null) {
                                QuietButton(stringResource(R.string.settings_forget), onClick = { model.store.removeHost(h.hostId) },
                                    modifier = Modifier.semantics { contentDescription = desc })
                            }
                        }
                    }
                }
                Spacer(Modifier.height(24.dp))

                Section(stringResource(R.string.settings_advanced))
                Card(Modifier.fillMaxWidth()) {
                    Column {
                        SettingRow(stringResource(R.string.settings_h264), stringResource(R.string.settings_h264_desc), {
                            model.store.update { it.copy(codec = if (it.codec == "h264") "auto" else "h264") }
                        }) { PadwingSwitch(s.codec == "h264") { v -> model.store.update { it.copy(codec = if (v) "h264" else "auto") } } }
                        Box(Modifier.fillMaxWidth().height(1.dp).background(T.border))
                        SettingRow(stringResource(R.string.settings_stats), null, {
                            model.store.update { it.copy(showStats = !it.showStats) }
                        }) { PadwingSwitch(s.showStats) { v -> model.store.update { it.copy(showStats = v) } } }
                    }
                }
                Spacer(Modifier.height(24.dp))

                Section(stringResource(R.string.settings_about))
                Text(stringResource(R.string.settings_about_text, BuildConfig.VERSION_NAME), color = T.text2, style = MaterialTheme.typography.bodyMedium)
                if (decoder.isNotEmpty()) {
                    Spacer(Modifier.height(8.dp))
                    Text(stringResource(R.string.settings_decoder, decoder), color = T.text2, style = MaterialTheme.typography.bodyMedium)
                }
                Spacer(Modifier.size(32.dp))
            }
        }
    }
}

@Composable
private fun Section(title: String) {
    Text(title, color = T.text, style = MaterialTheme.typography.titleLarge, modifier = Modifier.padding(bottom = 8.dp).semantics { heading() })
}

@Composable
private fun PadwingSwitch(checked: Boolean, onChange: (Boolean) -> Unit) {
    Switch(
        checked = checked, onCheckedChange = onChange,
        colors = SwitchDefaults.colors(checkedTrackColor = T.accent, checkedThumbColor = T.bg, uncheckedTrackColor = T.border, uncheckedThumbColor = T.text2, uncheckedBorderColor = T.border),
    )
}
