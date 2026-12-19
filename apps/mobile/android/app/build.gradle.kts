plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
    // Screenshot tests: Roborazzi (chosen 2026-12-19 after its current docs) records and verifies Compose
    // screenshots on the JVM with Robolectric native graphics, no device or emulator needed.
    // `.\gradlew.bat :app:recordRoborazziDebug` rewrites the reference PNGs in src/test/screenshots;
    // `:app:verifyRoborazziDebug` fails when a component no longer matches them.
    alias(libs.plugins.roborazzi)
}

// Builds the Rust engine (libpcphonic_mobile.so into src/main/jniLibs) and its Kotlin bindings
// (into build/generated/uniffi) with apps/mobile/build-rust.ps1. Windows development box only:
// it needs PowerShell, cargo-ndk and NDK_HOME (see /setup-env). Cargo rebuilds only what changed.
val buildRust by tasks.registering(Exec::class) {
    group = "build"
    description = "Builds the Rust engine for arm64-v8a and generates its Kotlin bindings."
    workingDir = rootProject.projectDir
    commandLine(
        "powershell", "-NoProfile", "-ExecutionPolicy", "Bypass",
        "-File", rootProject.file("../build-rust.ps1").absolutePath,
    )
}

tasks.named("preBuild") { dependsOn(buildRust) }

// The release unit tests run only the release-build check (spec §11: no developer page or strings).
// The Compose and screenshot tests need the debug-only test activity, so they run in debug only.
tasks.withType<Test>().matching { it.name == "testReleaseUnitTest" }.configureEach {
    filter { includeTestsMatching("app.pcphonic.ReleaseBuildTest") }
}

android {
    namespace = "app.pcphonic"
    compileSdk = 37

    defaultConfig {
        applicationId = "app.pcphonic"
        // 29: WifiManager.WIFI_MODE_FULL_LOW_LATENCY (the engine itself needs 28 for AAudio).
        minSdk = 29
        targetSdk = 37
        versionCode = 1
        versionName = "0.1.0"
        ndk {
            // Phase 1 builds the engine for 64-bit ARM phones only.
            abiFilters += "arm64-v8a"
        }
    }

    buildTypes {
        release {
            // Off in phase 1: R8 would strip the JNA classes the UniFFI bindings load by name.
            isMinifyEnabled = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures {
        compose = true
        // BuildConfig.DEBUG gates the listening test's mic-source switch (debug builds only).
        buildConfig = true
    }

    testOptions {
        // Robolectric Compose tests read the real resources (strings, fonts, drawables).
        unitTests.isIncludeAndroidResources = true
    }

    sourceSets.named("main") {
        // Kotlin bindings written by build-rust.ps1 (package uniffi.pcphonic_mobile).
        kotlin.directories += "build/generated/uniffi"
    }
}

dependencies {
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.core.splashscreen)
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.lifecycle.runtime.compose)
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.compose.ui)
    implementation(libs.androidx.compose.material3)
    // The Android flavour of JNA (with its native dispatch library), for the UniFFI bindings.
    implementation(libs.jna) { artifact { type = "aar" } }
    implementation(libs.play.services.code.scanner)
    implementation(libs.play.services.base)
    implementation(libs.androidx.fragment)

    testImplementation(libs.junit)
    testImplementation(libs.org.json)
    testImplementation(platform(libs.androidx.compose.bom))
    testImplementation(libs.androidx.compose.ui.test.junit4)
    testImplementation(libs.robolectric)
    testImplementation(libs.androidx.test.ext.junit)
    testImplementation(libs.roborazzi)
    testImplementation(libs.roborazzi.compose)
    // Registers the empty activity that createComposeRule() hosts the composables in.
    debugImplementation(libs.androidx.compose.ui.test.manifest)
}

roborazzi {
    // Reference screenshots are committed next to the tests that take them.
    outputDir.set(file("src/test/screenshots"))
}
