---
name: dev-android
description: Builds and installs the Android app on a connected phone (or emulator) in development mode. Use it when the user wants to try the mobile app.
---

This is for developers only: USB debugging is used here.

1. Check `ANDROID_HOME`, `NDK_HOME` and `JAVA_HOME`. If any is missing, explain which one and where it usually lives (`%LOCALAPPDATA%\Android\Sdk`, Android Studio's JBR).
2. `adb devices`: if there are no devices, explain how to enable USB debugging on Xiaomi/HyperOS
   (Settings → About phone → tap "HyperOS version" 7 times → Additional settings → Developer options → USB debugging and "Install via USB").
3. Launch `cargo tauri android dev` from `apps/mobile` in the background.
4. In parallel, follow the logs with `adb logcat -s RustStdoutStderr:V pcphonic:V` and show the errors.
