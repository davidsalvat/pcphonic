---
name: setup-env
description: Prepares a Windows PC for developing PCphonic (Rust, Build Tools, Bun, Node, Android SDK/NDK, cargo tools, environment variables) and checks what is missing. Use it on a new computer or when a build fails because of missing tools.
---

**Check** first, then install only what is missing (with `winget`, accepting agreements only for those packages). Refresh `PATH` from the registry in every command: new installs do not show up in the already-open session.

| Component | Check | Install |
|---|---|---|
| Git, GitHub CLI | `git --version`, `gh --version` | `winget install Git.Git GitHub.cli` |
| Stable Rust | `rustup show` | `winget install Rustlang.Rustup` |
| MSVC Build Tools | `vswhere -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64` | `winget install Microsoft.VisualStudio.BuildTools` with `--override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"` |
| WebView2 | EdgeUpdate registry | Ships with Windows 11 |
| Bun (package manager, scripts, type check) | `bun --version` | `winget install Oven-sh.Bun` |
| Node LTS (Vite and Vitest still run on it) | `node --version` | `winget install OpenJS.NodeJS.LTS` |
| Cargo tools | `cargo nextest --version`, `cargo deny --version`, `cargo tauri --version`, `cargo ndk --version` | `cargo install cargo-nextest cargo-deny tauri-cli cargo-ndk --locked` |
| Android Studio | `C:\Program Files\Android\Android Studio\bin\studio64.exe` | `winget install Google.AndroidStudio` |
| Android SDK | `%LOCALAPPDATA%\Android\Sdk\platform-tools\adb.exe` | The user opens Android Studio once and accepts the setup wizard |
| NDK, platform, build tools | folders `Sdk\ndk\30.0.16248370` (the tested version), `Sdk\platforms\android-37.0`, `Sdk\build-tools\37.0.0` | `%ANDROID_HOME%\cmdline-tools\latest\bin\android.exe --sdk=%ANDROID_HOME% sdk install platform-tools platforms/android-37.0 build-tools/37.0.0 ndk/30.0.16248370` (the new `android` CLI; `sdkmanager` is deprecated; accepting licenses: ask the user) |
| Rust Android targets | `rustup target list --installed` | `rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android i686-linux-android` |
| Variables | `ANDROID_HOME`, `NDK_HOME`, `JAVA_HOME` | `ANDROID_HOME=%LOCALAPPDATA%\Android\Sdk`, `NDK_HOME=%ANDROID_HOME%\ndk\30.0.16248370`, `JAVA_HOME=C:\Program Files\Android\Android Studio\jbr` (user variables) |

Notes:
- WSL2 and Docker are not needed. Only for `cargo-fuzz` (requires Linux): `wsl --install` needs a reboot, ask first.
- `cargo ndk` needs `-P 28` (as in `apps/mobile/build-rust.ps1`): AAudio needs API 26 and its input preset (VoiceCommunication / Unprocessed) needs API 28, so 28 is the engine's floor and the app's minSdk (29) must be at least that.
- On this machine the global `.gitconfig` cannot be written from the Claude app: git configuration goes in the repo's `.git/config`.

Finish with a table: component, status (ok / installed now / missing and why).
