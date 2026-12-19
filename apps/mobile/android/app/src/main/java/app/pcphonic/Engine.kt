package app.pcphonic

import android.os.Build
import android.util.Log
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import uniffi.pcphonic_mobile.DevCongestion
import uniffi.pcphonic_mobile.DevTransport
import uniffi.pcphonic_mobile.EngineConfig
import uniffi.pcphonic_mobile.EngineException
import uniffi.pcphonic_mobile.EngineState
import uniffi.pcphonic_mobile.EngineStats
import uniffi.pcphonic_mobile.Identity
import uniffi.pcphonic_mobile.InputPreset
import uniffi.pcphonic_mobile.NetInterface
import uniffi.pcphonic_mobile.PairResult
import uniffi.pcphonic_mobile.PairingLink
import uniffi.pcphonic_mobile.TrustedPc
import uniffi.pcphonic_mobile.addCandidates as engineAddCandidates
import uniffi.pcphonic_mobile.generateIdentity as engineGenerateIdentity
import uniffi.pcphonic_mobile.networkChanged as engineNetworkChanged
import uniffi.pcphonic_mobile.pairOnce as enginePairOnce
import uniffi.pcphonic_mobile.parsePairingLink as engineParsePairingLink
import uniffi.pcphonic_mobile.screenOn as engineScreenOn
import uniffi.pcphonic_mobile.sensorEvent as engineSensorEvent
import uniffi.pcphonic_mobile.setCapture as engineSetCapture
import uniffi.pcphonic_mobile.setMuted as engineSetMuted
import uniffi.pcphonic_mobile.start as engineStart
import uniffi.pcphonic_mobile.stats as engineStats
import uniffi.pcphonic_mobile.stop as engineStop
import uniffi.pcphonic_mobile.voiceLevel as engineVoiceLevel

/**
 * The Kotlin side of the Rust engine (libpcphonic_mobile.so, through UniFFI).
 *
 * Only commands and low-rate state cross the boundary; audio never does. `start` and `stop` can
 * take up to half a second (opening the microphone, reading the identity), so they run on one
 * background thread, in order. `stats` and the small notifications (`networkChanged`,
 * `addCandidates`, `screenOn`) are cheap and non-blocking. Every call survives a native library
 * that cannot load: the app then shows "something didn't work" instead of crashing.
 *
 * Never log IPs, names, keys, tokens or fingerprints here.
 */
object Engine {
    private const val TAG = "pcphonic"

    /** Phase 2 sends 10 ms frames only (20 ms comes with Opus in phase 3). */
    private const val FRAME_MS: UByte = 10u

    /** What the Kotlin side is doing with the engine, on top of what `stats()` reports. */
    enum class Phase { Idle, Starting, Running, Failed }

    /** Why a start did not happen. */
    enum class StartError {
        /** No usable computer record (missing or damaged): the user must scan the computer's code again. */
        NeedsScan,

        /**
         * This phone's identity cannot be read (missing, or the Keystore failed). Not the computer's
         * fault: the screen says so, and a new scan makes a new identity if it is really gone.
         */
        NoIdentity,

        /**
         * This phone's stored identity is there but cannot be used (its key no longer parses). The
         * computer still trusts the phone, so it is not "forgotten"; the identity is useless, and a
         * new scan pairs a fresh one.
         */
        IdentityDamaged,

        /** Anything else (microphone, native library). */
        Other,
    }

    /** What [start] needs, read on the engine thread (Keystore and file reads are slow). */
    /** [unprocessedProperty]: `AudioManager.PROPERTY_SUPPORT_AUDIO_SOURCE_UNPROCESSED`, for the default source. */
    class StartInput(
        val identity: Identity?,
        val pc: TrustedPc?,
        val interfaces: List<NetInterface>,
        val unprocessedProperty: String?,
    )

    private val worker: ExecutorService =
        Executors.newSingleThreadExecutor { r -> Thread(r, "pcphonic-engine") }

    /** Numbers each start/stop request: only the latest one may set [phase] when it finishes. */
    private val requests = AtomicInteger()

    @Volatile
    var phase: Phase = Phase.Idle
        private set

    /**
     * Microphone processing for the next start, as the developer menu chose it; null: the default
     * for this phone, [presetFor].
     */
    @Volatile
    var inputPreset: InputPreset? = null

    /** Transport for the next start (developer menu; `UdpLegacy` only for the A/B comparison). */
    @Volatile
    var devTransport: DevTransport = DevTransport.QUIC

    /** Mic sender's congestion controller for the next start (developer menu). */
    @Volatile
    var devCongestion: DevCongestion = DevCongestion.FLOOR

    /** Shown on the computer only (`Build.MANUFACTURER + " " + Build.MODEL`); never logged. */
    val deviceName: String
        get() = "${Build.MANUFACTURER} ${Build.MODEL}"

