package app.pcphonic.ui.components

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** Lint: colours come from the generated `Tokens.kt` only, never written in a component. */
class NoLiteralColoursTest {

    @Test
    fun no_literal_colours_outside_tokens() {
        // Unit tests run with the module directory (app/) as the working directory.
        val ui = File("src/main/java/app/pcphonic/ui")
        assertTrue("ui sources not found from ${File(".").absolutePath}", ui.isDirectory)
        val offenders = ui.walkTopDown()
            .filter { it.isFile && it.extension == "kt" && it.name != "Tokens.kt" }
            .flatMap { file ->
                file.readLines().mapIndexedNotNull { i, line ->
                    if (line.contains("Color(0x")) "${file.path}:${i + 1}: ${line.trim()}" else null
                }
            }
            .toList()
        assertEquals("literal colours found:\n" + offenders.joinToString("\n"), emptyList<String>(), offenders)
    }
}
