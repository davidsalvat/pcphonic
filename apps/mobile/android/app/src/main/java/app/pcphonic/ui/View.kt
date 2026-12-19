package app.pcphonic.ui

import android.Manifest
import android.annotation.SuppressLint
import androidx.annotation.StringRes
import app.pcphonic.PairState
import app.pcphonic.R
import app.pcphonic.SavedComputer
import app.pcphonic.ui.components.MicLook
import app.pcphonic.ui.components.Route
import uniffi.pcphonic_mobile.Diagnostic
import uniffi.pcphonic_mobile.EngineState
import uniffi.pcphonic_mobile.EngineStats
import uniffi.pcphonic_mobile.PairResult

/*
 * What the phone's main screen shows, as one pure function of what is known (spec §6.3), mirroring
 * the desktop's `view.ts`. No Android, no Compose: the JVM tests cover every row of the table.
 * Exhaustive `when`s: a new value in the Rust API fails to compile here until it gets its text.
 */

// ---- Inputs ----

/** A permission sentence shown as the title block's line (spec §7). */
@SuppressLint("InlinedApi") // Constant strings; each is only requested on the Android version that has it.
enum class Notice(val permission: String?) {
    MicReason(Manifest.permission.RECORD_AUDIO),
    MicDenied(null),

    NotifReason(Manifest.permission.POST_NOTIFICATIONS),

    LocalNetworkReason(Manifest.permission.ACCESS_LOCAL_NETWORK),
    LocalNetworkDenied(null),
}

/** Whether the voice service is running. */
enum class Session { Off, On }

/** The position the PC reports (wire enum `Position`, spec §13.2: 0 unknown … 5 far). */
enum class Position { Unknown, Ear, Hand, Table, Pocket, Far }

/**
 * What the PC says about the session (spec §13.2 `PcState`). Mirrors the future UniFFI record and is
 * replaced by the engine's own type when the sync lands; until then the app always passes null.
 */
data class PcStateView(
    /** Increments per message; the phone keeps the highest. */
    val rev: Long,
    /** The last [PendingMute.seq] the PC has applied. */
    val acked: Int,
    val muted: Boolean,
    val position: Position,
    /** The position was chosen by hand (on either device). */
    val chosen: Boolean,
    val denoise: Boolean,
    /** 0..4. */
    val bars: Int,
    /** Active problem ids, most important first. */
    val problems: List<Int>,
    /** The PC speaks the sync messages (protocol minor 3). False: treated exactly as no PcState. */
    val synced: Boolean,
)

/** A mute wish sent and not yet answered (spec §6.4). */
data class PendingMute(val wanted: Boolean, val sentAtMs: Long, val seq: Int)

/** The Advanced view's numbers (spec §13.2 `numbers`); null where not measured (not shown). */
data class Numbers(val delayUs: Long?, val lossPermille: Int?, val jitterUs: Long?, val driftPpm: Int?)

/**
 * Everything [viewOf] needs.
 *
 * [engine] is the engine's state while a session runs and the last outcome (busy, update needed…)
 * after it ended. The fields after [showNumbers] have defaults because they come from sources a
 * later task wires: [localMuted] is the phone-side mute used when [pc] is null or not synced.
 */
data class Inputs(
    val notice: Notice?,
    val pairing: PairState?,
    val session: Session,
    val engine: EngineState,
    val diagnostic: Diagnostic?,
    val computer: SavedComputer?,
    val pc: PcStateView?,
    val pendingMute: PendingMute?,
    val firstSessionDone: Boolean,
    val nowMs: Long,
    val showNumbers: Boolean,
    val localMuted: Boolean = false,
    /** A refused permission is blocked for good: only the system settings can grant it. */
    val permissionBlocked: Boolean = false,
    /** The session runs over the USB cable. */
    val cable: Boolean = false,
    /** The phone's identity is damaged (row 7). */
    val identityDamaged: Boolean = false,
    /** Numbers the phone has itself; the PC's are used instead once they exist. */
    val localNumbers: Numbers? = null,
    /** Problems the phone detected itself (ids), shown with the PC's in row 11. */
    val phoneProblems: List<Int> = emptyList(),
    /** The microphone is restarting after a long mute (spec 6.6): the button waits. */
    val micRestarting: Boolean = false,
)

// ---- Output ----

/** The one action under the line (spec §6.3). */
enum class ActionKind {
    /** "Seguir": go on to the system permission dialog. */
    Continue,

