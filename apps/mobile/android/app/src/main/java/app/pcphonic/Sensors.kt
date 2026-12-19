package app.pcphonic

import android.content.Context
import android.hardware.Sensor
import android.hardware.SensorEvent as AndroidSensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import kotlin.math.max
import kotlin.math.min
import kotlin.math.sqrt

/**
 * Phone sensors for the computer's automatic voice profile (spec §8 3b.2): proximity, how the
 * phone is held, and handling. Only small events cross to the engine (on change, a few per
 * minute); the engine sends them to the computer with the voice. No runtime permission is needed
 * and `HIGH_SAMPLING_RATE_SENSORS` is not requested: the accelerometer runs at 50 Hz, batched.
 *
 * Values follow `pcphonic_proto::datagram` (they go on the wire and are never reused): 1 = near
 * or start, 0 = far or end.
 */

/** MicEvent kinds (`event_kind`). */
object SensorKind {
    const val PROXIMITY = 0
    const val POSTURE = 1
    const val HANDLING = 2
    /** The app's own vibration. The app does not vibrate yet, so nothing sends it. */
    const val OWN_VIBRATION = 3
}

/** Values of a [SensorKind.POSTURE] event (`posture`). */
object PostureValue {
    const val HANDHELD = 0
    const val LYING_STILL = 1
    const val MOVING = 2
}

/** One event for the engine; [tNs] on the clock of the samples that caused it. */
data class SensorEvent(val kind: Int, val value: Int, val tNs: Long)

/**
 * Reduces accelerometer samples (m/s², with gravity) to posture and handling events. Pure (no
 * Android), so it is tested on the JVM. Not thread-safe: one caller at a time.
 *
 * Posture: each [WINDOW_NS] the spread of the samples (the root of the summed per-axis
 * variances) and the direction of gravity give a class; a class is reported once it holds for
 * [POSTURE_WINDOWS] windows in a row. Flat within [TABLE_COS] and not lifted ([LIFT_SPREAD]) is lying
 * still even while it slides or turns on the table. A phone as still as a resting one ([RESTING_SPREAD])
 * for [RESTING_HOLD_NS] is lying still whatever its orientation (pocket, bag, stand). Handling: a jolt
 * between two samples starts a span, which ends once the phone has been calm for [HANDLING_QUIET_NS].
 */
class PostureReducer {
    // Current window.
    private var windowStart = -1L
    private var n = 0
    private var sx = 0.0
    private var sy = 0.0
    private var sz = 0.0
    private var sxx = 0.0
    private var syy = 0.0
    private var szz = 0.0
    private var sxy = 0.0
    private var sxz = 0.0
    private var syz = 0.0

    // Posture debounce, and windows in a row as still as a resting phone.
    private var restingWindows = 0
    private var candidate = -1
    private var candidateWindows = 0
    private var reported = -1

    // Handling.
    private var prevT = -1L
    private var px = 0f
    private var py = 0f
    private var pz = 0f
    private var handling = false
    private var lastJoltNs = 0L

    /** One accelerometer sample at [tNs]; returns the events it completes (usually none). */
    fun onAccel(x: Float, y: Float, z: Float, tNs: Long): List<SensorEvent> {
        // Allocated only when there is an event (a plain local, no closure: nothing boxed per sample).
        var out: MutableList<SensorEvent>? = null

        // Handling: the change between consecutive samples. After a gap (sensor off, a lost
        // batch) there is no "previous" sample to compare with.
        if (prevT >= 0 && tNs - prevT in 1..MAX_GAP_NS) {
            val dx = x - px
            val dy = y - py
            val dz = z - pz
            val jolt = sqrt(dx * dx + dy * dy + dz * dz)
            if (jolt >= HANDLING_END_JOLT) lastJoltNs = tNs
            if (!handling && jolt >= HANDLING_START_JOLT) {
                handling = true
                lastJoltNs = tNs
                out = append(out, SensorEvent(SensorKind.HANDLING, 1, tNs))
            }
        }
        if (handling && tNs - lastJoltNs >= HANDLING_QUIET_NS) {
            handling = false
            out = append(out, SensorEvent(SensorKind.HANDLING, 0, tNs))
        }
        prevT = tNs
        px = x
        py = y
        pz = z

        // Posture: close the window this sample does not belong to, then add the sample.
        if (windowStart < 0) windowStart = tNs
        if (tNs - windowStart >= WINDOW_NS) {
            closeWindow(tNs)?.let { out = append(out, it) }
            windowStart = tNs
        }
        n++
        sx += x; sy += y; sz += z
        sxx += x.toDouble() * x; syy += y.toDouble() * y; szz += z.toDouble() * z
        sxy += x.toDouble() * y; sxz += x.toDouble() * z; syz += y.toDouble() * z
        return out ?: emptyList()
    }

    private fun append(list: MutableList<SensorEvent>?, e: SensorEvent): MutableList<SensorEvent> =
        (list ?: ArrayList(2)).also { it.add(e) }

