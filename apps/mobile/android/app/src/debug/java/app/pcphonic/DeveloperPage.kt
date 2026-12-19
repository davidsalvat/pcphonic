package app.pcphonic

import android.media.AudioManager
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import app.pcphonic.ui.PcType
import app.pcphonic.ui.Tokens
import app.pcphonic.ui.components.PlainPage
import app.pcphonic.ui.components.RadioRow
import app.pcphonic.ui.components.SectionLabel
import app.pcphonic.ui.components.SwitchRow
import uniffi.pcphonic_mobile.DevCongestion
import uniffi.pcphonic_mobile.DevTransport
import uniffi.pcphonic_mobile.EngineStats
import uniffi.pcphonic_mobile.InputPreset

/** This build has the developer page (the release source set says false). */
const val DEVELOPER_PAGE: Boolean = true

/** The developer choices, applied on the next start ([shortReminder]: at once, the 20 s mute reminder). */
data class DevChoices(
    val preset: InputPreset,
    val transport: DevTransport,
    val congestion: DevCongestion,
    val shortReminder: Boolean = false,
)

/**
 * The developer page (spec §11), debug builds only: reached by a long press on the version at
 * the foot of Ajustes. Technical English text and numbers are allowed only here. Reads and writes
 * the [Engine]'s developer switches.
 */
@Composable
fun DeveloperPage(stats: EngineStats?, onBack: () -> Unit) {
    val context = LocalContext.current
    val unprocessed = remember {
        context.getSystemService(AudioManager::class.java)
            ?.getProperty(AudioManager.PROPERTY_SUPPORT_AUDIO_SOURCE_UNPROCESSED)
    }
    var choices by remember {
        mutableStateOf(
            DevChoices(
                presetFor(Engine.inputPreset, unprocessed), Engine.devTransport, Engine.devCongestion,
                MuteReminder.shortForTesting,
            ),
        )
    }
    DeveloperContent(
        choices,
        stats,
        onChoices = {
            choices = it
            Engine.inputPreset = it.preset
            Engine.devTransport = it.transport
            Engine.devCongestion = it.congestion
            MuteReminder.shortForTesting = it.shortReminder
        },
        onBack = onBack,
    )
}

/** The page itself, stateless: the three choices, the engine's numbers, and the yellow DEBUG tag. */
@Composable
fun DeveloperContent(choices: DevChoices, stats: EngineStats?, onChoices: (DevChoices) -> Unit, onBack: () -> Unit) {
    Box(Modifier.fillMaxSize().background(Tokens.Bg)) {
        PlainPage(stringResource(R.string.dev_title), onBack, backLabel = stringResource(R.string.dev_back)) {
            item { SectionLabel(stringResource(R.string.dev_input_preset)) }
            for ((value, label) in listOf(
                InputPreset.UNPROCESSED to R.string.dev_preset_raw,
                InputPreset.VOICE_COMMUNICATION to R.string.dev_preset_voice,
                InputPreset.VOICE_RECOGNITION to R.string.dev_preset_recognition,
            )) {
                item { RadioRow(stringResource(label), choices.preset == value, { onChoices(choices.copy(preset = value)) }) }
            }
            item { SectionLabel(stringResource(R.string.dev_transport)) }
            for ((value, label) in listOf(
                DevTransport.QUIC to R.string.dev_transport_quic,
                DevTransport.UDP_LEGACY to R.string.dev_transport_legacy,
            )) {
                item { RadioRow(stringResource(label), choices.transport == value, { onChoices(choices.copy(transport = value)) }) }
            }
            item { SectionLabel(stringResource(R.string.dev_congestion)) }
            for ((value, label) in listOf(
                DevCongestion.FLOOR to R.string.dev_congestion_floor,
                DevCongestion.DEFAULT to R.string.dev_congestion_default,
            )) {
                item { RadioRow(stringResource(label), choices.congestion == value, { onChoices(choices.copy(congestion = value)) }) }
            }
            item { SectionLabel(stringResource(R.string.dev_engine)) }
            item { DevText(stringResource(R.string.dev_frame)) }
            val s = stats
            if (s == null) {
                item { DevText(stringResource(R.string.dev_no_stats)) }
            } else {
                item {
                    DevText(
                        stringResource(
                            R.string.dev_stats,
                            s.state.name,
                            s.framesSent.toString(),
                            s.overruns.toString(),
                            s.exclusiveGranted.toString(),
                            s.burstFrames.toString(),
                            s.timestampFallbacks.toString(),
                        ),
                    )
                }
                item {
                    DevText(
                        stringResource(
                            R.string.dev_net_stats,
                            s.rttUs.toString(),
                            s.cable.toString(),
                            s.diagnostic?.name ?: "-",
                            s.pcPort.toString(),
                            s.pcAddresses.joinToString(", "),
                        ),
                    )
                }
                item { DevText(stringResource(R.string.dev_event_stats, *devEventStatsArgs(s))) }
            }
            item { SectionLabel(stringResource(R.string.dev_mute_reminder)) }
            item {
                SwitchRow(
                    stringResource(R.string.dev_mute_reminder_short),
                    choices.shortReminder,
                    { onChoices(choices.copy(shortReminder = it)) },
                )
            }
        }
        DebugTag(
            Modifier
                .align(Alignment.TopEnd)
                .windowInsetsPadding(WindowInsets.safeDrawing)
                .padding(end = Tokens.ScreenMargin),
        )
    }
}

/** The yellow tag top right, level with "Back": this is not the app users get. */
@Composable
private fun DebugTag(modifier: Modifier = Modifier) {
    Box(modifier.heightIn(min = Tokens.TapTarget + Tokens.Space * 2), contentAlignment = Alignment.Center) {
        Text(
            stringResource(R.string.dev_tag),
            style = PcType.Label.copy(fontWeight = FontWeight.Bold),
            color = Tokens.Bg,
            modifier = Modifier
                .clip(RoundedCornerShape(Tokens.Space))
                .background(Tokens.Warn)
                .padding(horizontal = Tokens.Space * 1.5f, vertical = Tokens.Space * 0.5f),
        )
    }
}

@Composable
private fun DevText(text: String) {
    Text(text, style = PcType.Numbers, color = Tokens.Text2, modifier = Modifier.padding(top = Tokens.Space * 2))
}

/**
 * The arguments of `dev_event_stats`: sensor-event datagrams sent, then events dropped unsent.
 */
fun devEventStatsArgs(s: EngineStats): Array<String> =
    arrayOf(s.eventDatagrams.toString(), s.eventsUnsent.toString())