    /**
     * Starts the engine on the background thread and reports there: null on success (a running
     * engine counts), or why not. [input] runs on that thread first. Nothing to clean up after a
     * failure: the Rust side keeps no engine then.
     */
    fun start(input: () -> StartInput, onDone: (StartError?) -> Unit) {
        val request = requests.incrementAndGet()
        phase = Phase.Starting
        val chosen = inputPreset
        val transport = devTransport
        val congestion = devCongestion
        worker.execute {
            val error = try {
                val inp = input()
                val preset = presetFor(chosen, inp.unprocessedProperty)
                val identity = inp.identity
                val pc = inp.pc
                if (transport == DevTransport.QUIC && pc == null) {
                    StartError.NeedsScan
                } else if (transport == DevTransport.QUIC && identity == null) {
                    StartError.NoIdentity
                } else {
                    // UdpLegacy needs no identity: Rust ignores this empty one.
                    val id = identity ?: Identity(ByteArray(0), ByteArray(0))
                    try {
                        engineStart(
                            EngineConfig(preset, FRAME_MS, deviceName, id, pc, inp.interfaces, transport, congestion),
                        )
                        null
                    } finally {
                        // Rust took its own copy (and zeroizes it): wipe ours.
                        id.keyPkcs8.fill(0)
                    }
                }
            } catch (t: Throwable) {
                // Only the kind is logged: the message could carry system details we do not log.
                if (t !is EngineException.AlreadyRunning) Log.w(TAG, "engine start failed: ${t.javaClass.simpleName}")
                startErrorFor(t)
            }
            if (requests.get() == request) phase = if (error == null) Phase.Running else Phase.Failed
            onDone(error)
        }
    }

    /**
     * Stops the engine (harmless when not running) on the background thread, then runs [onDone]
     * there. [failed]: the engine broke on its own, so the screen keeps showing that.
     */
    fun stop(failed: Boolean = false, onDone: () -> Unit = {}) {
        val request = requests.incrementAndGet()
        worker.execute {
            try {
                engineStop()
            } catch (t: Throwable) {
                Log.w(TAG, "engine stop failed: ${t.javaClass.simpleName}")
            }
            if (requests.get() == request) phase = if (failed) Phase.Failed else Phase.Idle
            onDone()
        }
    }

    /** Current state and counters; reports Stopped if the native library is not usable. */
    fun stats(): EngineStats = try {
        engineStats()
    } catch (t: Throwable) {
        EngineStats(EngineState.STOPPED, 0uL, 0uL, false, 0u, 0uL, emptyList(), 0u, null, 0uL, false, 0uL, 0uL)
    }

    fun networkChanged(interfaces: List<NetInterface>) = quietly("network change") { engineNetworkChanged(interfaces) }

    fun addCandidates(addrs: List<String>) = quietly("candidates") { engineAddCandidates(addrs) }

    fun screenOn() = quietly("screen on") { engineScreenOn() }

    /**
     * A phone sensor event ([SensorKind], its value, engine time in µs) for the computer. Cheap and
     * non-blocking (queued in the engine); ignored when the engine is not streaming.
     */
    fun sensorEvent(kind: Int, value: Int, timeUs: Long) =
        quietly("sensor event") { engineSensorEvent(kind.toUByte(), value.toShort(), timeUs.toULong()) }

    /** Every engine mute goes through here, so a restart's late unmute cannot undo a newer mute. */
    private val muteGate = MuteGate { on -> quietly("mute") { engineSetMuted(on) } }

    /** Mutes or unmutes the microphone on the phone (a short fade; the computer keeps receiving silence). */
    fun setMuted(on: Boolean) = muteGate.set(on)

    /**
     * Turns the microphone off after a long mute (spec §6.6): the stream stops and the session stays.
     * On the engine thread, in order with start and stop.
     */
    fun captureOff() {
        worker.execute { quietly("capture off") { engineSetCapture(false) } }
    }

    /**
     * Turns the microphone back on and unmutes once its first frame has gone out (so the voice never
     * fades in onto a stream that is not there yet), on the engine thread; then [onDone] there with
     * false if the phone refused to restart it (it stays off and muted). The unmute happens only if
     * [stillUnmute] still says so at that moment: a mute tapped meanwhile wins. [onDone] always runs.
     */
    fun captureOnAndUnmute(stillUnmute: () -> Boolean, onDone: (Boolean) -> Unit) {
        worker.execute {
            var ok = false
            try {
                ok = unmuteAfterRestart(
                    framesSent = { stats().framesSent.toLong() },
                    setCapture = { engineSetCapture(it) },
                    setMuted = { muteGate.unmuteIf(stillUnmute) },
                )
                if (!ok) {
                    Log.w(TAG, "capture restart refused")
                    quietly("capture off") { engineSetCapture(false) }
                }
            } finally {
                onDone(ok)
            }
        }
    }

