package app.pcphonic

import android.util.Log
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import uniffi.pcphonic_mobile.EngineConfig
import uniffi.pcphonic_mobile.EngineException
import uniffi.pcphonic_mobile.EngineState
import uniffi.pcphonic_mobile.EngineStats
import uniffi.pcphonic_mobile.InputPreset
import uniffi.pcphonic_mobile.start as engineStart
import uniffi.pcphonic_mobile.stats as engineStats
import uniffi.pcphonic_mobile.stop as engineStop

/**
 * The Kotlin side of the Rust engine (libpcphonic_mobile.so, through UniFFI).
 *
 * Only commands and low-rate state cross the boundary; audio never does. `start` and `stop` can
 * take up to half a second (opening the microphone, one discovery round), so they run on one
 * background thread, in order. `stats` is cheap and non-blocking: the screen polls it directly.
 *
 * Never log IPs, session ids or device names here.
 */
object Engine {
    private const val TAG = "pcphonic"

    /** Phase 1 sends 10 ms frames only (20 ms comes with Opus in phase 3). */
    private const val FRAME_MS: UByte = 10u

    /** What the Kotlin side is doing with the engine, on top of what `stats()` reports. */
    enum class Phase { Idle, Starting, Running, Failed }

    private val worker: ExecutorService =
        Executors.newSingleThreadExecutor { r -> Thread(r, "pcphonic-engine") }

    /** Numbers each start/stop request: only the latest one may set [phase] when it finishes. */
    private val requests = AtomicInteger()

    @Volatile
    var phase: Phase = Phase.Idle
        private set

    /** Microphone processing for the next start (developer menu). */
    @Volatile
    var inputPreset: InputPreset = InputPreset.VOICE_COMMUNICATION

    /**
     * Starts the engine on the background thread and reports success there. A running engine
     * counts as success; a failed one (microphone gone) is replaced by the Rust side.
     * Nothing to clean up after a failure: the Rust side keeps no engine then.
     */
    fun start(deviceName: String, onDone: (Boolean) -> Unit) {
        val request = requests.incrementAndGet()
        phase = Phase.Starting
        val config = EngineConfig(inputPreset, FRAME_MS, deviceName)
        worker.execute {
            val ok = try {
                engineStart(config)
                true
            } catch (e: EngineException.AlreadyRunning) {
                true
            } catch (t: Throwable) {
                // Engine errors, or the native library itself failing (e.g. it cannot load). Only the
                // kind is logged: the message could carry system details we do not log.
                Log.w(TAG, "engine start failed: ${t.javaClass.simpleName}")
                false
            }
            if (requests.get() == request) phase = if (ok) Phase.Running else Phase.Failed
            onDone(ok)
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
        EngineStats(EngineState.STOPPED, 0uL, 0uL, false, 0u, 0uL)
    }
}
