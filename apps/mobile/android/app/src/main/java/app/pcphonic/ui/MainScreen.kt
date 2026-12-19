package app.pcphonic.ui

import androidx.annotation.StringRes
import androidx.annotation.VisibleForTesting
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import app.pcphonic.R
import app.pcphonic.ui.components.MicButton
import app.pcphonic.ui.components.MicLook
import app.pcphonic.ui.components.Route
import app.pcphonic.ui.components.RouteRow
import app.pcphonic.ui.components.TitleAction
import app.pcphonic.ui.components.TitleBlock
import app.pcphonic.ui.components.grain
import kotlin.math.log10

/** What a tap on the mic button does (spec §6.4). */
enum class MicTap { Start, Mute, Unmute, None }

/** Pure: idle starts, live mutes, muted unmutes, waiting does nothing (stopping is in the menu). */
fun micTap(look: MicLook): MicTap = when (look) {
    MicLook.Idle -> MicTap.Start
    MicLook.Live -> MicTap.Mute
    MicLook.Muted -> MicTap.Unmute
    MicLook.Waiting -> MicTap.None
    MicLook.Restarting -> MicTap.None
}

/** The quietest peak that still lights the button, in dB below full scale. */
private const val LEVEL_FLOOR_DB = -50f

/**
 * Pure: the button's 0..1 level for a linear [peak] 0..1, on a dB scale (the ear hears loudness,
 * not amplitude): −50 dBFS and below is 0, full scale is 1.
 */
fun perceivedLevel(peak: Float): Float {
    if (peak.isNaN() || peak <= 0f) return 0f
    val db = 20f * log10(peak.coerceAtMost(1f))
    return ((db - LEVEL_FLOOR_DB) / -LEVEL_FLOOR_DB).coerceIn(0f, 1f)
}

/** Everything the main screen can ask for. Defaults do nothing (tests, previews). */
class MainCallbacks(
    /** A tap on the mic that does something (never [MicTap.None]). */
    val onMic: (MicTap) -> Unit = {},
    val onAction: (ActionKind) -> Unit = {},
    val onCancelLink: () -> Unit = {},
    val onBackToAuto: () -> Unit = {},
    val onRoute: () -> Unit = {},
    val onSettings: () -> Unit = {},
    val onMenuDismiss: () -> Unit = {},
    val onMenuRoute: (Route) -> Unit = {},
    val onDisconnect: () -> Unit = {},
)

/** Test tags of the main screen's parts. */
object MainTags {
    const val TITLE_BLOCK = "main_title_block"
}

@StringRes
private fun actionLabel(action: ActionKind): Int = when (action) {
    ActionKind.Continue -> R.string.continue_
    ActionKind.TryAgain -> R.string.retry
    ActionKind.OpenSettings -> R.string.open_settings
    ActionKind.Scan -> R.string.scan_code
    ActionKind.ConfirmLink -> R.string.confirm_link_button
    ActionKind.Reconnect -> R.string.reconnect
    ActionKind.SeeWhatHappens -> R.string.see_what_happens
}

/**
 * The main screen (spec §6.1), stateless: the grained background; the route row top right; the
 * numbers (Advanced only) top left; the title block bottom left beside the mic button bottom
 * right, so a long title or line wraps instead of reaching under the button. [level] reads the
 * voice level 0..1 for the live button; it is read only inside the button, so a new level (15
 * times a second while talking) composes the button again, never the whole screen. [menu]
 * non-null shows the route menu open.
 */