    /** Ends an open handling span (sensors going off): the "end" event, or nothing. */
    fun finish(tNs: Long): List<SensorEvent> {
        if (!handling) return emptyList()
        handling = false
        return listOf(SensorEvent(SensorKind.HANDLING, 0, tNs))
    }

    /** Forgets everything (the sensors start again). */
    fun reset() {
        windowStart = -1L
        clearWindow()
        candidate = -1
        candidateWindows = 0
        restingWindows = 0
        reported = -1
        prevT = -1L
        handling = false
    }

    private fun clearWindow() {
        n = 0
        sx = 0.0; sy = 0.0; sz = 0.0
        sxx = 0.0; syy = 0.0; szz = 0.0
        sxy = 0.0; sxz = 0.0; syz = 0.0
    }

    private fun closeWindow(tNs: Long): SensorEvent? {
        if (n < MIN_WINDOW_SAMPLES) {
            clearWindow()
            return null
        }
        val mx = sx / n
        val my = sy / n
        val mz = sz / n
        val vxx = sxx / n - mx * mx
        val vyy = syy / n - my * my
        val vzz = szz / n - mz * mz
        val variance = max(0.0, vxx) + max(0.0, vyy) + max(0.0, vzz)
        val spread = sqrt(variance)
        val g = sqrt(mx * mx + my * my + mz * mz)
        val flat = g > 0 && kotlin.math.abs(mz) / g >= FLAT_COS
        val onTable = g > 0 && kotlin.math.abs(mz) / g >= TABLE_COS
        // Spread along gravity: a lift moves the phone up and down, a slide or a turn on the
        // table moves it across.
        val vertical = if (g > 0) {
            val ux = mx / g
            val uy = my / g
            val uz = mz / g
            val vxy = sxy / n - mx * my
            val vxz = sxz / n - mx * mz
            val vyz = syz / n - my * mz
            sqrt(max(0.0, ux * ux * vxx + uy * uy * vyy + uz * uz * vzz + 2 * (ux * uy * vxy + ux * uz * vxz + uy * uz * vyz)))
        } else {
            0.0
        }
        clearWindow()
        restingWindows = if (spread <= RESTING_SPREAD) restingWindows + 1 else 0
        val cls = when {
            // Slid or turned on the table (Task 14 device run, D2): still flat, not lifted.
            onTable && vertical < LIFT_SPREAD -> PostureValue.LYING_STILL
            spread >= MOVING_SPREAD -> PostureValue.MOVING
            flat && spread <= STILL_SPREAD -> PostureValue.LYING_STILL
            // Upright but resting (a pocket, a bag, a stand): no hand is that still for that long.
            restingWindows >= RESTING_WINDOWS -> PostureValue.LYING_STILL
            // Resting upright, not for long enough yet: no change (no Hand blip on the way).
            restingWindows > 0 -> return null
            else -> PostureValue.HANDHELD
        }
        if (cls == candidate) candidateWindows++ else {
            candidate = cls
            candidateWindows = 1
        }
        // The resting hold is already longer than the debounce.
        val held = candidateWindows >= POSTURE_WINDOWS || restingWindows >= RESTING_WINDOWS
        if (held && cls != reported) {
            reported = cls
            return SensorEvent(SensorKind.POSTURE, cls, tNs)
        }
        return null
    }

    companion object {
        /** Half a second: long enough to average out a hand's tremor, short enough to follow a pick-up. */
        const val WINDOW_NS = 500_000_000L

        /** A posture must hold one second (two windows) before it is reported: no flapping. */
        const val POSTURE_WINDOWS = 2

        /** Fewer samples than this in a window (sensor just started, batch lost) decide nothing. */
        const val MIN_WINDOW_SAMPLES = 5

        /** Spread (m/s²) of a phone lying on a surface: only the sensor's own noise (~0.02) and small knocks. */
        const val STILL_SPREAD = 0.05

        /**
         * Spread (m/s²) of a phone resting in any orientation: sensor noise (~0.02) only. A hand held
         * very still at the ear still moves it by ~0.05 or more (tremor, breathing, pulse).
         */
        const val RESTING_SPREAD = 0.03

        /**
         * That still for 8 s (16 windows) is resting, not held: a hand never stays that still that long.
         * 3 s was too short: a very steady hand while reclined held it for longer (Task 14 device run, D3).
         * The flat rule keeps its 1 s ([POSTURE_WINDOWS]).
         */
        const val RESTING_WINDOWS = 16

        /** [RESTING_WINDOWS] in time. */
        const val RESTING_HOLD_NS = RESTING_WINDOWS * WINDOW_NS

        /** Spread (m/s²) of walking or carrying the phone; a hand holding it stays well below (~0.1–0.3). */
        const val MOVING_SPREAD = 1.0

        /** Gravity within 15° of the screen's axis (cos 15°): flat, face up or face down. */
        const val FLAT_COS = 0.966

        /**
         * Gravity within 10° of the screen's axis (cos 10°): on the table whatever moves it across, until
         * it is tilted further or lifted (Task 14 device run, D2). A hand holding the phone to look at it
         * tilts it more than that.
         */
        const val TABLE_COS = 0.985

        /**
         * Spread (m/s²) along gravity of a lift: the hand moves the phone up and down. A slide or a turn on
         * the table moves it across and leaves only rattle (well under this) along gravity.
         */
        const val LIFT_SPREAD = 0.3

        /** A sample-to-sample jump (m/s²) of a tap, rub or grip change; a hand's tremor stays under 0.5. */
        const val HANDLING_START_JOLT = 1.5f

        /** Jumps above this (m/s²) keep a span going: the hand is still moving the phone. */
        const val HANDLING_END_JOLT = 0.5f

        /** Calm this long ends a span: handling noise stops with the movement, plus the PC's 100 ms tail. */
        const val HANDLING_QUIET_NS = 300_000_000L

        /** Samples further apart than this are not compared (50 Hz is 20 ms; batches keep their times). */
        const val MAX_GAP_NS = 100_000_000L
    }
}

