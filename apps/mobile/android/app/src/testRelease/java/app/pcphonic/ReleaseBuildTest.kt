package app.pcphonic

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

/**
 * Spec §11: the developer page and its strings are not in a release build. Runs only in the
 * release unit tests (`:app:testReleaseUnitTest`), which compile against the release variant's R.
 */
class ReleaseBuildTest {

    @Test
    fun release_has_no_developer_strings() {
        val dev = R.string::class.java.fields.map { it.name }.filter { it.startsWith("dev_") }
        assertEquals(emptyList<String>(), dev)
        assertFalse(DEVELOPER_PAGE)
    }
}
