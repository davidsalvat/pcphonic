package app.pcphonic

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * The phone-side mute, one for the whole process: the mic button and the notification's
 * "Silenciar" / "Volver a hablar" read and write this same value, and [MicService] applies it to
 * the engine. Replaced by the PC-owned mute wish when the sync lands (spec §13).
 *
 * After a long mute the microphone can be off (owned by [MicService]'s [MuteReminder], spec §6.6);
 * unmuting then restarts it, and [restarting] is true until its first frame has gone out (the
 * button shows the waiting arc).
 */
object MuteState {
    private val state = MutableStateFlow(false)
    private val restart = MutableStateFlow(false)

    val muted: StateFlow<Boolean> = state.asStateFlow()
    val restarting: StateFlow<Boolean> = restart.asStateFlow()

    fun set(on: Boolean) {
        state.value = on
    }

    /** Set by [MicService] only. */
    internal fun setRestarting(on: Boolean) {
        restart.value = on
    }

    /**
     * A session started by a tap on the mic: the user tapped to talk, so it starts unmuted with the
     * microphone on (the engine starts that way too). An automatic reconnection inside a session
     * does not call this.
     */
    fun sessionStarted() {
        state.value = false
        restart.value = false
    }
}
