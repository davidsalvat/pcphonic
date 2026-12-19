package app.pcphonic.ui.components

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import app.pcphonic.R
import app.pcphonic.ui.Tokens

/** What the mic button shows (spec §4.5). */
enum class MicLook {
    /** The PC hears the voice: green, glowing with the level. */
    Live,

    /** Muted: grey with a slashed mic. */
    Muted,

    /** No session: grey, no slash; a tap starts. */
    Idle,

    /** Searching or connecting: grey disc with the logo's green arc turning around it. */
    Waiting,

    /** The microphone turns back on after a long mute: the same arc, its own spoken description. */
    Restarting,
}

/** The button grows at most 5 % with a loud voice. */
private const val MAX_GROWTH = 0.05f

/** Fill brightness at silence and its rise at full level (0.85 → 1.10, as the desktop). */
private const val QUIET_BRIGHTNESS = 0.85f
private const val BRIGHTNESS_RISE = 0.25f

/** Scale while pressed. */
private const val PRESS_SCALE = 0.95f

/**
 * The round microphone button, bottom right of the main screen: the start, the mute and the
 * unmute. No ring around it. [level] is the voice level 0..1 (values outside are clamped).
 */
@Composable
fun MicButton(look: MicLook, level: Float, onTap: () -> Unit, modifier: Modifier = Modifier) {
    val reduced = reducedMotion()
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()

    // Reduced motion: no growing or brightening with the voice (the desktop does the same).
    val voice = if (look == MicLook.Live && !reduced) level.coerceIn(0f, 1f) else 0f
    val voiceScale = 1f + voice * MAX_GROWTH
    val scale by animateFloatAsState(
        targetValue = if (pressed) PRESS_SCALE else voiceScale,
        animationSpec = motion(Tokens.MotionFast),
        label = "mic scale",
    )

    val tone = if (look == MicLook.Live) Tokens.Ok else Tokens.Line
    val brightness = if (look == MicLook.Live && !reduced) QUIET_BRIGHTNESS + voice * BRIGHTNESS_RISE else 1f
    val fill by animateColorAsState(brighten(tone, brightness), motion(Tokens.MotionBase), label = "mic fill")
    val iconTint by animateColorAsState(
        if (look == MicLook.Live) Tokens.OnOk else Tokens.Text2,
        motion(Tokens.MotionBase),
        label = "mic icon",
    )

    val description = stringResource(
        when (look) {
            MicLook.Live -> R.string.window_mute
            MicLook.Muted -> R.string.window_unmute
            MicLook.Idle -> R.string.start_talking
            MicLook.Waiting -> R.string.connecting
            MicLook.Restarting -> R.string.mic_turning_on
        },
    )

    Box(
        modifier
            .size(Tokens.MicButton)
            .testTag(ComponentTags.MIC_BUTTON)
            .clickable(interactionSource = interaction, indication = null, role = Role.Button, onClick = onTap)
            .semantics {
                contentDescription = description
                this[MicFill] = tone
                this[MicScale] = voiceScale
            },
        contentAlignment = Alignment.Center,
    ) {
        if (look == MicLook.Waiting || look == MicLook.Restarting) WaitingArc(Tokens.MicButton)
        Box(
            Modifier
                .matchParentSize()
                .graphicsLayer {
                    scaleX = scale
                    scaleY = scale
                }
                .clip(CircleShape)
                .background(fill),
            contentAlignment = Alignment.Center,
        ) {
            Icon(painterResource(R.drawable.ic_mic), contentDescription = null, tint = iconTint, modifier = Modifier.size(Tokens.MicIcon))
            if (look == MicLook.Muted) {
                Icon(
                    painterResource(R.drawable.ic_mic_slash),
                    contentDescription = null,
                    tint = iconTint,
                    modifier = Modifier.size(Tokens.MicIcon).testTag(ComponentTags.MIC_SLASH),
                )
            }
        }
    }
}

/** [colour] with its channels multiplied by [factor] (CSS `brightness()`), clamped to 1. */
internal fun brighten(colour: Color, factor: Float): Color = colour.copy(
    red = (colour.red * factor).coerceIn(0f, 1f),
    green = (colour.green * factor).coerceIn(0f, 1f),
    blue = (colour.blue * factor).coerceIn(0f, 1f),
)