    /** "Intentar otra vez". */
    TryAgain,

    /** "Abrir ajustes". */
    OpenSettings,

    /** "Escanear el código". */
    Scan,

    /** "Conectar", with the link "Cancelar" beside it. */
    ConfirmLink,

    /** "Conectar de nuevo". */
    Reconnect,

    /** "Ver qué pasa": opens the problem page of [MainView.problem]. */
    SeeWhatHappens,
}

data class MainView(
    @StringRes val title: Int?,
    @StringRes val line: Int?,
    val action: ActionKind?,
    val mic: MicLook,
    val route: Route?,
    val bars: Int,
    /** The link "Volver a automático". */
    val backToAuto: Boolean,
    val numbers: Numbers?,
    /** False where the table says the mic is hidden (rows 3, 4, 6, 7). */
    val micVisible: Boolean = true,
    /** The settings icon alone, without a route ("settings only" rows 8 and 14). */
    val settingsVisible: Boolean = false,
    /**
     * The [ProblemIds] value that [ActionKind.SeeWhatHappens] opens. With [ActionKind.Scan] (row 6)
     * it is offered as the link "Ver qué pasa" beside the scan.
     */
    val problem: Int? = null,
)

/** The problem ids that travel on the wire (spec §13.2); values are never reused. */
object ProblemIds {
    const val PHONE_NO_WIFI = 1
    const val DIFFERENT_NETWORKS = 2
    const val ROUTER_ISOLATION = 3
    const val CHARGE_ONLY_CABLE = 4
    const val VPN_ACTIVE = 5
    const val VIRTUAL_MIC_MISSING = 6
    const val VOICE_QUIET = 7
    const val VOICE_CLIPPING = 8
    const val FIREWALL_BLOCKING = 9
    const val DISCORD_NOT_USING_MIC = 10
    const val DOUBLE_NOISE_REMOVAL = 11
    const val BATTERY_KILLED = 12
    const val CABLE_MOBILE_DATA = 13
    const val BLUETOOTH_DELAY = 14
    const val UNSTABLE_WIFI = 15
    const val OUTPUT_STOPPED = 16

    /** Problems whose fix is on the phone, so the phone has a page for them (spec §10). */
    val PHONE_FIXABLE: Set<Int> = setOf(
        PHONE_NO_WIFI, DIFFERENT_NETWORKS, ROUTER_ISOLATION, CHARGE_ONLY_CABLE, VPN_ACTIVE,
        VOICE_QUIET, VOICE_CLIPPING, BATTERY_KILLED, UNSTABLE_WIFI,
    )

    /** The problem the phone's own [Diagnostic] stands for. */
    fun of(d: Diagnostic): Int = when (d) {
        Diagnostic.PHONE_NOT_ON_WIFI -> PHONE_NO_WIFI
        Diagnostic.DIFFERENT_NETWORKS -> DIFFERENT_NETWORKS
        Diagnostic.ROUTER_ISOLATION -> ROUTER_ISOLATION
        Diagnostic.CHARGE_ONLY_CABLE -> CHARGE_ONLY_CABLE
    }

    /**
     * The short line for a problem on the main screen: the catalog's `diagnostics.<id>.line`
     * where the message is longer than one short sentence, the message otherwise; null where no
     * phone text exists for it yet.
     */
    @StringRes
    fun lineOf(id: Int): Int? = when (id) {
        VOICE_QUIET -> R.string.diagnostics_voice_quiet_line
        VOICE_CLIPPING -> R.string.diagnostics_voice_clipping_line
        BATTERY_KILLED -> R.string.diagnostics_battery_killed_line
        // What it does to the voice; its page says why.
        UNSTABLE_WIFI -> R.string.voice_may_cut
        else -> messageOf(id)
    }

    /** The full sentence for a problem (its page, spec §10); null where no phone text exists for it yet. */
    @StringRes
    fun messageOf(id: Int): Int? = when (id) {
        PHONE_NO_WIFI -> R.string.diagnostics_phone_no_wifi_message
        DIFFERENT_NETWORKS -> R.string.diagnostics_different_networks_message
        ROUTER_ISOLATION -> R.string.diagnostics_router_isolation_message
        CHARGE_ONLY_CABLE -> R.string.diagnostics_charge_only_cable_message
        VPN_ACTIVE -> R.string.diagnostics_vpn_active_message
        CABLE_MOBILE_DATA -> R.string.cable_mobile_data
        VOICE_QUIET -> R.string.diagnostics_voice_quiet_message
        VOICE_CLIPPING -> R.string.diagnostics_voice_clipping_message
        BATTERY_KILLED -> R.string.diagnostics_battery_killed_message
        UNSTABLE_WIFI -> R.string.diagnostics_unstable_wifi_message
        else -> null
    }

