package app.pcphonic

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import uniffi.pcphonic_mobile.EngineStats

/** Release builds have no developer page (spec §11): the long press on the version does nothing. */
const val DEVELOPER_PAGE: Boolean = false

/** Never reached in a release build; a restored "developer" page goes straight back. */
@Composable
fun DeveloperPage(@Suppress("UNUSED_PARAMETER") stats: EngineStats?, onBack: () -> Unit) {
    LaunchedEffect(Unit) { onBack() }
}
