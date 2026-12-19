package app.pcphonic.ui.components

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.foundation.layout.size
import app.pcphonic.ui.Tokens

/** The logo's arc spans −56° to +56° around the disc (spec §5): 112° of the turn. */
private const val ARC_START = -56f
private const val ARC_SWEEP = 112f
private const val FULL_TURN = 360f

/**
 * The only progress indicator in the product: the logo's green arc turning around a disc of
 * [diameter], one turn every `Tokens.MotionWait`. It is drawn outside its own bounds (the disc's
 * size), so it can sit around the mic button without moving it. Under reduced motion it stands
 * still at the logo's angle.
 */
@Composable
fun WaitingArc(diameter: Dp, modifier: Modifier = Modifier) {
    val angle: State<Float> = if (reducedMotion()) {
        remember { mutableFloatStateOf(0f) }
    } else {
        rememberInfiniteTransition(label = "waiting").animateFloat(
            initialValue = 0f,
            targetValue = FULL_TURN,
            animationSpec = infiniteRepeatable(tween(Tokens.MotionWait, easing = LinearEasing), RepeatMode.Restart),
            label = "turn",
        )
    }
    Canvas(
        modifier
            .size(diameter)
            .testTag(ComponentTags.WAITING_ARC)
            .semantics { this[ArcAngle] = angle.value }
            // Read in the layer, not in composition: turning redraws one layer, nothing recomposes.
            .graphicsLayer { rotationZ = angle.value },
    ) {
        val stroke = Tokens.Space.toPx()
        val gap = Tokens.Space.toPx()
        val radius = size.minDimension / 2f + gap + stroke / 2f
        drawArc(
            color = Tokens.Ok,
            startAngle = ARC_START,
            sweepAngle = ARC_SWEEP,
            useCenter = false,
            topLeft = Offset(center.x - radius, center.y - radius),
            size = Size(radius * 2f, radius * 2f),
            style = Stroke(width = stroke, cap = StrokeCap.Round),
        )
    }
}
