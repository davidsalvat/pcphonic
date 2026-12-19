package app.pcphonic

import java.util.Random
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SensorsTest {

    /** 50 Hz, like `SENSOR_DELAY_GAME`. */
    private val stepNs = 20_000_000L
    private val second = 1_000_000_000L

    /** Feeds [seconds] of samples from [startNs]; [sample] gives (x, y, z) at a time in seconds. */
    private fun feed(
        r: PostureReducer,
        startNs: Long,
        seconds: Double,
        sample: (Double) -> Triple<Double, Double, Double>,
    ): List<SensorEvent> {
        val out = mutableListOf<SensorEvent>()
        val n = (seconds * second / stepNs).toInt()
        for (i in 0 until n) {
            val t = startNs + i * stepNs
            val (x, y, z) = sample((t - startNs).toDouble() / second)
            out += r.onAccel(x.toFloat(), y.toFloat(), z.toFloat(), t)
        }
        return out
    }

    private fun postures(events: List<SensorEvent>) = events.filter { it.kind == SensorKind.POSTURE }.map { it.value }

    private fun handling(events: List<SensorEvent>) = events.filter { it.kind == SensorKind.HANDLING }

    @Test
    fun still_on_table_is_lying_still() {
        val rnd = Random(1)
        val r = PostureReducer()
        // Face up, only the sensor's own noise.
        val up = feed(r, 0, 3.0) { Triple(0.01 * rnd.nextGaussian(), 0.01 * rnd.nextGaussian(), 9.81 + 0.01 * rnd.nextGaussian()) }
        assertEquals(listOf(PostureValue.LYING_STILL), postures(up))
        assertTrue(handling(up).isEmpty())
        // Face down is lying still too (the PC tells it apart with the proximity sensor).
        val down = PostureReducer()
        val ev = feed(down, 0, 3.0) { Triple(0.01 * rnd.nextGaussian(), 0.01 * rnd.nextGaussian(), -9.81 + 0.01 * rnd.nextGaussian()) }
        assertEquals(listOf(PostureValue.LYING_STILL), postures(ev))
    }

    @Test
    fun hand_tremor_is_handheld() {
        val rnd = Random(2)
        val r = PostureReducer()
        // Held tilted towards the face, with a 10 Hz tremor and some noise.
        val events = feed(r, 0, 4.0) { t ->
            val tremor = 0.2 * Math.sin(2 * Math.PI * 10 * t)
            Triple(0.5 + tremor + 0.05 * rnd.nextGaussian(), 8.5 + 0.05 * rnd.nextGaussian(), 4.9 + tremor + 0.05 * rnd.nextGaussian())
        }
        assertEquals(listOf(PostureValue.HANDHELD), postures(events))
        assertTrue("tremor is not handling: $events", handling(events).isEmpty())
    }

    /** Upright, a 9 Hz tremor of [tremor] m/s² and a slow sway, like a phone held at the ear. */
    private fun atEar(rnd: Random, tremor: Double) = { t: Double ->
        val shake = tremor * Math.sin(2 * Math.PI * 9 * t)
        val sway = 0.05 * Math.sin(2 * Math.PI * 0.3 * t)
        Triple(
            1.2 + shake + 0.01 * rnd.nextGaussian(),
            9.2 + sway + 0.01 * rnd.nextGaussian(),
            2.8 + shake + 0.01 * rnd.nextGaussian(),
        )
    }

    /** Upright (a pocket, a bag, a stand) and resting: only the sensor's own noise. */
    private fun restingUpright(rnd: Random) = { _: Double ->
        Triple(1.2 + 0.01 * rnd.nextGaussian(), 9.2 + 0.01 * rnd.nextGaussian(), 2.8 + 0.01 * rnd.nextGaussian())
    }

    @Test
    fun still_and_tilted_is_lying_still_after_the_hold() {
        val rnd = Random(4)
        val r = PostureReducer()
        val held = feed(r, 0, 2.0, atEar(rnd, 0.15))
        assertEquals(listOf(PostureValue.HANDHELD), postures(held))
        val restFrom = 2 * second
        val rest = feed(r, restFrom, 4.0, restingUpright(rnd))
        val p = rest.filter { it.kind == SensorKind.POSTURE }
        // Never a different class on the way (no Hand blip before the hold ends).
        assertEquals(listOf(PostureValue.LYING_STILL), p.map { it.value })
        assertTrue(
            "after the hold: ${p[0]}",
            p[0].tNs - restFrom in PostureReducer.RESTING_HOLD_NS..PostureReducer.RESTING_HOLD_NS + PostureReducer.WINDOW_NS,
        )
    }

    @Test
    fun held_still_at_the_ear_stays_handheld() {
        val rnd = Random(5)
        val r = PostureReducer()
        // A steady hand: a small tremor (0.06 m/s²) for 20 s.
        val events = feed(r, 0, 20.0, atEar(rnd, 0.06))
        assertEquals(listOf(PostureValue.HANDHELD), postures(events))
        assertTrue(handling(events).isEmpty())
    }

    @Test
    fun a_rest_shorter_than_the_hold_changes_nothing() {
        val rnd = Random(6)
        val r = PostureReducer()
        val a = feed(r, 0, 2.0, atEar(rnd, 0.15))
        val b = feed(r, 2 * second, 2.0, restingUpright(rnd))
        val c = feed(r, 4 * second, 3.0, atEar(rnd, 0.15))
        assertEquals(listOf(PostureValue.HANDHELD), postures(a + b + c))
    }

    @Test
    fun shaking_starts_and_ends_handling() {
        val rnd = Random(3)
        val r = PostureReducer()
        val held = { _: Double -> Triple(0.3 + 0.05 * rnd.nextGaussian(), 8.6 + 0.05 * rnd.nextGaussian(), 4.6 + 0.05 * rnd.nextGaussian()) }
        val before = feed(r, 0, 1.0, held)
        assertTrue(handling(before).isEmpty())
        // One second of shaking (5 Hz, 8 m/s²).
        val shake = feed(r, second, 1.0) { t ->
            Triple(0.3 + 8 * Math.sin(2 * Math.PI * 5 * t), 8.6, 4.6)
        }
        val after = feed(r, 2 * second, 1.5, held)
        val h = handling(shake) + handling(after)
        assertEquals(listOf(1, 0), h.map { it.value })
        assertTrue("starts while shaking: ${h[0]}", h[0].tNs in second until second + 100_000_000L)
        // Ends once the phone has been quiet for HANDLING_QUIET_NS.
        val quietFrom = 2 * second - stepNs
        assertTrue("ends after the quiet time: ${h[1]}", h[1].tNs - quietFrom in PostureReducer.HANDLING_QUIET_NS..PostureReducer.HANDLING_QUIET_NS + 2 * stepNs)
        // Shaking is moving; held again afterwards.
        assertTrue(PostureValue.MOVING in postures(shake + after))
        assertEquals(PostureValue.HANDHELD, postures(before + shake + after).last())
    }

    @Test
    fun finish_ends_an_open_span_once() {
        val r = PostureReducer()
        val shake = feed(r, 0, 0.5) { t -> Triple(8 * Math.sin(2 * Math.PI * 5 * t), 8.6, 4.6) }
        assertEquals(listOf(1), handling(shake).map { it.value })
        assertEquals(listOf(SensorEvent(SensorKind.HANDLING, 0, 7 * second)), r.finish(7 * second))
        assertTrue(r.finish(8 * second).isEmpty())
        // Nothing open: nothing to end.
        assertTrue(PostureReducer().finish(0).isEmpty())
    }

    @Test
    fun a_gap_in_the_samples_is_not_a_jolt() {
        val r = PostureReducer()
        val a = feed(r, 0, 1.0) { Triple(0.0, 8.6, 4.6) }
        // The phone was turned over while the sensor was off (or a batch was lost).
        val b = feed(r, 5 * second, 1.0) { Triple(0.0, 0.0, 9.81) }
        assertTrue(handling(a + b).isEmpty())
    }

    @Test
    fun proximity_is_near_below_the_maximum_range() {
        // Most sensors are binary: 0 near, the maximum range far.
        assertTrue(isNear(0f, 5f))
        assertFalse(isNear(5f, 5f))
        // Ranged ones: near within 5 cm whatever the maximum range.
        assertTrue(isNear(3f, 10f))
        assertFalse(isNear(8f, 10f))
    }

    @Test
    fun sensor_time_maps_to_the_engine_clock() {
        // Sensor times run on the boot clock, which counts deep sleep; the engine's does not. An event
        // 1 ms ago, with the engine clock at 3 ms now, happened at 2 ms.
        assertEquals(2_000L, engineTimeUs(eventNs = 5_001_000_000L, bootNowNs = 5_002_000_000L, monoNowNs = 3_000_000L))
        assertEquals(0L, engineTimeUs(eventNs = 1_000L, bootNowNs = 5_000_000_000L, monoNowNs = 1_000L))
    }
}
