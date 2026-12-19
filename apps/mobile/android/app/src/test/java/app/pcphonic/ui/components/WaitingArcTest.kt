package app.pcphonic.ui.components

import android.content.Context
import android.provider.Settings
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import app.pcphonic.ui.PcphonicTheme
import app.pcphonic.ui.Tokens
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config

@RunWith(AndroidJUnit4::class)
@Config(sdk = [36])
class WaitingArcTest {

    @get:Rule
    val compose = createComposeRule()

    private fun animatorScale(scale: Float) {
        val resolver = ApplicationProvider.getApplicationContext<Context>().contentResolver
        Settings.Global.putFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, scale)
    }

    private fun angle(): Float =
        compose.onNodeWithTag(ComponentTags.WAITING_ARC, useUnmergedTree = true)
            .fetchSemanticsNode().config[ArcAngle]

    private fun angleNowAndLater(): Pair<Float, Float> {
        compose.mainClock.autoAdvance = false
        compose.setContent { PcphonicTheme { MicButton(look = MicLook.Waiting, level = 0f, onTap = {}) } }
        compose.mainClock.advanceTimeByFrame()
        val first = angle()
        compose.mainClock.advanceTimeBy(Tokens.MotionWait / 4L)
        return first to angle()
    }

    @Test
    fun waiting_arc_is_static_when_animations_off() {
        animatorScale(0f)
        val (first, later) = angleNowAndLater()
        assertEquals(first, later, 0f)
    }

    @Test
    fun waiting_arc_turns_when_animations_on() {
        animatorScale(1f)
        val (first, later) = angleNowAndLater()
        assertNotEquals(first, later, 1f)
    }
}
