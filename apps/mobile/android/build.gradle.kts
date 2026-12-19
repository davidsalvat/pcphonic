// Top-level build file. Versions live in gradle/libs.versions.toml.
plugins {
    alias(libs.plugins.android.application) apply false
    // Also aligns the Kotlin Gradle plugin that AGP's built-in Kotlin uses to this version.
    alias(libs.plugins.kotlin.compose) apply false
    alias(libs.plugins.roborazzi) apply false
}