    /** Problems only the phone can detect (spec 13.4): never answered with "look at the PC". */
    val PHONE_SIDE: Set<Int> = setOf(CABLE_MOBILE_DATA, BLUETOOTH_DELAY)

    /**
     * Importance, most important first. A stand-in: the shared rank table in `crates/diagnostics`
     * replaces it when sync lands so both apps pick the same problem.
     */
    private val RANK: List<Int> = listOf(
        PHONE_NO_WIFI, DIFFERENT_NETWORKS, ROUTER_ISOLATION, CHARGE_ONLY_CABLE, VPN_ACTIVE,
        FIREWALL_BLOCKING, VIRTUAL_MIC_MISSING, OUTPUT_STOPPED, UNSTABLE_WIFI, BATTERY_KILLED,
        DISCORD_NOT_USING_MIC, DOUBLE_NOISE_REMOVAL, VOICE_QUIET, VOICE_CLIPPING,
        CABLE_MOBILE_DATA, BLUETOOTH_DELAY,
    )

    /**
     * The most important known problem of the phone's own [phone] and the PC's [pc] lists, with
     * whether it came from the phone. The phone's wins a tie.
     */
    fun mostImportant(phone: List<Int>, pc: List<Int>): Pair<Int, Boolean>? =
        (phone.filter(::isKnown).map { it to true } + pc.filter(::isKnown).map { it to false })
            .minByOrNull { RANK.indexOf(it.first) }

    /** Whether this build knows the id (newer PCs may send ids it does not). */
    fun isKnown(id: Int): Boolean = id in PHONE_NO_WIFI..OUTPUT_STOPPED
}

// ---- The mapping ----

/** Weak connection: one bar or none (as the desktop's `weak`). */
private const val WEAK_BARS = 1

/** How long a mute wish waits for the PC's answer (spec §6.4). */
private const val MUTE_ANSWER_MS = 1_000L

/**
 * The view for [i]: the first row of the §6.3 table that matches wins. Rows 1 and 2 (permissions)
 * only change the line, action and (row 2) mic of the state underneath.
 */
fun viewOf(i: Inputs): MainView {
    val base = stateView(i)
    val n = i.notice ?: return base
    return if (n.permission != null) {
        // Row 1: the reason, "Seguir"; title, mic and route stay as they are.
        base.copy(line = noticeRes(n), action = ActionKind.Continue, backToAuto = false, problem = null)
    } else {
        // Row 2: what is lost, and the way to get it back.
        base.copy(
            title = null,
            line = noticeRes(n),
            action = if (i.permissionBlocked) ActionKind.OpenSettings else ActionKind.TryAgain,
            mic = MicLook.Idle,
            micVisible = true,
            route = null,
            bars = 0,
            backToAuto = false,
            numbers = null,
            settingsVisible = false,
            problem = null,
        )
    }
}

@StringRes
private fun noticeRes(n: Notice): Int = when (n) {
    Notice.MicReason -> R.string.permissions_microphone_reason
    Notice.MicDenied -> R.string.permissions_microphone_denied
    Notice.NotifReason -> R.string.permissions_notifications_reason
    Notice.LocalNetworkReason -> R.string.permissions_local_network_reason
    Notice.LocalNetworkDenied -> R.string.permissions_local_network_denied
}

