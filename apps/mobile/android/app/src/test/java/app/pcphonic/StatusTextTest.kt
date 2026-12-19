package app.pcphonic

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Test
import uniffi.pcphonic_mobile.Diagnostic
import uniffi.pcphonic_mobile.EngineState
import uniffi.pcphonic_mobile.EngineStats
import uniffi.pcphonic_mobile.PairResult
import uniffi.pcphonic_mobile.TrustedPc

class StatusTextTest {

    @Test
    fun every_engine_state_has_a_text() {
        for (state in EngineState.entries) assertNotEquals(state.name, 0, statusRes(state))
        assertEquals(R.string.pc_away_hint, hintRes(EngineState.PC_AWAY))
        assertNull(hintRes(EngineState.STREAMING))
    }

    @Test
    fun every_diagnostic_has_a_text() {
        for (d in Diagnostic.entries) assertNotEquals(d.name, 0, diagnosticRes(d))
    }

    @Test
    fun diagnostics_are_shown_only_while_searching() {
        for (d in Diagnostic.entries) {
            assertEquals(d, shownDiagnostic(EngineState.SEARCHING, d))
            // A computer that is simply away (turned off, asleep) is not a wifi problem.
            assertNull(shownDiagnostic(EngineState.PC_AWAY, d))
            assertNull(shownDiagnostic(EngineState.STREAMING, d))
        }
        assertNull(shownDiagnostic(EngineState.SEARCHING, null))
    }

    @Test
    fun every_pair_result_has_a_text() {
        for (r in allPairResults()) assertNotEquals(r.toString(), 0, pairResultRes(r))
        assertEquals(R.string.code_expired, pairResultRes(PairResult.Expired))
        assertEquals(R.string.router_isolation, pairResultRes(PairResult.Unreachable(Diagnostic.ROUTER_ISOLATION)))
    }

    /** One sample of every [PairResult] variant. */
    private fun allPairResults(): List<PairResult> {
        val pc = TrustedPc(ByteArray(32), "id", "PC", 1u, emptyList(), ByteArray(0))
        val samples = listOf(
            PairResult.Paired(pc),
            PairResult.Expired,
            PairResult.Used,
            PairResult.NotOurs,
            PairResult.UpdatePc,
            PairResult.UpdatePhone,
            PairResult.UpdateNeeded,
            PairResult.IdentityDamaged,
            PairResult.Unreachable(null),
        ) + Diagnostic.entries.map { PairResult.Unreachable(it) }
        // Exhaustive: a new PairResult variant fails to compile here; add its sample above.
        samples.forEach {
            when (it) {
                is PairResult.Paired, PairResult.Expired, PairResult.Used, PairResult.NotOurs,
                PairResult.UpdatePc, PairResult.UpdatePhone, PairResult.UpdateNeeded,
                PairResult.IdentityDamaged, is PairResult.Unreachable -> Unit
            }
        }
        return samples
    }

    /** Final review I2: the Advanced view shows the sensor-event counters, sent then unsent. */
    @Test
    fun dev_event_stats_show_sent_and_unsent_events() {
        val s = EngineStats(
            EngineState.STREAMING, 0uL, 0uL, false, 0u, 0uL, emptyList(), 0u, null, 0uL, false,
            eventDatagrams = 42uL, eventsUnsent = 3uL,
        )
        assertEquals(listOf("42", "3"), devEventStatsArgs(s).toList())
    }
}
