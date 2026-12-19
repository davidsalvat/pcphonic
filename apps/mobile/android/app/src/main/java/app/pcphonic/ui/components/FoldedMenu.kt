package app.pcphonic.ui.components

import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupProperties
import app.pcphonic.ui.PcType
import app.pcphonic.ui.Tokens

/** One row of a [FoldedMenu]: an optional line icon, its label, and the dot when [active]. */
data class MenuChoice(
    val label: String,
    @param:DrawableRes val icon: Int? = null,
    val active: Boolean = false,
    val onClick: () -> Unit,
)

/**
 * The folded menu, opened from the route row: anchored top right of its parent, closed by a tap
 * outside or Back. See [FoldedMenuPanel] for what it shows.
 */
@Composable
fun FoldedMenu(
    expanded: Boolean,
    onDismiss: () -> Unit,
    header: String?,
    choices: List<MenuChoice>,
    footer: MenuChoice?,
) {
    if (!expanded) return
    Popup(
        alignment = Alignment.TopEnd,
        onDismissRequest = onDismiss,
        properties = PopupProperties(focusable = true),
    ) {
        FoldedMenuPanel(header, choices, footer)
    }
}

/**
 * The panel itself: `bg-raised`, radius 14, the menu shadow; [header] in `text-2` (the
 * computer's name), the [choices] in rows of 48 dp with the active one marked by a 6 dp orange
 * dot, then a hairline and the [footer] ("Desconectar").
 */
@Composable
fun FoldedMenuPanel(header: String?, choices: List<MenuChoice>, footer: MenuChoice?, modifier: Modifier = Modifier) {
    val shape = RoundedCornerShape(Tokens.MenuRadius)
    Column(
        modifier
            .widthIn(min = Tokens.Space * 56)
            .width(IntrinsicSize.Max)
            .shadow(Tokens.Space * 5, shape)
            .clip(shape)
            .background(Tokens.BgRaised)
            .padding(vertical = Tokens.Space * 2),
    ) {
        if (header != null) {
            Text(
                header,
                style = PcType.Note,
                color = Tokens.Text2,
                modifier = Modifier.padding(horizontal = Tokens.Space * 4, vertical = Tokens.Space * 2),
            )
        }
        for (choice in choices) MenuRow(choice)
        if (footer != null) {
            Spacer(Modifier.height(Tokens.Space))
            Hairline()
            Spacer(Modifier.height(Tokens.Space))
            MenuRow(footer, quiet = true)
        }
    }
}

@Composable
private fun MenuRow(choice: MenuChoice, quiet: Boolean = false) {
    val ink = if (quiet) Tokens.Text2 else Tokens.Text
    Row(
        Modifier
            .fillMaxWidth()
            .heightIn(min = Tokens.MenuRow)
            .clickable(role = Role.Button, onClick = choice.onClick)
            .semantics { if (choice.active) selected = true }
            .padding(horizontal = Tokens.Space * 4),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(Tokens.Space * 3),
    ) {
        if (choice.icon != null) {
            Icon(painterResource(choice.icon), contentDescription = null, tint = Tokens.Text2, modifier = Modifier.size(Tokens.RouteIcon))
        }
        Text(choice.label, style = PcType.Body, color = ink, modifier = Modifier.weight(1f))
        Box(
            Modifier
                .size(Tokens.MenuDot)
                .clip(CircleShape)
                .background(if (choice.active) Tokens.Accent else Tokens.BgRaised),
        )
    }
}
