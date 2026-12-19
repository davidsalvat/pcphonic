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

    /** Flat on a table ([down]: face down), tilted [tiltDeg] off flat, only the sensor's own noise. */
    private fun flatStill(rnd: Random, down: Boolean = false, tiltDeg: Double = 0.0) = { _: Double ->
        val a = Math.toRadians(tiltDeg)
        val z = if (down) -9.81 * Math.cos(a) else 9.81 * Math.cos(a)
        Triple(9.81 * Math.sin(a) + 0.01 * rnd.nextGaussian(), 0.01 * rnd.nextGaussian(), z + 0.01 * rnd.nextGaussian())
    }

    /** Task 14 device run, D2: sliding the phone flat on the table (face up or down) keeps the table posture. */
    @Test
    fun sliding_flat_on_the_table_stays_lying_still() {
        for (down in listOf(false, true)) {
            val rnd = Random(10)
            val r = PostureReducer()
            val still = flatStill(rnd, down)
            val laid = feed(r, 0, 3.0, still)
            // Pushed around for 4 s: up to 1.5 m/s² along the table, a little rattle across it.
            val slide = feed(r, 3 * second, 4.0) { t ->
                val (x, y, z) = still(t)
                Triple(x + 1.5 * Math.sin(2 * Math.PI * 2 * t), y + 1.0 * Math.sin(2 * Math.PI * 4 * t), z + 0.05 * rnd.nextGaussian())
            }
            val after = feed(r, 7 * second, 2.0, still)
            assertEquals("down $down", listOf(PostureValue.LYING_STILL), postures(laid + slide + after))
        }
    }

    /** Task 14 device run, D2: turning the phone on the table (a few degrees off flat) keeps the table posture. */
    @Test
    fun turning_flat_on_the_table_stays_lying_still() {
        val rnd = Random(11)
        val r = PostureReducer()
        val laid = feed(r, 0, 3.0, flatStill(rnd, tiltDeg = 5.0))
        // A half turn in 2 s, twice: the 5° slope of the table turns with it, plus the push.
        val turn = feed(r, 3 * second, 4.0) { t ->
            val w = Math.PI / 2 * t
            val g = 9.81 * Math.sin(Math.toRadians(5.0))
            Triple(
                g * Math.cos(w) + 0.6 * Math.sin(2 * Math.PI * 2 * t) + 0.02 * rnd.nextGaussian(),
                g * Math.sin(w) + 0.6 * Math.cos(2 * Math.PI * 2 * t) + 0.02 * rnd.nextGaussian(),
                9.81 * Math.cos(Math.toRadians(5.0)) + 0.03 * rnd.nextGaussian(),
            )
        }
        assertEquals(listOf(PostureValue.LYING_STILL), postures(laid + turn))
    }

    /** Task 14 device run, D2: tilted more than 25° off flat in the hand, or lifted, is no longer the table. */
    @Test
    fun tilting_or_lifting_off_the_table_is_handheld() {
        val rnd = Random(12)
        // Tilted 30° and held (a hand's tremor).
        val r = PostureReducer()
        val laid = feed(r, 0, 3.0, flatStill(rnd))
        val tilted = feed(r, 3 * second, 3.0) { t ->
            val (x, y, z) = flatStill(rnd, tiltDeg = 30.0)(t)
            val tremor = 0.15 * Math.sin(2 * Math.PI * 9 * t)
            Triple(x + tremor, y + tremor, z + tremor)
        }
        assertEquals(listOf(PostureValue.LYING_STILL, PostureValue.HANDHELD), postures(laid + tilted))
        // Lifted and held flat: the hand moves it up and down.
        val l = PostureReducer()
        val laid2 = feed(l, 0, 3.0, flatStill(rnd))
        val lifted = feed(l, 3 * second, 3.0) { t ->
            val (x, y, z) = flatStill(rnd)(t)
            Triple(x + 0.1 * rnd.nextGaussian(), y + 0.1 * rnd.nextGaussian(), z + 0.6 * Math.sin(2 * Math.PI * 2 * t))
        }
        val p = postures(laid2 + lifted)
        assertEquals(PostureValue.LYING_STILL, p.first())
        assertEquals(PostureValue.HANDHELD, p.last())
    }

    /** A spread of [spread] m/s² (summed over the three axes), tilted like a phone held reclined. */
    private fun steadyTilted(rnd: Random, spread: Double) = { _: Double ->
        val s = spread / Math.sqrt(3.0)
        Triple(1.2 + s * rnd.nextGaussian(), 7.5 + s * rnd.nextGaussian(), 6.2 + s * rnd.nextGaussian())
    }

    /** Task 14 device run, D3: a very steady hand while reclined (0.02 m/s² for 5 s) stays handheld. */
    @Test
    fun a_very_steady_tilted_hand_stays_handheld() {
        val rnd = Random(13)
        val r = PostureReducer()
        val held = feed(r, 0, 2.0, atEar(rnd, 0.15))
        val steady = feed(r, 2 * second, 5.0, steadyTilted(rnd, 0.02))
        val again = feed(r, 7 * second, 2.0, atEar(rnd, 0.15))
        assertEquals(listOf(PostureValue.HANDHELD), postures(held + steady + again))
        // Just short of the hold: still nothing.
        val s = PostureReducer()
        feed(s, 0, 2.0, atEar(rnd, 0.15))
        val longer = feed(s, 2 * second, 7.5, steadyTilted(rnd, 0.02))
        assertTrue(postures(longer).isEmpty())
    }

    /** Task 14 device run, D3: a tilted phone resting for 9 s (a stand, a bag) is lying still, after the 8 s hold. */
    @Test
    fun a_tilted_rest_of_9_s_is_lying_still() {
        val rnd = Random(14)
        val r = PostureReducer()
        feed(r, 0, 2.0, atEar(rnd, 0.15))
        val p = feed(r, 2 * second, 9.0, steadyTilted(rnd, 0.02)).filter { it.kind == SensorKind.POSTURE }
        assertEquals(listOf(PostureValue.LYING_STILL), p.map { it.value })
        assertTrue("held at least 8 s: ${p[0]}", p[0].tNs - 2 * second >= 8 * second)
    }

    @Test
    fun still_and_tilted_is_lying_still_after_the_hold() {
        val rnd = Random(4)
        val r = PostureReducer()
        val held = feed(r, 0, 2.0, atEar(rnd, 0.15))
        assertEquals(listOf(PostureValue.HANDHELD), postures(held))
        val restFrom = 2 * second
        val rest = feed(r, restFrom, 9.0, restingUpright(rnd))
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