/** Proximity: near when the distance (cm) is under the maximum range (binary sensors) and 5 cm. */
fun isNear(distanceCm: Float, maxRangeCm: Float): Boolean = distanceCm < min(maxRangeCm, NEAR_CM)

/** Ranged proximity sensors count as near within this many centimetres. */
private const val NEAR_CM = 5f

/**
 * A sensor time ([eventNs], on the boot clock, `elapsedRealtimeNanos`) on the engine's clock
 * (`CLOCK_MONOTONIC`, which `System.nanoTime` reads), in microseconds. The two clocks differ by the
 * time the phone spent in deep sleep, read now as [bootNowNs] - [monoNowNs].
 */
fun engineTimeUs(eventNs: Long, bootNowNs: Long, monoNowNs: Long): Long =
    max(0L, eventNs - (bootNowNs - monoNowNs)) / 1_000

/**
 * The Android side: registers the proximity sensor (on change) and the accelerometer (50 Hz,
 * batched) while the voice is streaming, on a background thread, and hands the reduced events to
 * [sink] as (kind, value, engine time µs). [start] and [stop] can be called from any thread, any
 * number of times. [stop] first sends the "end" of an open handling span, so the computer never
 * keeps it on (review M3).
 */
class PhoneSensors(context: Context, private val sink: (kind: Int, value: Int, timeUs: Long) -> Unit) {
    private val manager = context.getSystemService(SensorManager::class.java)
    private val lock = Any()
    private val reducer = PostureReducer()
    private var thread: HandlerThread? = null
    private var active = false
    private var closed = false
    private var lastNear: Boolean? = null

    private val listener = object : SensorEventListener {
        override fun onSensorChanged(event: AndroidSensorEvent) {
            synchronized(lock) {
                if (!active) return
                when (event.sensor.type) {
                    Sensor.TYPE_PROXIMITY -> {
                        val near = isNear(event.values[0], event.sensor.maximumRange)
                        if (near != lastNear) {
                            lastNear = near
                            send(SensorEvent(SensorKind.PROXIMITY, if (near) 1 else 0, event.timestamp))
                        }
                    }
                    Sensor.TYPE_ACCELEROMETER ->
                        reducer.onAccel(event.values[0], event.values[1], event.values[2], event.timestamp).forEach(::send)
                }
            }
        }

        override fun onAccuracyChanged(sensor: Sensor, accuracy: Int) = Unit
    }

    /** Registers the sensors (nothing if already on, or if the phone has none). */
    fun start() {
        synchronized(lock) {
            if (active || closed || manager == null) return
            val t = HandlerThread("pcphonic-sensors").also { it.start() }
            val handler = Handler(t.looper)
            thread = t
            active = true
            lastNear = null
            reducer.reset()
            manager.getDefaultSensor(Sensor.TYPE_PROXIMITY)?.let {
                // An on-change sensor: the rate only bounds how fast changes are delivered.
                manager.registerListener(listener, it, SensorManager.SENSOR_DELAY_NORMAL, handler)
            }
            manager.getDefaultSensor(Sensor.TYPE_ACCELEROMETER)?.let {
                manager.registerListener(listener, it, SensorManager.SENSOR_DELAY_GAME, MAX_REPORT_LATENCY_US, handler)
            }
        }
    }

    /** Sends the end of an open span, then unregisters the sensors (nothing if already off). */
    fun stop() {
        synchronized(lock) {
            if (!active) return
            active = false
            reducer.finish(SystemClock.elapsedRealtimeNanos()).forEach(::send)
            manager?.unregisterListener(listener)
            thread?.quitSafely()
            thread = null
        }
    }

    /**
     * [stop], for good: a later [start] does nothing. For the service's end, so a watcher tick still in
     * flight cannot register the sensors again (review M2).
     */
    fun close() {
        synchronized(lock) {
            closed = true
            stop()
        }
    }

    private fun send(e: SensorEvent) {
        sink(e.kind, e.value, engineTimeUs(e.tNs, SystemClock.elapsedRealtimeNanos(), System.nanoTime()))
    }

    private companion object {
        /**
         * Batching: the sensor hub may hold samples this long before waking the app (their times are
         * kept). A handling span then reaches the computer at most ~0.1 s late.
         */
        const val MAX_REPORT_LATENCY_US = 100_000
    }
}
