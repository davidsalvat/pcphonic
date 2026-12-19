package app.pcphonic

import app.pcphonic.ui.Notice
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.pcphonic_mobile.PairingLink

class PairingFlowTest {

    private val ok = Engine.Link.Ok(PairingLink("pcid", "https://pcphonic.app/p#x"))

    @Test
    fun link_from_outside_needs_a_tap() {
        assertEquals(CodeStep.Confirm, codeStep(CodeSource.Link, ok))
    }

    @Test
    fun scanner_code_connects_at_once() {
        assertEquals(CodeStep.Connect, codeStep(CodeSource.Scanner, ok))
    }

    @Test
    fun unusable_codes_say_why_from_any_source() {
        for (source in CodeSource.entries) {
            assertEquals(CodeStep.Show(R.string.code_not_ours), codeStep(source, Engine.Link.NotOurs))
            assertEquals(CodeStep.Show(R.string.update_phone), codeStep(source, Engine.Link.UpdatePhone))
        }
    }

    @Test
    fun only_https_pcphonic_links_are_pairing_links() {
        val view = "android.intent.action.VIEW"
        assertTrue(isPairingLink(view, "https", "pcphonic.app", "/p"))
        assertTrue(isPairingLink(view, "https", "pcphonic.app", "/p/abc"))
        assertFalse(isPairingLink(view, "http", "pcphonic.app", "/p"))
        assertFalse(isPairingLink(view, "https", "evil.example", "/p"))
        assertFalse(isPairingLink(view, "https", "pcphonic.app", "/other"))
        assertFalse(isPairingLink("android.intent.action.MAIN", "https", "pcphonic.app", "/p"))
        assertFalse(isPairingLink(view, "https", "pcphonic.app", null))
    }

    @Test
    fun granted_in_settings_resumes_the_pending_pairing() {
        assertEquals(DeniedResume.ResumePairing, afterLocalNetworkDenied(granted = true, linkPending = true))
    }

    @Test
    fun granted_without_a_code_just_clears_the_notice() {
        assertEquals(DeniedResume.ClearNotice, afterLocalNetworkDenied(granted = true, linkPending = false))
    }

    @Test
    fun restore_drops_a_pair_walk_local_network_notice_without_its_code() {
        for (notice in listOf(Notice.LocalNetworkReason, Notice.LocalNetworkDenied)) {
            assertEquals(null, restoredNotice(notice, PermissionWalk.Pair, linkPending = false))
        }
    }

    @Test
    fun restore_keeps_every_other_notice() {
        assertEquals(
            Notice.LocalNetworkReason,
            restoredNotice(Notice.LocalNetworkReason, PermissionWalk.Pair, linkPending = true),
        )
        assertEquals(
            Notice.LocalNetworkReason,
            restoredNotice(Notice.LocalNetworkReason, PermissionWalk.Start, linkPending = false),
        )
        assertEquals(Notice.MicDenied, restoredNotice(Notice.MicDenied, PermissionWalk.Pair, linkPending = false))
        assertEquals(null, restoredNotice(null, PermissionWalk.Pair, linkPending = false))
    }

    @Test
    fun still_denied_keeps_the_retry() {
        for (pending in listOf(true, false)) {
            assertEquals(DeniedResume.KeepNotice, afterLocalNetworkDenied(granted = false, linkPending = pending))
        }
    }
}
