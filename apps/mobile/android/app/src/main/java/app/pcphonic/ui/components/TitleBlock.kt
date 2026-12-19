package app.pcphonic.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import app.pcphonic.ui.PcType
import app.pcphonic.ui.Tokens

/** The one action under the title: never two main buttons (spec §6.3). */
sealed interface TitleAction {
    /** The orange full-round button. */
    data class Main(val label: String, val onClick: () -> Unit) : TitleAction

    /** An underlined `text-2` link ("Volver a automático", "Cancelar"). */
    data class Link(val label: String, val onClick: () -> Unit) : TitleAction

    /** A main action with its way out ("Conectar" + "Cancelar"). */
    data class MainAndLink(val main: Main, val link: Link) : TitleAction
}

/**
 * Bottom left of the main screen: the position [title], at most one [line] under it and at most
 * one [action]. A polite live region, so TalkBack reads changes as the status line did.
 */
@Composable
fun TitleBlock(title: String?, line: String?, action: TitleAction?, modifier: Modifier = Modifier) {
    // Merged: the change event goes to this node, which says the title and the line together.
    // The action buttons are clickable, so they stay nodes of their own.
    Column(modifier.semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite }) {
        if (title != null) {
            Text(title, style = PcType.Title, color = Tokens.Text)
        }
        if (line != null) {
            if (title != null) Spacer(Modifier.height(Tokens.Space * 2))
            Text(line, style = PcType.Line, color = Tokens.Text)
        }
        if (action != null) {
            if (title != null || line != null) Spacer(Modifier.height(Tokens.Space * 5))
            when (action) {
                is TitleAction.Main -> MainButton(action.label, action.onClick)
                is TitleAction.Link -> TextLink(action.label, action.onClick)
                // Side by side; the link goes under the button when both do not fit (large fonts).
                is TitleAction.MainAndLink -> FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(Tokens.Space * 4),
                    verticalArrangement = Arrangement.spacedBy(Tokens.Space * 2),
                ) {
                    MainButton(action.main.label, action.main.onClick, Modifier.align(Alignment.CenterVertically))
                    TextLink(action.link.label, action.link.onClick, Modifier.align(Alignment.CenterVertically))
                }
            }
        }
    }
}

/** The orange full-round button: the main action of a screen. */
@Composable
fun MainButton(label: String, onClick: () -> Unit, modifier: Modifier = Modifier) {
    Box(
        modifier
            .testTag(ComponentTags.TITLE_MAIN)
            .heightIn(min = Tokens.TapTarget)
            .clip(CircleShape)
            .background(Tokens.Accent)
            .clickable(role = Role.Button, onClick = onClick)
            .padding(horizontal = Tokens.Space * 5, vertical = Tokens.Space * 2),
        contentAlignment = Alignment.Center,
    ) {
        Text(label, style = PcType.Body.copy(fontWeight = FontWeight.Medium), color = Tokens.OnAccent)
    }
}

/** An underlined `text-2` link: the secondary action. */
@Composable
fun TextLink(label: String, onClick: () -> Unit, modifier: Modifier = Modifier) {
    Box(
        modifier
            .testTag(ComponentTags.TITLE_LINK)
            .heightIn(min = Tokens.TapTarget)
            .clickable(role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.CenterStart,
    ) {
        Text(label, style = PcType.Body.copy(textDecoration = TextDecoration.Underline), color = Tokens.Text2)
    }
}
