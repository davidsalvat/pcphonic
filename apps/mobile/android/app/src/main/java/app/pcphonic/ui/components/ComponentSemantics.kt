package app.pcphonic.ui.components

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.SemanticsPropertyKey

/** Test tags of the parts tests look for. */
object ComponentTags {
    const val MIC_BUTTON = "mic_button"
    const val MIC_SLASH = "mic_slash"
    const val WAITING_ARC = "waiting_arc"
    const val TITLE_MAIN = "title_main"
    const val TITLE_LINK = "title_link"
}

/** The mic button's fill token (before the voice brightens it), exposed for tests. */
internal val MicFill = SemanticsPropertyKey<Color>("MicFill")

/** The mic button's current scale from the voice level (1 = rest), exposed for tests. */
internal val MicScale = SemanticsPropertyKey<Float>("MicScale")

/** The waiting arc's current rotation in degrees, exposed for tests. */
internal val ArcAngle = SemanticsPropertyKey<Float>("ArcAngle")
