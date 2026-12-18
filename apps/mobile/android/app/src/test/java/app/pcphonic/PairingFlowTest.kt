package app.pcphonic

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
}
