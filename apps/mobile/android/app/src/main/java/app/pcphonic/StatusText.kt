package app.pcphonic

import uniffi.pcphonic_mobile.Diagnostic
import uniffi.pcphonic_mobile.EngineState
import uniffi.pcphonic_mobile.EngineStats
import uniffi.pcphonic_mobile.PairResult

/*
 * What the user reads for each engine state, pairing outcome and diagnostic (spec §7.3, §5.3, §6).
 * Pure functions with exhaustive `when`s: a new value in the Rust API fails to compile here until
 * it gets its text.
 */

/** The status line for an engine [state]. */
fun statusRes(state: EngineState): Int = when (state) {
    EngineState.STOPPED -> R.string.stopped
    EngineState.SEARCHING -> R.string.searching
    EngineState.CONNECTING -> R.string.connecting
    EngineState.STREAMING -> R.string.connected
    EngineState.PC_AWAY -> R.string.pc_away
    EngineState.BUSY -> R.string.busy
    EngineState.FORGOTTEN -> R.string.forgotten
    EngineState.UPDATE_PC -> R.string.update_pc
    EngineState.UPDATE_PHONE -> R.string.update_phone
    EngineState.UPDATE_NEEDED -> R.string.update_needed
    EngineState.GAVE_UP -> R.string.search_stopped_notif
    EngineState.FAILED -> R.string.failed
}

/** The second, smaller line under the status, if the state has one. */
fun hintRes(state: EngineState): Int? = when (state) {
    EngineState.PC_AWAY -> R.string.pc_away_hint
    else -> null
}

/** What a pairing attempt ended in. */
fun pairResultRes(r: PairResult): Int = when (r) {
    is PairResult.Paired -> R.string.paired
    PairResult.Expired -> R.string.code_expired
    PairResult.Used -> R.string.code_used
    PairResult.NotOurs -> R.string.code_not_ours
    PairResult.UpdatePc -> R.string.update_pc
    PairResult.UpdatePhone -> R.string.update_phone
    PairResult.UpdateNeeded -> R.string.update_needed
    PairResult.IdentityDamaged -> R.string.identity_damaged
    is PairResult.Unreachable -> r.diagnostic?.let(::diagnosticRes) ?: R.string.pc_not_found
}

/** Why the computer cannot be found. */
fun diagnosticRes(d: Diagnostic): Int = when (d) {
    Diagnostic.PHONE_NOT_ON_WIFI -> R.string.phone_no_wifi
    Diagnostic.DIFFERENT_NETWORKS -> R.string.different_networks
    Diagnostic.ROUTER_ISOLATION -> R.string.router_isolation
    Diagnostic.CHARGE_ONLY_CABLE -> R.string.cable_charge_only
}

/**
 * The engine's diagnostic [d], if the screen shows it in [state]: only while searching for a
 * computer not yet reached. A computer that was connected and went quiet is most likely just off or
 * asleep, so neither the wifi nor the cable is the answer then.
 */
fun shownDiagnostic(state: EngineState, d: Diagnostic?): Diagnostic? =
    if (state == EngineState.SEARCHING) d else null

/** Whether the cable is the way out of [d] (the wifi cannot carry the voice). */
fun suggestsCable(d: Diagnostic): Boolean = when (d) {
    Diagnostic.PHONE_NOT_ON_WIFI, Diagnostic.DIFFERENT_NETWORKS, Diagnostic.ROUTER_ISOLATION -> true
    Diagnostic.CHARGE_ONLY_CABLE -> false
}

/** States in which the engine has stopped searching on its own and the service should end. */
fun isTerminal(state: EngineState): Boolean = when (state) {
    EngineState.FORGOTTEN, EngineState.UPDATE_PC, EngineState.UPDATE_PHONE,
    EngineState.UPDATE_NEEDED, EngineState.GAVE_UP, EngineState.FAILED,
    -> true
    EngineState.STOPPED, EngineState.SEARCHING, EngineState.CONNECTING,
    EngineState.STREAMING, EngineState.PC_AWAY, EngineState.BUSY,
    -> false
}

/**
 * The arguments of `dev_event_stats` in the Advanced view: sensor-event datagrams sent, then
 * events dropped unsent (Advanced mode may show numbers).
 */
fun devEventStatsArgs(s: EngineStats): Array<String> =
    arrayOf(s.eventDatagrams.toString(), s.eventsUnsent.toString())