    /** The voice level since the last call, 0..1; 0 if the native library is not usable. Cheap: poll it at 15 Hz. */
    fun voiceLevel(): Float = try {
        engineVoiceLevel()
    } catch (t: Throwable) {
        0f
    }

    /** A new identity for this phone, or null if the engine cannot make one. */
    fun generateIdentity(): Identity? = try {
        engineGenerateIdentity()
    } catch (t: Throwable) {
        Log.w(TAG, "identity not generated: ${t.javaClass.simpleName}")
        null
    }

    /** Reads a scanned code or opened link; null means "not a PCphonic code". */
    sealed interface Link {
        data class Ok(val link: PairingLink) : Link
        data object NotOurs : Link
        data object UpdatePhone : Link
    }

    fun parseLink(raw: String): Link = try {
        Link.Ok(engineParsePairingLink(raw))
    } catch (e: uniffi.pcphonic_mobile.LinkException.UpdatePhone) {
        Link.UpdatePhone
    } catch (t: Throwable) {
        Link.NotOurs
    }

    /** Pairs with the computer of [link]. Blocking (up to 10 s): call it on `Dispatchers.IO`. */
    fun pairOnce(identity: Identity, link: PairingLink, interfaces: List<NetInterface>): PairResult = try {
        enginePairOnce(identity, link, deviceName, interfaces)
    } catch (t: Throwable) {
        Log.w(TAG, "pairing failed: ${t.javaClass.simpleName}")
        PairResult.Unreachable(null)
    } finally {
        identity.keyPkcs8.fill(0)
    }

    private inline fun quietly(what: String, block: () -> Unit) {
        try {
            block()
        } catch (t: Throwable) {
            Log.w(TAG, "engine $what failed: ${t.javaClass.simpleName}")
        }
    }
}

/** How long an unmute waits for the restarted microphone's first frame, and how often it looks. */
internal const val FIRST_FRAME_WAIT_MS = 1_000L
internal const val FIRST_FRAME_POLL_MS = 5L

/**
 * Restarts the capture, waits until a frame has gone out after it (at most [FIRST_FRAME_WAIT_MS]:
 * with the computer away nothing is sent, and the unmute must not be lost), then lifts the mute.
 * False, and still muted, if the restart was refused or the engine could not be read. Blocking:
 * the engine thread only.
 */
internal fun unmuteAfterRestart(
    framesSent: () -> Long,
    setCapture: (Boolean) -> Unit,
    setMuted: (Boolean) -> Unit,
    sleep: (Long) -> Unit = Thread::sleep,
): Boolean {
    return try {
        val before = framesSent()
        setCapture(true)
        var waited = 0L
        while (framesSent() <= before && waited < FIRST_FRAME_WAIT_MS) {
            sleep(FIRST_FRAME_POLL_MS)
            waited += FIRST_FRAME_POLL_MS
        }
        setMuted(false)
        true
    } catch (e: Throwable) {
        // Logged by the caller (only the kind): this stays free of Android calls.
        false
    }
}

/**
 * The engine mute, applied under one lock: [set] for the user's taps, [unmuteIf] for the unmute
 * that ends a restart, which applies only if the user still wants it when it runs.
 */
internal class MuteGate(private val apply: (Boolean) -> Unit) {
    @Synchronized
    fun set(on: Boolean) = apply(on)

    @Synchronized
    fun unmuteIf(wanted: () -> Boolean) {
        if (wanted()) apply(false)
    }
}

/**
 * What a failed `start` means for the user; null when the engine is in fact running (a second
 * start). A damaged identity is told apart from a damaged computer record: only the latter is the
 * computer's side.
 */
internal fun startErrorFor(t: Throwable): Engine.StartError? = when (t) {
    is EngineException.AlreadyRunning -> null
    is EngineException.IdentityDamaged -> Engine.StartError.IdentityDamaged
    // A damaged computer record.
    is EngineException.InvalidConfig -> Engine.StartError.NeedsScan
    // Engine errors, or the native library itself failing (e.g. it cannot load).
    else -> Engine.StartError.Other
}

/**
 * The listening test's "phone does not clean the voice" source (spec §8 3b.4): `UNPROCESSED` when
 * the phone says it supports it ([unprocessedProperty], `AudioManager.PROPERTY_SUPPORT_AUDIO_SOURCE_UNPROCESSED`
 * is "true"), else `VOICE_RECOGNITION`, the closest the phone offers.
 */
internal fun rawSourceFor(unprocessedProperty: String?): InputPreset =
    if (unprocessedProperty == "true") InputPreset.UNPROCESSED else InputPreset.VOICE_RECOGNITION

/**
 * The source a start uses: the developer menu's choice, else the raw source ([rawSourceFor]), which
 * the listening test of device run 2 ranked first, quiet room and noisy room (spec §8 3b.4).
 */
internal fun presetFor(chosen: InputPreset?, unprocessedProperty: String?): InputPreset =
    chosen ?: rawSourceFor(unprocessedProperty)
