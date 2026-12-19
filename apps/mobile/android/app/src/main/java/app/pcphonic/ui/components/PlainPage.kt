package app.pcphonic.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsPropertyReceiver
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import app.pcphonic.R
import app.pcphonic.ui.PcType
import app.pcphonic.ui.Tokens

/**
 * A plain page (Ajustes, "Ver qué pasa", developer): "Volver" top left (or [backLabel], for the
 * English developer page), the [title] heading (in [titleStyle]), then [content] — sections with
 * caps labels ([SectionLabel]) and rows of at least 60 dp separated by hairlines
 * ([PageRow], [RadioRow], [SwitchRow]). No cards.
 */
@Composable
fun PlainPage(
    title: String,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    backLabel: String? = null,
    titleStyle: TextStyle = PcType.Heading,
    content: LazyListScope.() -> Unit,
) {
    LazyColumn(
        modifier
            .fillMaxSize()
            .background(Tokens.Bg)
            .windowInsetsPadding(WindowInsets.safeDrawing),
        contentPadding = PaddingValues(start = Tokens.ScreenMargin, end = Tokens.ScreenMargin, bottom = Tokens.ScreenMargin),
    ) {
        item(key = "back") { BackLink(backLabel ?: stringResource(R.string.settings_back), onBack) }
        item(key = "heading") {
            Text(
                title,
                style = titleStyle,
                color = Tokens.Text,
                modifier = Modifier
                    .semantics { heading() }
                    .padding(top = Tokens.Space * 2, bottom = Tokens.Space * 2),
            )
        }
        content()
    }
}

/** The back arrow and "Volver". */
@Composable
private fun BackLink(label: String, onBack: () -> Unit) {
    Row(
        Modifier
            .heightIn(min = Tokens.TapTarget + Tokens.Space * 2)
            .clickable(role = Role.Button, onClick = onBack)
            .padding(end = Tokens.Space * 2),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(Tokens.Space),
    ) {
        Icon(painterResource(R.drawable.ic_back), contentDescription = null, tint = Tokens.Text2, modifier = Modifier.size(Tokens.RouteIcon))
        Text(label, style = PcType.Body, color = Tokens.Text2)
    }
}

/** A section's caps label ("DÓNDE ESTÁ EL MÓVIL"). */
@Composable
fun SectionLabel(text: String, modifier: Modifier = Modifier) {
    Text(
        text.uppercase(),
        style = PcType.Label,
        color = Tokens.Text2,
        modifier = modifier
            .semantics { heading() }
            .padding(top = Tokens.Space * 6, bottom = Tokens.Space * 2),
    )
}

/**
 * A row of at least 60 dp with a hairline under it; [onClick] makes the whole row a button.
 * [rowSemantics] adds to the row's own node (the one TalkBack reads), e.g. expand or collapse.
 */
@Composable
fun PageRow(
    modifier: Modifier = Modifier,
    onClick: (() -> Unit)? = null,
    rowSemantics: (SemanticsPropertyReceiver.() -> Unit)? = null,
    content: @Composable RowScope.() -> Unit,
) {
    Column(modifier.fillMaxWidth()) {
        Row(
            (if (onClick != null) Modifier.clickable(role = Role.Button, onClick = onClick) else Modifier)
                .then(if (rowSemantics != null) Modifier.semantics(properties = rowSemantics) else Modifier)
                .fillMaxWidth()
                .heightIn(min = Tokens.RowMin),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(Tokens.Space * 3),
            content = content,
        )
        Hairline()
    }
}

/** A row's main text, and optionally a note under it. */
@Composable
fun RowScope.RowText(text: String, note: String? = null) {
    Column(Modifier.weight(1f).padding(vertical = Tokens.Space * 2)) {
        Text(text, style = PcType.Body, color = Tokens.Text)
        if (note != null) Text(note, style = PcType.Note, color = Tokens.Text2)
    }
}

/** One choice of a list: an orange ring when chosen, a `line` ring otherwise. */
@Composable
fun RadioRow(label: String, selected: Boolean, onClick: () -> Unit, modifier: Modifier = Modifier) {
    Column(modifier.fillMaxWidth()) {
        Row(
            Modifier
                .selectable(selected = selected, role = Role.RadioButton, onClick = onClick)
                .fillMaxWidth()
                .heightIn(min = Tokens.RowMin),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(Tokens.Space * 3),
        ) {
            RadioMark(selected)
            RowText(label)
        }
        Hairline()
    }
}

/** Ring 18: chosen, a thick orange ring; not chosen, a hairline ring. */
@Composable
private fun RadioMark(selected: Boolean) {
    val ring = if (selected) Tokens.Space * 1.25f else Tokens.Hairline * 1.5f
    Box(
        Modifier
            .size(Tokens.RouteIcon)
            .clip(CircleShape)
            .border(ring, if (selected) Tokens.Accent else Tokens.Text2, CircleShape),
    )
}

/** A row that toggles: the label (and note) on the left, the switch on the right. */
@Composable
fun SwitchRow(label: String, checked: Boolean, onCheckedChange: (Boolean) -> Unit, modifier: Modifier = Modifier, note: String? = null) {
    Column(modifier.fillMaxWidth()) {
        Row(
            Modifier
                .toggleable(value = checked, role = Role.Switch, onValueChange = onCheckedChange)
                .fillMaxWidth()
                .heightIn(min = Tokens.RowMin),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(Tokens.Space * 3),
        ) {
            RowText(label, note)
            PcSwitch(checked, onCheckedChange = null)
        }
        Hairline()
    }
}
