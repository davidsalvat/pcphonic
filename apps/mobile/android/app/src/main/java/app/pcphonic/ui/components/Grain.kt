package app.pcphonic.ui.components

import android.graphics.Bitmap
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.ImageShader
import androidx.compose.ui.graphics.ShaderBrush
import androidx.compose.ui.graphics.TileMode
import androidx.compose.ui.graphics.asImageBitmap

/** The noise tile is 120 × 120 bitmap pixels, as the desktop's. */
internal const val GRAIN_TILE_PX = 120

/** Paper grain sits at 3 % over everything. */
private const val GRAIN_ALPHA = 0.03f

/** One frame of grain may cost at most 1 ms; past that it is dropped. */
private const val GRAIN_BUDGET_NS = 1_000_000L

/** Fixed seed: the same tile on every run and every phone. */
private const val GRAIN_SEED = 0x9E3779B97F4A7C15uL

/**
 * The tile's pixels: white, with the noise in the alpha channel (as the desktop's feTurbulence
 * tile through its colour matrix). A xorshift generator with a fixed seed: deterministic.
 */
internal fun grainPixels(): IntArray {
    var state = GRAIN_SEED
    return IntArray(GRAIN_TILE_PX * GRAIN_TILE_PX) {
        state = state xor (state shl 13)
        state = state xor (state shr 7)
        state = state xor (state shl 17)
        val alpha = (state shr 56).toInt() and 0xFF
        (alpha shl 24) or 0xFFFFFF
    }
}

/** Built once per process, the first time a grain is drawn. */
private val grainTile: ImageBitmap by lazy {
    Bitmap.createBitmap(grainPixels(), GRAIN_TILE_PX, GRAIN_TILE_PX, Bitmap.Config.ARGB_8888).asImageBitmap()
}

/**
 * Times each grain draw with [clock] (nanoseconds) and drops the grain for good once one draw
 * costs more than 1 ms: the paper texture is never worth a dropped frame.
 */
internal class GrainBudget(private val clock: () -> Long) {
    var skipped = false
        private set

    fun draw(block: () -> Unit) {
        if (skipped) return
        val start = clock()
        block()
        if (clock() - start > GRAIN_BUDGET_NS) skipped = true
    }
}

/**
 * Paper grain at 3 % over this element and its content: the 120 px noise tile, repeated. The
 * brush is built once per size; [clock] is injectable for tests.
 */
fun Modifier.grain(clock: () -> Long = System::nanoTime): Modifier = drawWithCache {
    val brush = ShaderBrush(ImageShader(grainTile, TileMode.Repeated, TileMode.Repeated))
    val budget = GrainBudget(clock)
    onDrawWithContent {
        drawContent()
        budget.draw { drawRect(brush, alpha = GRAIN_ALPHA) }
    }
}
