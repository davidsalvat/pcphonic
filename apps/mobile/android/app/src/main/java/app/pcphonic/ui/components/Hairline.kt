package app.pcphonic.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.Dp
import app.pcphonic.ui.Tokens

/** A 1 dp `line` rule across the width: the only separator in the product (no cards, no boxes). */
@Composable
fun Hairline(modifier: Modifier = Modifier) {
    Box(modifier.fillMaxWidth().height(Tokens.Hairline).background(Tokens.Line))
}

/** A 1 dp `line` rule of [height], standing between two controls of a row. */
@Composable
fun VerticalHairline(height: Dp, modifier: Modifier = Modifier) {
    Box(modifier.width(Tokens.Hairline).height(height).background(Tokens.Line))
}
