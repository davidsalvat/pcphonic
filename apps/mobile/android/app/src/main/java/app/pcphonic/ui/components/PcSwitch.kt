package app.pcphonic.ui.components

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.Dp
import app.pcphonic.ui.Tokens

/** Track 44 × 24, thumb 18 with 3 of air: on the 4 grid from `Tokens.Space`. */
private val TrackWidth get() = Tokens.Space * 11
private val TrackHeight get() = Tokens.Space * 6
private val Inset get() = Tokens.Space * 0.75f
private val Thumb get() = TrackHeight - Inset * 2

/**
 * An on/off switch: `ok` track when on, `line` when off. With [onCheckedChange] `null` it only
 * shows the value (the whole row toggles it, see [SwitchRow]).
 */
@Composable
fun PcSwitch(checked: Boolean, onCheckedChange: ((Boolean) -> Unit)?, modifier: Modifier = Modifier) {
    val track by animateColorAsState(if (checked) Tokens.Ok else Tokens.Line, motion(Tokens.MotionBase), label = "track")
    val thumb by animateColorAsState(if (checked) Tokens.OnOk else Tokens.Text2, motion(Tokens.MotionBase), label = "thumb")
    val shift by animateDpAsState(if (checked) TrackWidth - Thumb - Inset * 2 else Dp(0f), motion(Tokens.MotionBase), label = "shift")
    val toggle = if (onCheckedChange != null) {
        Modifier.toggleable(value = checked, role = Role.Switch, onValueChange = onCheckedChange)
    } else {
        Modifier
    }
    Box(
        modifier
            .then(toggle)
            .size(TrackWidth, TrackHeight)
            .clip(CircleShape)
            .background(track)
            .padding(Inset),
        contentAlignment = Alignment.CenterStart,
    ) {
        Box(Modifier.offset(x = shift).size(Thumb).clip(CircleShape).background(thumb))
    }
}
