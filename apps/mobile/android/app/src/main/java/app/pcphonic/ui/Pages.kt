package app.pcphonic.ui

import androidx.compose.runtime.saveable.Saver

/** What fills the screen: the main screen or one of the plain pages over it. */
sealed interface Page {
    data object Main : Page

    data object Settings : Page

    /** "Ver qué pasa" for a [ProblemIds] value; only made by [problemPageOf]. */
    data class Problem(val id: Int) : Page

    /** Debug builds only. */
    data object Developer : Page
}

/** Where Back goes from [page]. */
fun parentOf(page: Page): Page = when (page) {
    Page.Developer -> Page.Settings
    else -> Page.Main
}

/** Keeps the page across a rotation or process death. */
val PageSaver: Saver<Page, String> = Saver(
    save = { page ->
        when (page) {
            Page.Main -> "main"
            Page.Settings -> "settings"
            Page.Developer -> "developer"
            is Page.Problem -> "problem:${page.id}"
        }
    },
    restore = { saved ->
        when {
            saved == "settings" -> Page.Settings
            saved == "developer" -> Page.Developer
            saved.startsWith("problem:") -> saved.removePrefix("problem:").toIntOrNull()?.let(::problemPageOf) ?: Page.Main
            else -> Page.Main
        }
    },
)
