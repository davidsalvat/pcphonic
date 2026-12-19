package app.pcphonic.ui

import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import app.pcphonic.R

/** Onest (OFL), the four static weights bundled in `res/font`. */
val Onest = FontFamily(
    Font(R.font.onest_400, FontWeight.Normal),
    Font(R.font.onest_500, FontWeight.Medium),
    Font(R.font.onest_600, FontWeight.SemiBold),
    Font(R.font.onest_700, FontWeight.Bold),
)

/** The phone type scale (spec §4.3), every size, weight and spacing from [Tokens]. */
object PcType {
    val Title = TextStyle(
        fontFamily = Onest,
        fontSize = Tokens.TitleSize,
        fontWeight = Tokens.TitleWeight,
        letterSpacing = Tokens.TitleLetterSpacing,
    )
    val Line = TextStyle(
        fontFamily = Onest,
        fontSize = Tokens.LineSize,
        fontWeight = Tokens.LineWeight,
        letterSpacing = Tokens.LineLetterSpacing,
    )
    val Heading = TextStyle(
        fontFamily = Onest,
        fontSize = Tokens.HeadingSize,
        fontWeight = Tokens.HeadingWeight,
        letterSpacing = Tokens.HeadingLetterSpacing,
    )
    /** The problem page's sentence (spec §10). */
    val Problem = TextStyle(
        fontFamily = Onest,
        fontSize = Tokens.ProblemSize,
        fontWeight = Tokens.ProblemWeight,
        letterSpacing = Tokens.ProblemLetterSpacing,
    )
    val Body = TextStyle(
        fontFamily = Onest,
        fontSize = Tokens.BodySize,
        fontWeight = Tokens.BodyWeight,
        letterSpacing = Tokens.BodyLetterSpacing,
    )
    val Note = TextStyle(
        fontFamily = Onest,
        fontSize = Tokens.NoteSize,
        fontWeight = Tokens.NoteWeight,
        letterSpacing = Tokens.NoteLetterSpacing,
    )

    /** Section labels are shown in capitals: apply `uppercase()` to the text, not to the style. */
    val Label = TextStyle(
        fontFamily = Onest,
        fontSize = Tokens.LabelSize,
        fontWeight = Tokens.LabelWeight,
        letterSpacing = Tokens.LabelLetterSpacing,
    )
    val Numbers = TextStyle(
        fontFamily = Onest,
        fontSize = Tokens.NumbersSize,
        fontWeight = Tokens.NumbersWeight,
        letterSpacing = Tokens.NumbersLetterSpacing,
        fontFeatureSettings = "tnum",
    )
}

/** Material 3 dark scheme built from the tokens, so the stock widgets that remain are on brand. */
internal fun brandColorScheme(): ColorScheme = darkColorScheme(
    primary = Tokens.Accent,
    onPrimary = Tokens.OnAccent,
    secondary = Tokens.Ok,
    onSecondary = Tokens.OnOk,
    tertiary = Tokens.Warn,
    onTertiary = Tokens.OnAccent,
    background = Tokens.Bg,
    onBackground = Tokens.Text,
    surface = Tokens.Bg,
    onSurface = Tokens.Text,
    surfaceVariant = Tokens.BgRaised,
    onSurfaceVariant = Tokens.Text2,
    surfaceTint = Tokens.Accent,
    surfaceContainerLowest = Tokens.BgSunken,
    surfaceContainerLow = Tokens.BgSunken,
    surfaceContainer = Tokens.BgRaised,
    surfaceContainerHigh = Tokens.BgRaised,
    surfaceContainerHighest = Tokens.BgRaised,
    outline = Tokens.Line,
    outlineVariant = Tokens.Line,
    error = Tokens.Bad,
    onError = Tokens.Bg,
)

private val brandTypography = Typography(
    titleLarge = PcType.Heading,
    titleMedium = PcType.Line,
    titleSmall = PcType.Body,
    bodyLarge = PcType.Body,
    bodyMedium = PcType.Body,
    bodySmall = PcType.Note,
    labelLarge = PcType.Body,
    labelMedium = PcType.Label,
    labelSmall = PcType.Label,
)

/** The PCphonic look: dark only, no dynamic colour, Onest. System bars are set by the activity. */
@Composable
fun PcphonicTheme(content: @Composable () -> Unit) {
    MaterialTheme(colorScheme = brandColorScheme(), typography = brandTypography, content = content)
}
