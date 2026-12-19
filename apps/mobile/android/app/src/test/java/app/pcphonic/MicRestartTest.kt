package app.pcphonic

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Unmuting after the microphone was turned off (spec §6.6 step 4, phone side until the sync). */
class MicRestartTest {

    @Test
    fun unmute_waits_for_the_first_frame_after_restart() {
        val calls = mutableListOf<String>()
        var frames = 100L
        var polls = 0
        val ok = unmuteAfterRestart(
            framesSent = {
                polls++
                // The first frame of the restarted stream goes out on the third look.
                if (polls >= 3) frames = 101
                frames
            },
            setCapture = { calls += "capture $it" },
            setMuted = { calls += "muted $it" },
            sleep = { calls += "wait" },
        )
        assertTrue(ok)
        assertEquals(listOf("capture true", "wait", "muted false"), calls)
    }

    @Test
    fun a_refused_restart_stays_muted() {
        val calls = mutableListOf<String>()
        val ok = unmuteAfterRestart(
            framesSent = { 0L },
            setCapture = { throw IllegalStateException("refused") },
            setMuted = { calls += "muted $it" },
            sleep = {},
        )
        assertFalse(ok)
        assertEquals(emptyList<String>(), calls)
    }

    @Test
    fun no_frame_in_time_still_unmutes() {
        // The computer stepped away meanwhile: no frame comes, the unmute is not lost.
        var waits = 0
        var muted: Boolean? = null
        val ok = unmuteAfterRestart({ 7L }, {}, { muted = it }, { waits++ })
        assertTrue(ok)
        assertEquals(false, muted)
        assertEquals((FIRST_FRAME_WAIT_MS / FIRST_FRAME_POLL_MS).toInt(), waits)
    }

    @Test
    fun an_unreadable_engine_is_a_refusal_not_a_crash() {
        var muted: Boolean? = null
        val ok = unmuteAfterRestart({ throw UnsatisfiedLinkError() }, {}, { muted = it }, {})
        assertFalse(ok)
        assertEquals(null, muted)
    }

    @Test
    fun a_mute_during_the_restart_is_kept() {
        // The user mutes again while the microphone restarts: the restart's unmute must not undo it.
        val engine = mutableListOf<Boolean>()
        val gate = MuteGate { engine += it }
        var wanted = true
        // Main thread: the mute tap (the wish first, then the engine).
        wanted = false
        gate.set(true)
        // Engine thread: the first frame is out, unmute only if still wanted.
        gate.unmuteIf { wanted }
        assertEquals(listOf(true), engine)
        // Without the tap it unmutes.
        wanted = true
        gate.unmuteIf { wanted }
        assertEquals(listOf(true, false), engine)
    }
}
