package app.pcphonic.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.collapse
import androidx.compose.ui.semantics.expand
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.withStyle
import app.pcphonic.DEVELOPER_PAGE
import app.pcphonic.R
import app.pcphonic.SavedComputer
import app.pcphonic.ui.components.PageRow
import app.pcphonic.ui.components.PlainPage
import app.pcphonic.ui.components.RadioRow
import app.pcphonic.ui.components.RowText
import app.pcphonic.ui.components.SectionLabel
import app.pcphonic.ui.components.Segmented
import app.pcphonic.ui.components.SegmentedOption
import app.pcphonic.ui.components.SwitchRow

/**
 * What the phone asks the PC to change (spec §13.2 `PhoneWish`): the PC owns these values and
 * answers with its new state. Maps one to one to the engine's `PhoneWish` when the sync lands;
 * until then the app drops them (the rows that send them are hidden without a synced PC).
 */
sealed interface Wish {
    data class Mute(val on: Boolean) : Wish

    /** [fixed] null: back to automatic. */
    data class Position(val fixed: app.pcphonic.ui.Position?) : Wish

    data class Denoise(val on: Boolean) : Wish

    /** True while "Original" is held. */
    data class Compare(val held: Boolean) : Wish

    /** The PC sends its numbers only while the phone wants them. */
    data class Numbers(val wanted: Boolean) : Wish
}

/** What Ajustes shows. */
data class SettingsState(
    /** Saved computers, most recently used first. */
    val computers: List<SavedComputer>,
    /** The PC's state; its rows show only when it is non-null and [PcStateView.synced]. */
    val pc: PcStateView?,
    val showNumbers: Boolean,
    /** A session with a computer is streaming ("Comparar" needs one). */
    val connected: Boolean,
    val version: String,
)

/** What Ajustes asks for. */
interface SettingsActions {
    /** "Quitar" confirmed with "Sí". */
    fun forget(pc: SavedComputer)

    fun connectAnother()

    fun setShowNumbers(on: Boolean)

    fun wish(w: Wish)

    /** Long press on the version, debug builds only ([DEVELOPER_PAGE]). */
    fun openDeveloper()

    fun back()
}

/** Test tags of Ajustes. */
object SettingsTags {
    const val FOOT = "settings_foot"
}

private val POSITIONS = listOf(
    Position.Ear to R.string.position_ear,
    Position.Hand to R.string.position_hand,
    Position.Table to R.string.position_table,
    Position.Pocket to R.string.position_pocket,
    Position.Far to R.string.position_far,
)

/**
 * Ajustes (spec §9), a plain page. The PC-owned rows ("Dónde está el móvil", "Quitar ruidos de
 * fondo", "Comparar") show only with a synced PC: they live on the PC and the phone does not
 * pretend to know them. "Tus ordenadores" (each with "Quitar", asked first), "Conectar otro
 * ordenador", "Opciones para expertos" folded, and the word mark with the version at the foot.
 */
@Composable
fun SettingsPage(state: SettingsState, on: SettingsActions) {
    val pc = state.pc?.takeIf { it.synced }
    var asking by rememberSaveable { mutableStateOf<String?>(null) }
    var experts by rememberSaveable { mutableStateOf(false) }
    PlainPage(stringResource(R.string.settings), on::back) {
        if (pc != null) {
            item(key = "where") { SectionLabel(stringResource(R.string.settings_where)) }
            item(key = "mode") {
                Segmented(
                    listOf(
                        SegmentedOption(false, stringResource(R.string.settings_auto)),
                        SegmentedOption(true, stringResource(R.string.settings_chooseYourself)),
                    ),
                    selected = pc.chosen,
                    onSelect = { fixed ->
                        if (fixed != pc.chosen) {
                            on.wish(Wish.Position(if (fixed) pc.position.takeIf { it != Position.Unknown } ?: Position.Hand else null))
                        }
                    },
                    modifier = Modifier.fillMaxWidth().padding(bottom = Tokens.Space * 2),
                )
            }
            if (pc.chosen) {
                for ((position, label) in POSITIONS) {
                    item(key = "position_${position.name}") {
                        RadioRow(stringResource(label), pc.position == position, { on.wish(Wish.Position(position)) })
                    }
                }
            }
            item(key = "denoise") {
                SwitchRow(stringResource(R.string.settings_denoise), pc.denoise, { on.wish(Wish.Denoise(it)) })
            }
        }
        if (state.computers.isNotEmpty()) {
            item(key = "computers") { SectionLabel(stringResource(R.string.computers)) }
        }
        for (computer in state.computers) {
            item(key = "computer_${computer.fp}") {
                ComputerRow(
                    computer,
                    asking = asking == computer.fp,
                    onAsk = { asking = computer.fp },
                    onAnswer = { yes ->
                        asking = null
                        if (yes) on.forget(computer)
                    },
                )
            }
        }
        item(key = "another") { PageRow(onClick = on::connectAnother) { RowText(stringResource(R.string.connect_another)) } }
        item(key = "experts") {
            // TalkBack says whether it is folded: expand when folded, collapse when open.
            PageRow(
                Modifier.padding(top = Tokens.Space * 4),
                onClick = { experts = !experts },
                rowSemantics = {
                    if (experts) {
                        collapse {
                            experts = false
                            true
                        }
                    } else {
                        expand {
                            experts = true
                            true
                        }
                    }
                },
            ) {
                RowText(stringResource(R.string.settings_experts))
                FoldMark(open = experts)
            }
        }
        if (experts) {
            item(key = "numbers") {
                SwitchRow(stringResource(R.string.settings_showNumbers), state.showNumbers, on::setShowNumbers)
            }
            if (pc != null && state.connected) {
                item(key = "compare") {
                    PageRow {
                        RowText(stringResource(R.string.settings_compare), stringResource(R.string.settings_compareNote))
                        HoldButton(stringResource(R.string.settings_compareHold)) { held -> on.wish(Wish.Compare(held)) }
                    }
                }
            }
        }
        item(key = "foot") { Foot(state.version, on::openDeveloper) }
    }
}