@Composable
fun MainScreen(view: MainView, level: () -> Float, menu: RouteMenuModel?, callbacks: MainCallbacks, modifier: Modifier = Modifier) {
    SideEffect { MainScreenProbe.compositions++ }
    Box(modifier.fillMaxSize().background(Tokens.Bg).grain()) {
        Box(
            Modifier
                .fillMaxSize()
                .windowInsetsPadding(WindowInsets.safeDrawing)
                .padding(Tokens.ScreenMargin),
        ) {
            view.numbers?.let { NumbersBlock(it, Modifier.align(Alignment.TopStart)) }
            if (view.route != null || view.settingsVisible) {
                Box(Modifier.align(Alignment.TopEnd)) {
                    RouteRow(view.route, view.bars, onRoute = callbacks.onRoute, onSettings = callbacks.onSettings)
                    if (menu != null) {
                        RouteMenu(menu, callbacks.onMenuDismiss, callbacks.onMenuRoute, callbacks.onDisconnect)
                    }
                }
            }
            Row(
                Modifier.fillMaxWidth().align(Alignment.BottomStart),
                verticalAlignment = Alignment.Bottom,
                horizontalArrangement = Arrangement.spacedBy(Tokens.Space * 4),
            ) {
                TitleBlock(
                    title = view.title?.let { stringResource(it) },
                    line = view.line?.let { stringResource(it) },
                    action = titleAction(view, callbacks),
                    modifier = Modifier.weight(1f).testTag(MainTags.TITLE_BLOCK),
                )
                if (view.micVisible) {
                    LevelledMic(view.mic, level) { micTap(view.mic).takeIf { it != MicTap.None }?.let(callbacks.onMic) }
                }
            }
        }
    }
}

@Composable
private fun titleAction(view: MainView, callbacks: MainCallbacks): TitleAction? {
    val action = view.action
    return when {
        action == ActionKind.ConfirmLink -> TitleAction.MainAndLink(
            TitleAction.Main(stringResource(actionLabel(action))) { callbacks.onAction(action) },
            TitleAction.Link(stringResource(R.string.cancel), callbacks.onCancelLink),
        )
        // Row 6 not found because of the wifi: the scan stays the main action, the page a link.
        action == ActionKind.Scan && view.problem != null -> TitleAction.MainAndLink(
            TitleAction.Main(stringResource(actionLabel(action))) { callbacks.onAction(action) },
            TitleAction.Link(stringResource(R.string.see_what_happens)) { callbacks.onAction(ActionKind.SeeWhatHappens) },
        )
        action != null -> TitleAction.Main(stringResource(actionLabel(action))) { callbacks.onAction(action) }
        view.backToAuto -> TitleAction.Link(stringResource(R.string.back_to_auto), callbacks.onBackToAuto)
        else -> null
    }
}

/**
 * Retraso, Pérdidas, Variación, Desfase del reloj (spec §9 "Mostrar números"): only the numbers
 * that exist. Before the sync that is the phone's own delay; the PC's three come with it.
 */
@Composable
private fun NumbersBlock(n: Numbers, modifier: Modifier = Modifier) {
    val rows = listOfNotNull(
        n.delayUs?.let { R.string.advanced_numbers_delay to stringResource(R.string.advanced_numbers_ms, (it / 1000).toString()) },
        n.lossPermille?.let { R.string.advanced_numbers_loss to stringResource(R.string.advanced_numbers_pct, "%.1f".format(it / 10f)) },
        n.jitterUs?.let { R.string.advanced_numbers_jitter to stringResource(R.string.advanced_numbers_ms, (it / 1000).toString()) },
        n.driftPpm?.let { R.string.advanced_numbers_drift to stringResource(R.string.advanced_numbers_ppm, it.toString()) },
    )
    Column(modifier) {
        for ((label, value) in rows) {
            Row(horizontalArrangement = Arrangement.spacedBy(Tokens.Space * 2)) {
                Text(stringResource(label), style = PcType.Numbers, color = Tokens.Text2)
                Text(value, style = PcType.Numbers, color = Tokens.Text)
            }
        }
    }
}

/**
 * The mic button in its own composition scope: [level] is read here, so a change of level
 * recomposes only this, not [MainScreen].
 */
@Composable
private fun LevelledMic(look: MicLook, level: () -> Float, onTap: () -> Unit) {
    MicButton(look, level(), onTap)
}

/** Counts [MainScreen] compositions, for the test that a level change does not compose it again. */
@VisibleForTesting
internal object MainScreenProbe {
    var compositions = 0
}
