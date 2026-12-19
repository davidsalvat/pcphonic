package app.pcphonic.ui.components

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class GrainTest {

    /** A clock that returns the given readings in order (nanoseconds). */
    private class FakeClock(vararg readings: Long) : () -> Long {
        private val queue = ArrayDeque(readings.toList())
        override fun invoke(): Long = queue.removeFirst()
    }

    @Test
    fun grain_skipped_when_draw_exceeds_1ms() {
        val budget = GrainBudget(FakeClock(0L, 1_500_000L))
        var draws = 0
        budget.draw { draws++ }
        assertTrue("1.5 ms is over the budget", budget.skipped)
        budget.draw { draws++ }
        assertEquals("once skipped, the grain is not drawn again", 1, draws)
    }

    @Test
    fun grain_kept_when_draw_is_cheap() {
        val budget = GrainBudget(FakeClock(0L, 200_000L, 1_000_000L, 1_900_000L))
        var draws = 0
        budget.draw { draws++ }
        budget.draw { draws++ }
        assertFalse(budget.skipped)
        assertEquals(2, draws)
    }

    @Test
    fun grain_tile_is_deterministic_and_120_px() {
        val a = grainPixels()
        val b = grainPixels()
        assertEquals(GRAIN_TILE_PX * GRAIN_TILE_PX, a.size)
        assertArrayEquals(a, b)
        assertTrue("noise, not a flat tile", a.toSet().size > 16)
        // As the desktop's tile: white, the noise in the alpha channel.
        assertTrue("every pixel white", a.all { it and 0xFFFFFF == 0xFFFFFF })
    }
}
