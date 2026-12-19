package app.pcphonic.ui

import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Test

class ThemeTest {

    @Test
    fun scheme_uses_brand_colours() {
        val scheme = brandColorScheme()
        assertEquals(Tokens.Accent, scheme.primary)
        assertEquals(Tokens.OnAccent, scheme.onPrimary)
        assertEquals(Tokens.Bg, scheme.background)
        assertEquals(Tokens.Bg, scheme.surface)
        assertEquals(Tokens.BgRaised, scheme.surfaceContainer)
        assertEquals(Tokens.Text, scheme.onBackground)
        assertEquals(Tokens.Line, scheme.outline)
        assertEquals(Tokens.Bad, scheme.error)
    }

    @Test
    fun type_scale_matches_tokens() {
        assertEquals(44.sp, PcType.Title.fontSize)
        assertEquals(FontWeight(600), PcType.Title.fontWeight)
        assertEquals((-1.1).sp, PcType.Title.letterSpacing)
        assertEquals(19.sp, PcType.Line.fontSize)
        assertEquals(30.sp, PcType.Heading.fontSize)
        assertEquals(16.sp, PcType.Body.fontSize)
        assertEquals(13.5.sp, PcType.Note.fontSize)
        assertEquals(12.sp, PcType.Label.fontSize)
        assertEquals(13.sp, PcType.Numbers.fontSize)
    }

    @Test
    fun every_style_is_set_in_onest() {
        for (style in listOf(
            PcType.Title, PcType.Line, PcType.Heading, PcType.Body, PcType.Note, PcType.Label, PcType.Numbers,
        )) {
            assertSame(Onest, style.fontFamily)
        }
    }
}
