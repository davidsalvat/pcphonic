package app.pcphonic.ui

import app.pcphonic.PairState
import app.pcphonic.R
import app.pcphonic.SavedComputer
import app.pcphonic.ui.components.MicLook
import app.pcphonic.ui.components.Route
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.pcphonic_mobile.Diagnostic
import uniffi.pcphonic_mobile.EngineState
import uniffi.pcphonic_mobile.EngineStats
import uniffi.pcphonic_mobile.PairResult
import uniffi.pcphonic_mobile.TrustedPc

class ViewTest {

    // ---- the text mappings that used to live in StatusText.kt ----

    @Test
    fun every_engine_state_but_stopped_and_streaming_has_a_text() {
        for (state in EngineState.entries) {
            val text = statusRes(state)
            // Stopped and streaming are said by the drawing and the button, never in words.
            if (state == EngineState.STOPPED || state == EngineState.STREAMING) assertNull(state.name, text) else assertNotEquals(state.name, 0, text ?: 0)
        }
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
    fun every_failed_pair_result_has_a_text() {
        for (r in allPairResults()) {
            // A success ends on the idle screen, no sentence.
            if (r is PairResult.Paired) assertNull(pairResultRes(r)) else assertNotEquals(r.toString(), 0, pairResultRes(r) ?: 0)
        }
        assertEquals(R.string.code_expired, pairResultRes(PairResult.Expired))
        assertEquals(R.string.diagnostics_router_isolation_message, pairResultRes(PairResult.Unreachable(Diagnostic.ROUTER_ISOLATION)))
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

    /** "Mostrar números" before the PC's numbers exist: the phone's own round trip, halved; the rest unknown. */
    @Test
    fun local_numbers_are_half_the_round_trip() {
        val s = EngineStats(
            EngineState.STREAMING, 0uL, 0uL, false, 0u, 0uL, emptyList(), 0u, null, 18_000uL, false,
            eventDatagrams = 0uL, eventsUnsent = 0uL,
        )
        assertEquals(Numbers(delayUs = 9_000, lossPermille = null, jitterUs = null, driftPpm = null), localNumbersOf(s))
        assertNull(localNumbersOf(s.copy(rttUs = 0uL)))
        assertNull(localNumbersOf(null))
    }

    // ---- viewOf: one test per row of spec 6.3 ----

    private val saved = SavedComputer("ab".repeat(32), "id", "PC", 1, emptyList(), listOf(1), 1L, false)

    private fun pc(
        muted: Boolean = false,
        position: Position = Position.Hand,
        chosen: Boolean = false,
        bars: Int = 4,
        problems: List<Int> = emptyList(),
        acked: Int = 0,
        synced: Boolean = true,
    ) = PcStateView(1, acked, muted, position, chosen, false, bars, problems, synced)

    private fun inputs(
        notice: Notice? = null,
        pairing: PairState? = null,
        session: Session = Session.On,
        engine: EngineState = EngineState.STREAMING,
        diagnostic: Diagnostic? = null,
        computer: SavedComputer? = saved,
        pc: PcStateView? = null,
        pendingMute: PendingMute? = null,
        firstSessionDone: Boolean = true,
        nowMs: Long = 10_000,
        showNumbers: Boolean = false,
        localMuted: Boolean = false,
        blocked: Boolean = false,
        cable: Boolean = false,
        identityDamaged: Boolean = false,
        phoneProblems: List<Int> = emptyList(),
        localNumbers: Numbers? = null,
        micRestarting: Boolean = false,
    ) = Inputs(
        notice, pairing, session, engine, diagnostic, computer, pc, pendingMute, firstSessionDone,
        nowMs, showNumbers,
        localMuted = localMuted,
        permissionBlocked = blocked,
        cable = cable,
        identityDamaged = identityDamaged,
        localNumbers = localNumbers,
        phoneProblems = phoneProblems,
        micRestarting = micRestarting,
    )

    @Test
    fun row1_permission_reason_wins() {
        val v = viewOf(inputs(notice = Notice.MicReason, session = Session.Off, engine = EngineState.STOPPED))
        assertEquals(R.string.permissions_microphone_reason, v.line)
        assertEquals(ActionKind.Continue, v.action)
        // The rest is the state underneath: a connected session keeps its title and mic.
        val c = viewOf(inputs(notice = Notice.NotifReason, pc = pc(position = Position.Ear)))
        assertEquals(R.string.permissions_notifications_reason, c.line)
        assertEquals(R.string.position_ear, c.title)
        assertEquals(MicLook.Live, c.mic)
    }

    @Test
    fun row2_permission_refused() {
        val v = viewOf(inputs(notice = Notice.MicDenied, session = Session.Off, engine = EngineState.STOPPED))
        assertEquals(R.string.permissions_microphone_denied, v.line)
        assertEquals(ActionKind.TryAgain, v.action)
        assertNull(v.title)
        assertEquals(MicLook.Idle, v.mic)
        assertTrue(v.micVisible)
        assertNull(v.route)
        assertFalse(v.settingsVisible)
        val b = viewOf(inputs(notice = Notice.LocalNetworkDenied, session = Session.Off, blocked = true))
        assertEquals(R.string.permissions_local_network_denied, b.line)
        assertEquals(ActionKind.OpenSettings, b.action)
    }

    @Test
    fun row3_first_run_asks_for_the_code() {
        val v = viewOf(inputs(session = Session.Off, computer = null, engine = EngineState.STOPPED))
        assertEquals(R.string.connect_hint, v.line)
        assertEquals(ActionKind.Scan, v.action)
        assertFalse(v.micVisible)
        assertNull(v.route)
        assertFalse(v.settingsVisible)
    }

    @Test
    fun row4_a_link_arrived() {
        val v = viewOf(inputs(pairing = PairState.ConfirmLink, session = Session.Off, computer = null))
        assertEquals(R.string.confirm_link_title, v.line)
        assertEquals(ActionKind.ConfirmLink, v.action)
        assertFalse(v.micVisible)
    }

    @Test
    fun row5_preparing_and_connecting_wait() {
        val p = viewOf(inputs(pairing = PairState.Preparing, session = Session.Off, computer = null))
        assertEquals(R.string.scanner_preparing, p.line)
        assertEquals(MicLook.Waiting, p.mic)
        assertTrue(p.micVisible)
        assertNull(p.action)
        val c = viewOf(inputs(pairing = PairState.Connecting, session = Session.Off, computer = null))
        assertEquals(R.string.connecting, c.line)
        assertEquals(MicLook.Waiting, c.mic)
        assertNull(c.route)
    }

    @Test
    fun row6_pairing_failed_offers_another_scan() {
        val v = viewOf(
            inputs(pairing = PairState.Ended(R.string.code_expired), session = Session.Off, computer = null),
        )
        assertEquals(R.string.code_expired, v.line)
        assertEquals(ActionKind.Scan, v.action)
        assertFalse(v.micVisible)
    }

    @Test
    fun row6_unreachable_over_wifi_links_to_the_problem_page() {
        // The cable is the way out (the old screen offered it): "Ver qué pasa" as a link beside the scan.
        val wifi = viewOf(
            inputs(
                pairing = PairState.Ended(R.string.diagnostics_different_networks_message, diagnostic = Diagnostic.DIFFERENT_NETWORKS),
                session = Session.Off,
                computer = null,
            ),
        )
        assertEquals(ActionKind.Scan, wifi.action)
        assertEquals(ProblemIds.DIFFERENT_NETWORKS, wifi.problem)
        assertEquals(Page.Problem(ProblemIds.DIFFERENT_NETWORKS), problemPageOf(wifi.problem!!))
        // A cable that only charges is not helped by the cable guidance, and an expired code has no page.
        val cable = viewOf(
            inputs(
                pairing = PairState.Ended(R.string.diagnostics_charge_only_cable_message, diagnostic = Diagnostic.CHARGE_ONLY_CABLE),
                session = Session.Off,
                computer = null,
            ),
        )
        assertNull(cable.problem)
        assertNull(viewOf(inputs(pairing = PairState.Ended(R.string.code_expired), session = Session.Off, computer = null)).problem)
    }

    @Test
    fun row7_forgotten_or_damaged_reconnects() {
        val f = viewOf(inputs(session = Session.Off, computer = saved.copy(forgotten = true), engine = EngineState.STOPPED))
        assertEquals(R.string.forgotten, f.line)
        assertEquals(ActionKind.Reconnect, f.action)
        val d = viewOf(inputs(session = Session.Off, engine = EngineState.STOPPED, identityDamaged = true))
        assertEquals(R.string.identity_damaged, d.line)
        assertEquals(ActionKind.Reconnect, d.action)
        val e = viewOf(inputs(session = Session.Off, engine = EngineState.FORGOTTEN))
        assertEquals(R.string.forgotten, e.line)
        val p = viewOf(
            inputs(pairing = PairState.Ended(R.string.identity_damaged), session = Session.Off, computer = null),
        )
        assertEquals(ActionKind.Reconnect, p.action)
    }

    @Test
    fun row8_idle_with_a_saved_computer() {
        val v = viewOf(inputs(session = Session.Off, engine = EngineState.STOPPED, firstSessionDone = false))
        assertEquals(R.string.tap_to_talk, v.line)
        assertEquals(MicLook.Idle, v.mic)
        assertNull(v.route)
        assertTrue(v.settingsVisible)
        assertNull(v.action)
    }

    @Test
    fun row9_searching_shows_the_diagnostic_and_its_page() {
        val plain = viewOf(inputs(engine = EngineState.SEARCHING))
        assertEquals(R.string.searching, plain.line)
        assertEquals(MicLook.Waiting, plain.mic)
        assertEquals(Route.Wifi, plain.route)
        assertEquals(0, plain.bars)
        assertNull(plain.action)
        val d = viewOf(inputs(engine = EngineState.SEARCHING, diagnostic = Diagnostic.ROUTER_ISOLATION))
        assertEquals(R.string.diagnostics_router_isolation_message, d.line)
        assertEquals(ActionKind.SeeWhatHappens, d.action)
        assertEquals(ProblemIds.ROUTER_ISOLATION, d.problem)
    }

    @Test
    fun row10_pc_away_waits() {
        // A diagnostic is never shown for a computer that is simply away.
        val v = viewOf(inputs(engine = EngineState.PC_AWAY, diagnostic = Diagnostic.DIFFERENT_NETWORKS))
        assertEquals(R.string.pc_away, v.line)
        assertEquals(MicLook.Waiting, v.mic)
        assertEquals(0, v.bars)
        assertNull(v.action)
    }

    @Test
    fun problems_with_a_short_line_use_it_on_the_main_screen() {
        assertEquals(R.string.diagnostics_voice_quiet_line, ProblemIds.lineOf(ProblemIds.VOICE_QUIET))
        assertEquals(R.string.diagnostics_voice_clipping_line, ProblemIds.lineOf(ProblemIds.VOICE_CLIPPING))
        assertEquals(R.string.diagnostics_battery_killed_line, ProblemIds.lineOf(ProblemIds.BATTERY_KILLED))
        // No short line: the message is already one short sentence.
        assertEquals(R.string.diagnostics_vpn_active_message, ProblemIds.lineOf(ProblemIds.VPN_ACTIVE))
        // The page keeps the full explanation.
        assertEquals(R.string.diagnostics_voice_quiet_message, ProblemIds.messageOf(ProblemIds.VOICE_QUIET))
        assertEquals(R.string.diagnostics_battery_killed_message, ProblemIds.messageOf(ProblemIds.BATTERY_KILLED))
        // Unstable wifi: the main screen says what it does to the voice, the page says why.
        assertEquals(R.string.voice_may_cut, ProblemIds.lineOf(ProblemIds.UNSTABLE_WIFI))
        assertEquals(R.string.diagnostics_unstable_wifi_message, ProblemIds.messageOf(ProblemIds.UNSTABLE_WIFI))
    }

    @Test
    fun row11_a_problem_from_the_pc_or_the_phone() {
        val v = viewOf(inputs(pc = pc(position = Position.Pocket, problems = listOf(ProblemIds.VOICE_QUIET))))
        assertEquals(R.string.position_pocket, v.title)
        // The short line, not the full explanation (that is the problem page).
        assertEquals(R.string.diagnostics_voice_quiet_line, v.line)
        assertEquals(ActionKind.SeeWhatHappens, v.action)
        assertEquals(MicLook.Live, v.mic)
        assertEquals(Route.Wifi, v.route)
        val weak = viewOf(inputs(pc = pc(bars = 1)))
        assertEquals(R.string.voice_may_cut, weak.line)
    }

    @Test
    fun row12_chosen_by_hand_offers_the_way_back() {
        val v = viewOf(inputs(pc = pc(position = Position.Table, chosen = true)))
        assertNull(v.line)
        assertTrue(v.backToAuto)
        assertNull(v.action)
    }

    @Test
    fun row13_connected_and_well() {
        val v = viewOf(inputs(pc = pc(position = Position.Far, bars = 3), cable = true))
        assertEquals(R.string.position_far, v.title)
        assertNull(v.line)
        assertNull(v.action)
        assertEquals(Route.Cable, v.route)
        assertEquals(3, v.bars)
    }

    @Test
    fun row14_busy_update_and_failed() {
        val busy = viewOf(inputs(session = Session.Off, engine = EngineState.BUSY))
        assertEquals(R.string.busy, busy.line)
        assertEquals(ActionKind.TryAgain, busy.action)
        assertEquals(MicLook.Idle, busy.mic)
        assertTrue(busy.settingsVisible)
        assertNull(busy.route)
        val upd = viewOf(inputs(session = Session.Off, engine = EngineState.UPDATE_PC))
        assertEquals(R.string.update_pc, upd.line)
        assertNull(upd.action)
        val failed = viewOf(inputs(session = Session.Off, engine = EngineState.FAILED))
        assertEquals(R.string.failed, failed.line)
        assertEquals(ActionKind.TryAgain, failed.action)
    }

    // ---- the rules around the table ----

    @Test
    fun no_line_when_all_is_well() {
        val v = viewOf(inputs(pc = pc()))
        assertNull(v.line)
        assertNull(v.action)
        assertFalse(v.backToAuto)
        assertNull(viewOf(inputs(pc = null)).line)
    }

    @Test
    fun back_to_auto_when_chosen_on_either_side() {
        // The PC owns the position and reports `chosen` whoever chose it.
        assertTrue(viewOf(inputs(pc = pc(chosen = true))).backToAuto)
        assertFalse(viewOf(inputs(pc = pc(chosen = false))).backToAuto)
    }

    @Test
    fun unknown_position_has_no_title() {
        val v = viewOf(inputs(pc = pc(position = Position.Unknown)))
        assertNull(v.title)
        // An older PC (nothing synced) is the same.
        val old = viewOf(inputs(pc = null))
        assertNull(old.title)
        val unsynced = viewOf(inputs(pc = pc(position = Position.Ear, synced = false)))
        assertNull(unsynced.title)
    }

    @Test
    fun optimistic_mute_shows_wish() {
        val v = viewOf(inputs(pc = pc(muted = false, acked = 4), pendingMute = PendingMute(true, 9_700, 5)))
        assertEquals(MicLook.Muted, v.mic)
        assertNull(v.line)
    }

    @Test
    fun optimistic_mute_reverts_after_1s() {
        val sent = PendingMute(true, 9_000, 5)
        val v = viewOf(inputs(pc = pc(muted = false, acked = 4), pendingMute = sent, nowMs = 10_000))
        assertEquals(MicLook.Live, v.mic)
        assertEquals(R.string.mute_failed, v.line)
        // Just under a second: still the wish.
        val soon = viewOf(inputs(pc = pc(muted = false, acked = 4), pendingMute = sent, nowMs = 9_999))
        assertEquals(MicLook.Muted, soon.mic)
        // Answered: the PC's value, no complaint.
        val done = viewOf(inputs(pc = pc(muted = true, acked = 5), pendingMute = sent, nowMs = 10_000))
        assertEquals(MicLook.Muted, done.mic)
        assertNull(done.line)
    }

    @Test
    fun mic_restarting_shows_the_waiting_arc() {
        // Unmuting after the microphone was turned off: the arc turns until the voice is back (spec 6.6).
        val v = viewOf(inputs(pc = null, localMuted = false, micRestarting = true))
        assertEquals(MicLook.Restarting, v.mic)
        assertEquals(MicLook.Live, viewOf(inputs(pc = null, localMuted = false)).mic)
    }

    @Test
    fun old_pc_mutes_locally() {
        assertEquals(MicLook.Muted, viewOf(inputs(pc = null, localMuted = true)).mic)
        assertEquals(MicLook.Live, viewOf(inputs(pc = null, localMuted = false)).mic)
        // A wish never waits for an answer an old PC cannot give.
        val v = viewOf(inputs(pc = null, localMuted = true, pendingMute = PendingMute(true, 0, 1)))
        assertEquals(MicLook.Muted, v.mic)
        assertNull(v.line)
    }

    @Test
    fun pc_problem_with_phone_fix_offers_page() {
        for (id in listOf(ProblemIds.PHONE_NO_WIFI, ProblemIds.VOICE_CLIPPING, ProblemIds.VPN_ACTIVE)) {
            val v = viewOf(inputs(pc = pc(problems = listOf(id))))
            assertEquals(ActionKind.SeeWhatHappens, v.action)
            assertEquals(id, v.problem)
        }
    }

    @Test
    fun pc_problem_with_pc_fix_says_look_at_pc() {
        for (id in listOf(ProblemIds.VIRTUAL_MIC_MISSING, ProblemIds.FIREWALL_BLOCKING, ProblemIds.DISCORD_NOT_USING_MIC)) {
            val v = viewOf(inputs(pc = pc(problems = listOf(id))))
            assertEquals(R.string.look_at_pc, v.line)
            assertNull(v.action)
            assertNull(v.problem)
        }
        // An id from a newer PC is not shown.
        assertNull(viewOf(inputs(pc = pc(problems = listOf(999)))).line)
    }

    @Test
    fun mute_wish_seq_wraps_around() {
        val sent = PendingMute(true, 9_000, 0)
        val soon = viewOf(inputs(pc = pc(muted = false, acked = 65535), pendingMute = sent, nowMs = 9_500))
        assertEquals(MicLook.Muted, soon.mic)
        val late = viewOf(inputs(pc = pc(muted = false, acked = 65535), pendingMute = sent, nowMs = 10_000))
        assertEquals(MicLook.Live, late.mic)
        assertEquals(R.string.mute_failed, late.line)
    }

    @Test
    fun phone_problems_never_say_look_at_pc() {
        val bt = viewOf(inputs(pc = pc(), phoneProblems = listOf(ProblemIds.BLUETOOTH_DELAY)))
        assertNull(bt.action)
        assertNotEquals(R.string.look_at_pc, bt.line)
        val data = viewOf(inputs(pc = pc(problems = listOf(ProblemIds.CABLE_MOBILE_DATA))))
        assertEquals(R.string.cable_mobile_data, data.line)
        assertNull(data.action)
    }

    @Test
    fun row11_takes_the_most_important_from_either_side() {
        val v = viewOf(
            inputs(
                pc = pc(problems = listOf(ProblemIds.VOICE_QUIET)),
                phoneProblems = listOf(ProblemIds.PHONE_NO_WIFI),
            ),
        )
        assertEquals(ProblemIds.PHONE_NO_WIFI, v.problem)
        val w = viewOf(
            inputs(
                pc = pc(problems = listOf(ProblemIds.FIREWALL_BLOCKING)),
                phoneProblems = listOf(ProblemIds.VOICE_QUIET),
            ),
        )
        assertEquals(R.string.look_at_pc, w.line)
        // Phone problems show with an old PC too.
        val old = viewOf(inputs(pc = null, phoneProblems = listOf(ProblemIds.VPN_ACTIVE)))
        assertEquals(ProblemIds.VPN_ACTIVE, old.problem)
    }

    @Test
    fun update_after_pairing_offers_no_scan() {
        for (t in listOf(R.string.update_pc, R.string.update_phone, R.string.update_needed)) {
            val v = viewOf(inputs(pairing = PairState.Ended(t), session = Session.Off, computer = null))
            assertEquals(t, v.line)
            assertNull(v.action)
        }
    }

    @Test
    fun idle_hint_only_before_first_session() {
        val first = viewOf(inputs(session = Session.Off, engine = EngineState.STOPPED, firstSessionDone = false))
        val later = viewOf(inputs(session = Session.Off, engine = EngineState.STOPPED, firstSessionDone = true))
        assertEquals(R.string.tap_to_talk, first.line)
        assertNull(later.line)
    }

    @Test
    fun numbers_only_in_advanced() {
        val n = Numbers(20_000, 5, 1_000, 3)
        assertNull(viewOf(inputs(pc = pc(), showNumbers = false, localNumbers = n)).numbers)
        assertEquals(n, viewOf(inputs(pc = pc(), showNumbers = true, localNumbers = n)).numbers)
    }

    @Test
    fun problem_ids_are_the_wire_values() {
        assertEquals(1, ProblemIds.PHONE_NO_WIFI)
        assertEquals(16, ProblemIds.OUTPUT_STOPPED)
        assertEquals(setOf(1, 2, 3, 4, 5, 7, 8, 12, 15), ProblemIds.PHONE_FIXABLE)
    }
}
