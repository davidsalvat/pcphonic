---
name: dev-android
description: Builds and installs the Android app on a connected phone (or emulator) in development mode. Use it when the user wants to try the mobile app.
---

This is for developers only: USB debugging is used here (never on a user's phone).

The app is the Gradle project in `apps/mobile/android` (Kotlin + Compose shell). Its `buildRust` task runs
`apps/mobile/build-rust.ps1` before every build (PowerShell, Windows dev box): cargo-ndk builds the Rust engine
into `app/src/main/jniLibs/arm64-v8a/` and UniFFI writes the Kotlin bindings to `app/build/generated/uniffi/`.

1. Check `ANDROID_HOME`, `NDK_HOME` and `JAVA_HOME`. A shell opened before they were set lacks them: read them from
   the user's environment (`[Environment]::GetEnvironmentVariable('ANDROID_HOME', 'User')`). If any is missing,
   explain which one and where it usually lives (`%LOCALAPPDATA%\Android\Sdk`, `...\Sdk\ndk\<version>`,
   Android Studio's JBR at `C:\Program Files\Android\Android Studio\jbr`). Also needs the `aarch64-linux-android`
   Rust target and `cargo-ndk` (see `/setup-env`).
2. `adb devices`: if there are no devices, explain how to enable USB debugging on Xiaomi/HyperOS
   (Settings → About phone → tap "HyperOS version" 7 times → Additional settings → Developer options → USB debugging and "Install via USB").
3. From `apps/mobile/android`: `./gradlew installDebug` (only building: `./gradlew assembleDebug`, APK in
   `app/build/outputs/apk/debug/`). Then open it: `adb shell am start -n app.pcphonic/.MainActivity`.
4. In parallel, follow the logs with `adb logcat -s pcphonic:V` (Rust engine and Kotlin both log with the tag
   `pcphonic`) and show the errors. On the phone, a long press on the status line opens the developer menu (step 6).
5. Pairing: the in-app scanner ("Conectar con tu ordenador") is the main path and needs nothing extra. To test the
   App Link path (the computer's QR code opened by the system camera) on the dev phone, the unverified domain must
   be selected by hand first (verification with `assetlinks.json` is a phase-5 task; until then Android 12+ opens
   the browser):
   `adb shell pm set-app-links-user-selection --user cur --package app.pcphonic true pcphonic.app`
   (or Settings → Apps → PCphonic → Open by default → add link), then open the link the computer shows:
   `adb shell am start -a android.intent.action.VIEW -d "<url>"`. The link carries a single-use code: do not paste
   it into logs, issues or chats.
6. Developer menu (long press on the status line): input preset, transport (`QUIC` / phase-1 `UDP`, A/B only),
   Mic congestion controller (`Floor` / `Default`), counters, and "Olvidar este ordenador" (forget the saved
   computer, so the next open asks to scan again).
