package app.pcphonic

import android.content.Context
import app.pcphonic.ui.Notice
import app.pcphonic.ui.pairResultRes
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.pcphonic_mobile.Diagnostic
import uniffi.pcphonic_mobile.PairResult
import uniffi.pcphonic_mobile.PairingLink

/** Where connecting to a computer (its code) stands, for the screen. */
sealed interface PairState {
    /** The scanner part is being downloaded. */
    data object Preparing : PairState

    /** A code arrived from outside the app (a link): nothing happens until the user taps Connect. */
    data object ConfirmLink : PairState

    /** Code accepted, talking to the computer. */
    data object Connecting : PairState

    /** How it ended: [text] for the status line; [diagnostic] when the cable may help. */
    data class Ended(val text: Int, val paired: Boolean = false, val diagnostic: Diagnostic? = null) : PairState
}

/** Where a code came from. */
enum class CodeSource {
    /** The in-app scanner: the user just chose to connect. */
    Scanner,

    /** A link opened from outside the app (system camera, another app): it must be confirmed. */
    Link,
}

/** What to do with a read code. */
sealed interface CodeStep {
    /** Go on to connect (after the local network permission). */
    data object Connect : CodeStep

    /** Ask "Connect this phone to your computer?" first. */
    data object Confirm : CodeStep

    /** Not usable: say [text]. */
    data class Show(val text: Int) : CodeStep
}

/**
 * Pure: the step after reading a code. A link delivered by an intent never connects by itself
 * (any app can send one): it needs the user's tap. The scanner is already the user's choice.
 */
fun codeStep(source: CodeSource, link: Engine.Link): CodeStep = when (link) {
    Engine.Link.NotOurs -> CodeStep.Show(R.string.code_not_ours)
    Engine.Link.UpdatePhone -> CodeStep.Show(R.string.update_phone)
    is Engine.Link.Ok -> when (source) {
        CodeSource.Scanner -> CodeStep.Connect
        CodeSource.Link -> CodeStep.Confirm
    }
}

/** What to do when the screen comes back while it says the local network permission was denied. */
enum class DeniedResume {
    /** Still denied: keep the sentence and its "Try again". */
    KeepNotice,

    /** Granted meanwhile (Settings), nothing pending: back to the normal screen. */
    ClearNotice,

    /** Granted meanwhile and a code is waiting: go on with the pairing, no extra tap. */
    ResumePairing,
}

/** Pure: the step after returning with the local network permission [granted] or not. */
fun afterLocalNetworkDenied(granted: Boolean, linkPending: Boolean): DeniedResume = when {
    !granted -> DeniedResume.KeepNotice
    linkPending -> DeniedResume.ResumePairing
    else -> DeniedResume.ClearNotice
}

/**
 * Pure: the notice to keep when the screen is restored after the process died. The pairing code
 * is deliberately not saved, so a local network notice of the Pair walk would offer a step that
 * can no longer continue: it is dropped and the normal screen shows.
 */
fun restoredNotice(notice: Notice?, walk: PermissionWalk, linkPending: Boolean): Notice? = when {
    walk == PermissionWalk.Pair && !linkPending &&
        (notice == Notice.LocalNetworkReason || notice == Notice.LocalNetworkDenied) -> null
    else -> notice
}

/**
 * Pure: the screen state a finished pairing leaves. Paired is no state at all: the idle screen
 * (row 8), where only a tap on the mic starts the voice (spec 6.4); nothing here starts a session.
 */
fun pairEndState(result: PairResult): PairState? = when (result) {
    is PairResult.Paired -> null
    is PairResult.Unreachable ->
        PairState.Ended(pairResultRes(result) ?: R.string.pc_not_found, diagnostic = result.diagnostic)
    else -> PairState.Ended(pairResultRes(result) ?: R.string.pc_not_found)
}

/** Pure: whether an opened link is a PCphonic pairing link (spec §7.2) by its parts. */
fun isPairingLink(action: String?, scheme: String?, host: String?, path: String?): Boolean =
    action == "android.intent.action.VIEW" && scheme == "https" && host == "pcphonic.app" &&
        path?.startsWith("/p") == true

/**
 * The pairing in progress, kept outside the activity so a rotation or a closed screen does not
 * lose it: the computer consumes the single-use code, so a successful result must always be saved.
 * The pending link lives in memory only and is never logged.
 */
object PairingFlow {
    /** Application-wide: survives activity recreation; the work is short (≤ 10 s). */
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var job: Job? = null

    var state by mutableStateOf<PairState?>(null)

    /** The read code waiting for the user's tap or the local network permission. */
    var pendingLink: PairingLink? = null

    /** True while talking to the computer: new codes are ignored meanwhile. */
    val busy: Boolean
        get() = job?.isActive == true

    /** Pairs with the computer of [pendingLink]; the result is saved before the screen hears of it. */
    fun pair(ctx: Context) {
        val link = pendingLink ?: return
        if (busy) return
        pendingLink = null
        state = PairState.Connecting
        val app = ctx.applicationContext
        job = scope.launch {
            val result = withContext(Dispatchers.IO) {
                val identity = IdentityStore.loadOrCreate(app)
                val r = if (identity == null) {
                    PairResult.IdentityDamaged
                } else {
                    Engine.pairOnce(identity, link, NetWatcher.interfaces())
                }
                when (r) {
                    is PairResult.Paired -> {
                        ComputerStore.upsert(app, r.pc)
                        MicService.clearProblems()
                    }
                    // The next scan makes a new identity.
                    PairResult.IdentityDamaged -> IdentityStore.delete(app)
                    else -> Unit
                }
                r
            }
            state = pairEndState(result)
        }
    }

    /** Forget a pending code and any message (Cancel, Start, a new scan). */
    fun clear() {
        if (busy) return
        pendingLink = null
        state = null
    }
}