/** Rows 3 to 14. */
private fun stateView(i: Inputs): MainView {
    // Two deliberate departures from the table's numbering, do not "fix" them back:
    // - Rows 4 to 6 (a pairing on screen) are checked before row 3: a first-run pairing has no saved
    //   computer yet, so row 3 would otherwise hide its own progress and result.
    // - Row 14 is checked before row 8: an ended session's outcome (busy, update, failed) is stored in
    //   the engine state and must show instead of the plain idle screen.
    // A finished pairing falls through to the state it leaves.
    when (val p = i.pairing) {
        PairState.ConfirmLink -> return pairingView(R.string.confirm_link_title, ActionKind.ConfirmLink)
        PairState.Preparing -> return pairingView(R.string.scanner_preparing, null, waiting = true)
        PairState.Connecting -> return pairingView(R.string.connecting, null, waiting = true)
        is PairState.Ended -> if (!p.paired) {
            val action = when (p.text) {
                R.string.identity_damaged -> ActionKind.Reconnect
                // Updating an app is not fixed by scanning again (as row 14).
                R.string.update_pc, R.string.update_phone, R.string.update_needed -> null
                else -> ActionKind.Scan
            }
            // Not found because of the wifi: "Ver qué pasa" beside the scan leads to the cable (spec §6.5).
            // Only where a page exists, so the link never leads nowhere.
            val problem = p.diagnostic?.takeIf { action == ActionKind.Scan && suggestsCable(it) }
                ?.let(ProblemIds::of)?.takeIf { problemPageOf(it) != null }
            return pairingView(p.text, action).copy(problem = problem)
        }
        null -> Unit
    }
    // Row 3: nothing saved yet.
    val computer = i.computer ?: return pairingView(R.string.connect_hint, ActionKind.Scan)
    // Row 7: the computer or this phone's identity is no longer valid.
    if (computer.forgotten || i.engine == EngineState.FORGOTTEN) {
        return pairingView(R.string.forgotten, ActionKind.Reconnect)
    }
    if (i.identityDamaged) return pairingView(R.string.identity_damaged, ActionKind.Reconnect)

    // Row 14: the engine ended in, or is held by, a state that needs the user to retry or update.
    when (i.engine) {
        EngineState.BUSY, EngineState.FAILED, EngineState.GAVE_UP ->
            return stoppedView(statusRes(i.engine), ActionKind.TryAgain)
        EngineState.UPDATE_PC, EngineState.UPDATE_PHONE, EngineState.UPDATE_NEEDED ->
            return stoppedView(statusRes(i.engine), null)
        else -> Unit
    }

    // Row 8: saved computer, no session.
    if (i.session == Session.Off) {
        return stoppedView(if (i.firstSessionDone) null else R.string.tap_to_talk, null)
    }

    val route = if (i.cable) Route.Cable else Route.Wifi
    return when (i.engine) {
        // Row 9: the session started and the computer was not reached (yet).
        EngineState.STOPPED, EngineState.SEARCHING -> {
            val d = shownDiagnostic(EngineState.SEARCHING, i.diagnostic)
            searchingView(
                route,
                line = if (d != null) diagnosticRes(d) else R.string.searching,
                action = if (d != null) ActionKind.SeeWhatHappens else null,
                problem = d?.let(ProblemIds::of),
            )
        }
        EngineState.CONNECTING -> searchingView(route, R.string.connecting, null, null)
        // Row 10: known, not answering.
        EngineState.PC_AWAY -> searchingView(route, R.string.pc_away, null, null)
        EngineState.STREAMING -> connectedView(i, route)
        // Handled above; listed so a new engine state fails to compile here.
        EngineState.BUSY, EngineState.FAILED, EngineState.GAVE_UP, EngineState.UPDATE_PC,
        EngineState.UPDATE_PHONE, EngineState.UPDATE_NEEDED, EngineState.FORGOTTEN,
        -> stoppedView(statusRes(i.engine), null)
    }
}

private fun pairingView(@StringRes line: Int, action: ActionKind?, waiting: Boolean = false) = MainView(
    title = null, line = line, action = action,
    mic = if (waiting) MicLook.Waiting else MicLook.Idle, route = null, bars = 0,
    backToAuto = false, numbers = null, micVisible = waiting,
)

/** Rows 8 and 14: idle mic, only the settings icon. */
private fun stoppedView(@StringRes line: Int?, action: ActionKind?) = MainView(
    title = null, line = line, action = action,
    mic = MicLook.Idle, route = null, bars = 0, backToAuto = false, numbers = null,
    settingsVisible = true,
)

private fun searchingView(route: Route, @StringRes line: Int, action: ActionKind?, problem: Int?) = MainView(
    title = null, line = line, action = action,
    mic = MicLook.Waiting, route = route, bars = 0, backToAuto = false, numbers = null,
    settingsVisible = true, problem = problem,
)

