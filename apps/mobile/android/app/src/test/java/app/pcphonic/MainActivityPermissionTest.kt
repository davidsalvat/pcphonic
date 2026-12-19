package app.pcphonic

import android.Manifest
import android.app.Application
import android.content.Intent
import android.content.pm.PackageManager
import android.provider.Settings
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import app.pcphonic.ui.Notice
import app.pcphonic.ui.components.ComponentTags
import uniffi.pcphonic_mobile.PairResult
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowSystemClock
import java.time.Duration

/**
 * The permission moments of spec §7 on the real activity (rows 1 and 2 of §6.3): nothing asked on
 * open, the one-line reason before every system dialog, a "no" that never blocks more than it must,
 * and a moment that survives the activity being recreated. Robolectric runs SDK 36 at most, so the
 * Android 17 local network moment is checked on its pure decision ([nextPermissionMoment]).
 */
@RunWith(AndroidJUnit4::class)
@Config(sdk = [36], qualifiers = "es-w360dp-h760dp-xhdpi")
class MainActivityPermissionTest {

    @get:Rule
    val compose = createEmptyComposeRule()

    private val app: Application = ApplicationProvider.getApplicationContext()
    private val saved = SavedComputer("ab".repeat(32), "id", "Sobremesa de casa", 1, emptyList(), listOf(1), 1L, false)
    private var scenario: ActivityScenario<MainActivity>? = null

    @Before
    fun reset() {
        PairingFlow.clear()
        MicService.clearProblems()
        hexToBytes(saved.fp)?.let { ComputerStore.remove(app, it) }
    }

    @After
    fun close() {
        scenario?.close()
        hexToBytes(saved.fp)?.let { ComputerStore.remove(app, it) }
    }

    private fun withComputer() = ComputerStore.upsert(app, saved.toTrustedPc())

    private fun launch(): ActivityScenario<MainActivity> =
        ActivityScenario.launch(MainActivity::class.java).also { scenario = it }

    private fun activity(): MainActivity {
        var a: MainActivity? = null
        scenario!!.onActivity { a = it }
        return a!!
    }

    private fun text(id: Int) = app.getString(id)

