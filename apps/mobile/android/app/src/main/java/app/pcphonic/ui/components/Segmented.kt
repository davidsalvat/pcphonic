package app.pcphonic.ui.components

import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import app.pcphonic.ui.PcType
import app.pcphonic.ui.Tokens

/** One choice of a [Segmented] control. */
data class SegmentedOption<T>(val value: T, val label: String)

/**
 * A segmented control that is a radio group: a `bg-sunken` full-round track, the chosen option
 * an orange full-round segment. The choice applies at once.
 */
@Composable
fun <T> Segmented(
    options: List<SegmentedOption<T>>,
    selected: T?,
    onSelect: (T) -> Unit,
    modifier: Modifier = Modifier,
) {
    Row(
        modifier
            .selectableGroup()
            .clip(CircleShape)
            .background(Tokens.BgSunken)
            .padding(Tokens.Space),
    ) {
        for (option in options) {
            val on = option.value == selected
            val fill by animateColorAsState(if (on) Tokens.Accent else Tokens.BgSunken, motion(Tokens.MotionBase), label = "segment")
            val ink by animateColorAsState(if (on) Tokens.OnAccent else Tokens.Text2, motion(Tokens.MotionBase), label = "segment text")
            Box(
                Modifier
                    .weight(1f)
                    .heightIn(min = Tokens.Space * 8)
                    .clip(CircleShape)
                    .background(fill)
                    .selectable(selected = on, role = Role.RadioButton, onClick = { onSelect(option.value) })
                    .padding(horizontal = Tokens.Space * 3, vertical = Tokens.Space),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    option.label,
                    style = PcType.Body.copy(fontWeight = FontWeight.Medium),
                    color = ink,
                    textAlign = TextAlign.Center,
                )
            }
        }
    }
}