/** Rows 11 to 13: connected. */
private fun connectedView(i: Inputs, route: Route): MainView {
    // A PC that does not speak the sync messages is as good as no PC state: no title, local mute.
    val pc = i.pc?.takeIf { it.synced }
    val position = pc?.position ?: Position.Unknown
    val title = when (position) {
        Position.Ear -> R.string.position_ear
        Position.Hand -> R.string.position_hand
        Position.Table -> R.string.position_table
        Position.Pocket -> R.string.position_pocket
        Position.Far -> R.string.position_far
        Position.Unknown -> null
    }

    var muted = pc?.muted ?: i.localMuted
    var muteFailed = false
    val pending = i.pendingMute
    if (pc != null && pending != null && !answered(pc.acked, pending.seq)) {
        if (i.nowMs - pending.sentAtMs >= MUTE_ANSWER_MS) muteFailed = true else muted = pending.wanted
    }

    // Without the PC's numbers the signal strength is unknown: a healthy stream is shown as full
    // (EngineState carries nothing finer), and the weak-signal line needs the PC's value.
    val bars = (pc?.bars ?: 4).coerceIn(0, 4)

    var line: Int? = null
    var action: ActionKind? = null
    var problem: Int? = null
    when {
        muteFailed -> line = R.string.mute_failed
        else -> {
            val top = ProblemIds.mostImportant(i.phoneProblems, pc?.problems.orEmpty())
            if (top != null) {
                val (id, fromPhone) = top
                when {
                    id in ProblemIds.PHONE_FIXABLE -> {
                        // The page carries the sentence when no short line exists for the problem.
                        line = ProblemIds.lineOf(id)
                        action = ActionKind.SeeWhatHappens
                        problem = id
                    }
                    // Detected by the phone, no page in spec 10: its own line, never "look at the PC".
                    fromPhone || id in ProblemIds.PHONE_SIDE -> line = ProblemIds.lineOf(id)
                    else -> line = R.string.look_at_pc
                }
            } else if (pc != null && bars <= WEAK_BARS) {
                line = R.string.voice_may_cut
            }
        }
    }
    return MainView(
        title = title, line = line, action = action,
        mic = if (i.micRestarting) MicLook.Restarting else if (muted) MicLook.Muted else MicLook.Live,
        route = route, bars = bars,
        // One line and at most one action: the way back to automatic shows when no action does.
        backToAuto = pc?.chosen == true && action == null,
        numbers = if (i.showNumbers) i.localNumbers else null,
        settingsVisible = true, problem = problem,
    )
}

/** Whether the PC has applied the wish numbered [seq] (16-bit sequence, wrap-safe). */
private fun answered(acked: Int, seq: Int): Boolean = ((seq - acked) and 0xFFFF) !in 1..0x7FFF

// ---- Text mappings (formerly StatusText.kt) ----

/** The line for an engine [state]; null where the drawing and the button already say it (stopped, streaming). */
fun statusRes(state: EngineState): Int? = when (state) {
    EngineState.STOPPED -> null
    EngineState.SEARCHING -> R.string.searching
    EngineState.CONNECTING -> R.string.connecting
    EngineState.STREAMING -> null
    EngineState.PC_AWAY -> R.string.pc_away
    EngineState.BUSY -> R.string.busy
    EngineState.FORGOTTEN -> R.string.forgotten
    EngineState.UPDATE_PC -> R.string.update_pc
    EngineState.UPDATE_PHONE -> R.string.update_phone
    EngineState.UPDATE_NEEDED -> R.string.update_needed
    EngineState.GAVE_UP -> R.string.search_stopped_notif
    EngineState.FAILED -> R.string.failed
}

/** What a pairing attempt ended in; null for a success, which ends on the idle screen (spec 6.4). */
fun pairResultRes(r: PairResult): Int? = when (r) {
    is PairResult.Paired -> null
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
    Diagnostic.PHONE_NOT_ON_WIFI -> R.string.diagnostics_phone_no_wifi_message
    Diagnostic.DIFFERENT_NETWORKS -> R.string.diagnostics_different_networks_message
    Diagnostic.ROUTER_ISOLATION -> R.string.diagnostics_router_isolation_message
    Diagnostic.CHARGE_ONLY_CABLE -> R.string.diagnostics_charge_only_cable_message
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
 * "Mostrar números" from what the phone measures itself, until the PC's numbers arrive (spec
 * §13.2): the delay is half the connection's round trip (the network's share only); loss,
 * variation and clock drift are measured on the PC, so they stay unknown. Null when there is no
 * round trip yet.
 */
fun localNumbersOf(s: EngineStats?): Numbers? {
    val rtt = s?.rttUs ?: return null
    if (rtt == 0uL) return null
    return Numbers(delayUs = (rtt / 2uL).toLong(), lossPermille = null, jitterUs = null, driftPpm = null)
}