    private fun waitForText(id: Int) {
        compose.waitUntil(5_000) {
            compose.onAllNodes(androidx.compose.ui.test.hasText(text(id))).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private fun tapMic() {
        compose.waitUntil(5_000) {
            compose.onAllNodes(androidx.compose.ui.test.hasTestTag(ComponentTags.MIC_BUTTON))
                .fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNodeWithTag(ComponentTags.MIC_BUTTON).performClick()
        compose.waitForIdle()
    }

    private fun tapContinue() {
        compose.onNodeWithText(text(R.string.continue_)).performClick()
        compose.waitForIdle()
    }

    private fun lastRequest() = shadowOf(activity()).lastRequestedPermission

    /** Answers the open system dialog the way the system would. */
    private fun answer(permission: String, granted: Boolean, requestCode: Int? = null) {
        val code = requestCode ?: lastRequest().also { assertNotNull("no system dialog is open", it) }!!.requestCode
        if (granted) shadowOf(app).grantPermissions(permission) else shadowOf(app).denyPermissions(permission)
        val result = if (granted) PackageManager.PERMISSION_GRANTED else PackageManager.PERMISSION_DENIED
        @Suppress("DEPRECATION")
        activity().onRequestPermissionsResult(code, arrayOf(permission), intArrayOf(result))
        compose.waitForIdle()
    }

    private fun startedService(): Intent? = shadowOf(app).nextStartedService

    @Test
    fun no_permission_requested_on_open() {
        withComputer()
        launch()
        compose.waitForIdle()
        // The idle screen (row 8): a mic to tap, no reason line, no system dialog, no service.
        tapMicIsAvailable()
        assertNull(lastRequest())
        assertEquals(0, compose.onAllNodes(androidx.compose.ui.test.hasText(text(R.string.permissions_microphone_reason))).fetchSemanticsNodes().size)
        assertNull(startedService())
    }

    private fun tapMicIsAvailable() {
        compose.waitUntil(5_000) {
            compose.onAllNodes(androidx.compose.ui.test.hasTestTag(ComponentTags.MIC_BUTTON))
                .fetchSemanticsNodes().isNotEmpty()
        }
    }

    @Test
    fun mic_reason_before_dialog() {
        withComputer()
        launch()
        tapMic()
        // First the one-line reason with "Seguir", and no system dialog yet.
        waitForText(R.string.permissions_microphone_reason)
        assertNull(lastRequest())
        // On "Seguir": the system dialog, for the microphone only.
        tapContinue()
        assertEquals(listOf(Manifest.permission.RECORD_AUDIO), lastRequest()!!.requestedPermissions.toList())
    }

    @Test
    fun notifications_denied_still_starts() {
        withComputer()
        shadowOf(app).grantPermissions(Manifest.permission.RECORD_AUDIO)
        launch()
        tapMic()
        // Android 13+, first session: the notifications reason, then its dialog.
        waitForText(R.string.permissions_notifications_reason)
        assertNull(startedService())
        tapContinue()
        assertEquals(listOf(Manifest.permission.POST_NOTIFICATIONS), lastRequest()!!.requestedPermissions.toList())
        // "No": the session starts anyway, and nothing is said about it.
        answer(Manifest.permission.POST_NOTIFICATIONS, granted = false)
        assertEquals(MicService::class.java.name, startedService()?.component?.className)
        assertEquals(0, compose.onAllNodes(androidx.compose.ui.test.hasText(text(R.string.permissions_notifications_reason))).fetchSemanticsNodes().size)
    }

    @Test
    fun blocked_mic_offers_open_settings() {
        withComputer()
        launch()
        tapMic()
        waitForText(R.string.permissions_microphone_reason)
        // The dialog was shown with the rationale on; "Don't ask again" turns it off.
        shadowOf(app.packageManager).setShouldShowRequestPermissionRationale(Manifest.permission.RECORD_AUDIO, true)
        tapContinue()
        ShadowSystemClock.advanceBy(Duration.ofSeconds(2))
        shadowOf(app.packageManager).setShouldShowRequestPermissionRationale(Manifest.permission.RECORD_AUDIO, false)
        answer(Manifest.permission.RECORD_AUDIO, granted = false)
        // Row 2: what is lost, and "Abrir ajustes", which opens this app's page in the settings.
        waitForText(R.string.permissions_microphone_denied)
        compose.onNodeWithText(text(R.string.open_settings)).performClick()
        compose.waitForIdle()
        val opened = shadowOf(app).nextStartedActivity
        assertEquals(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, opened?.action)
        assertEquals(app.packageName, opened?.data?.schemeSpecificPart)
        assertNull(startedService())
    }

    @Test
    fun permission_moment_survives_recreation() {
        withComputer()
        launch()
        tapMic()
        waitForText(R.string.permissions_microphone_reason)
        // Rotation (or the system rebuilding the screen after process death) while the reason shows.
        scenario!!.recreate()
        waitForText(R.string.permissions_microphone_reason)
        tapContinue()
        assertEquals(listOf(Manifest.permission.RECORD_AUDIO), lastRequest()!!.requestedPermissions.toList())
    }

    @Test
    fun local_network_before_pairing_on_api37() {
        // Robolectric 4.18 runs SDK 36 at most: the decision the activity takes is checked directly.
        val none = { _: String -> false }
        val all = { _: String -> true }
        val onlyMic = { p: String -> p == Manifest.permission.RECORD_AUDIO }
        // A code to connect with, on Android 17: the local network reason comes first, and only it.
        assertEquals(Notice.LocalNetworkReason, nextPermissionMoment(PermissionWalk.Pair, 37, false, none))
        assertNull(nextPermissionMoment(PermissionWalk.Pair, 37, false, all))
        // Before Android 17 there is no such permission: pair at once.
        assertNull(nextPermissionMoment(PermissionWalk.Pair, 36, false, none))
        // A tap on the mic walks microphone → notifications (13+, once) → local network (17+).
        assertEquals(Notice.MicReason, nextPermissionMoment(PermissionWalk.Start, 37, false, none))
        assertEquals(Notice.NotifReason, nextPermissionMoment(PermissionWalk.Start, 37, false, onlyMic))
        assertEquals(Notice.LocalNetworkReason, nextPermissionMoment(PermissionWalk.Start, 37, true, onlyMic))
        assertNull(nextPermissionMoment(PermissionWalk.Start, 36, true, onlyMic))
        assertNull(nextPermissionMoment(PermissionWalk.Start, 32, false, onlyMic))
    }

    @Test
    fun pairing_ends_idle_not_streaming() {
        // The pairing's end state is no state: the screen falls to row 8.
        assertNull(pairEndState(PairResult.Paired(saved.toTrustedPc())))
        withComputer()
        PairingFlow.state = PairState.Connecting
        launch()
        compose.waitForIdle()
        PairingFlow.state = pairEndState(PairResult.Paired(saved.toTrustedPc()))
        // The idle mic and "tap the microphone" (first time): nothing started, nothing asked.
        waitForText(R.string.tap_to_talk)
        tapMicIsAvailable()
        assertNull(startedService())
        assertNull(lastRequest())
    }

    @Test
    fun answer_after_recreation_takes_the_next_step() {
        withComputer()
        launch()
        tapMic()
        waitForText(R.string.permissions_microphone_reason)
        tapContinue()
        val code = lastRequest()!!.requestCode
        // The screen is rebuilt while the system dialog is open; the answer still goes on.
        scenario!!.recreate()
        answer(Manifest.permission.RECORD_AUDIO, granted = true, requestCode = code)
        waitForText(R.string.permissions_notifications_reason)
    }
}