/** The small `text-2` triangle of a folding row: up when open, down when folded. */
@Composable
private fun FoldMark(open: Boolean) {
    Canvas(Modifier.padding(end = Tokens.Space * 2).size(Tokens.Space * 2.5f, Tokens.Space * 1.5f)) {
        val (tip, base) = if (open) 0f to size.height else size.height to 0f
        drawPath(
            Path().apply {
                moveTo(0f, base)
                lineTo(size.width, base)
                lineTo(size.width / 2, tip)
                close()
            },
            Tokens.Text2,
        )
    }
}

/** A saved computer with "Quitar"; asking, its name stays and "Sí" / "No" replace "Quitar". */
@Composable
private fun ComputerRow(computer: SavedComputer, asking: Boolean, onAsk: () -> Unit, onAnswer: (Boolean) -> Unit) {
    PageRow {
        if (asking) {
            RowText(computer.name, stringResource(R.string.remove_computer_ask))
            Row(horizontalArrangement = Arrangement.spacedBy(Tokens.Space * 2)) {
                QuietButton(stringResource(R.string.settings_yes), strong = true) { onAnswer(true) }
                QuietButton(stringResource(R.string.settings_no)) { onAnswer(false) }
            }
        } else {
            RowText(computer.name)
            QuietButton(stringResource(R.string.settings_remove), onClick = onAsk)
        }
    }
}

/** A row's small text button on the right ("Quitar", "Sí", "No"). */
@Composable
private fun QuietButton(label: String, strong: Boolean = false, onClick: () -> Unit) {
    Box(
        Modifier
            .heightIn(min = Tokens.TapTarget)
            .clip(CircleShape)
            .clickable(role = Role.Button, onClick = onClick)
            .padding(horizontal = Tokens.Space * 2),
        contentAlignment = Alignment.Center,
    ) {
        Text(label, style = PcType.Body, color = if (strong) Tokens.Text else Tokens.Text2)
    }
}

/**
 * "Original": on while held, off on every way of letting go (release, cancel, the page leaving),
 * so the unclean voice never sticks on.
 */
@Composable
private fun HoldButton(label: String, onHold: (Boolean) -> Unit) {
    val send by rememberUpdatedState(onHold)
    var held by remember { mutableStateOf(false) }
    DisposableEffect(Unit) {
        onDispose { if (held) send(false) }
    }
    Box(
        Modifier
            .heightIn(min = Tokens.TapTarget)
            .clip(CircleShape)
            .border(Tokens.Hairline, Tokens.Line, CircleShape)
            .semantics { role = Role.Button }
            .pointerInput(Unit) {
                detectTapGestures(onPress = {
                    held = true
                    send(true)
                    try {
                        tryAwaitRelease()
                    } finally {
                        held = false
                        send(false)
                    }
                })
            }
            .padding(horizontal = Tokens.Space * 4),
        contentAlignment = Alignment.Center,
    ) {
        Text(label, style = PcType.Body.copy(fontWeight = FontWeight.Medium), color = Tokens.Text)
    }
}

/** The word mark (logo, **pc**phonic) and the version; a long press opens the developer page (debug only). */
@Composable
private fun Foot(version: String, openDeveloper: () -> Unit) {
    val mark = stringResource(R.string.word_mark)
    val text = buildAnnotatedString {
        withStyle(SpanStyle(color = Tokens.Text, fontWeight = FontWeight.Bold)) { append(mark.take(2)) }
        withStyle(SpanStyle(color = Tokens.Accent, fontWeight = FontWeight.Bold)) { append(mark.drop(2)) }
        append("  ")
        append(version)
    }
    val press = if (DEVELOPER_PAGE) Modifier.combinedClickable(onClick = {}, onLongClick = openDeveloper) else Modifier
    Row(
        Modifier
            .padding(top = Tokens.Space * 12)
            .testTag(SettingsTags.FOOT)
            .then(press)
            .heightIn(min = Tokens.TapTarget),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(Tokens.Space * 2),
    ) {
        Image(painterResource(R.drawable.logo_color), contentDescription = null, modifier = Modifier.size(Tokens.RouteIcon))
        Text(text, style = PcType.Note, color = Tokens.Text2)
    }
}
