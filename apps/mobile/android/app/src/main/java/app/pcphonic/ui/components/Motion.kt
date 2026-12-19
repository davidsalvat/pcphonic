package app.pcphonic.ui.components

import android.provider.Settings
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.runtime.Composable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.remember
import androidx.compose.ui.platform.LocalContext

/**
 * Forces reduced motion on or off for the content below it; `null` (the default) reads Android's
 * "remove animations" setting (animator duration scale 0).
 */
val LocalReducedMotion = compositionLocalOf<Boolean?> { null }

/** True when the user asked Android to remove animations: changes are instant, the arc stands still. */
@Composable
fun reducedMotion(): Boolean {
    LocalReducedMotion.current?.let { return it }
    val context = LocalContext.current
    return remember(context) {
        Settings.Global.getFloat(context.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0f
    }
}

/** A tween of [ms] (a `Tokens.Motion*` value), or an instant change under reduced motion. */
@Composable
internal fun <T> motion(ms: Int): FiniteAnimationSpec<T> = if (reducedMotion()) snap() else tween(ms)
