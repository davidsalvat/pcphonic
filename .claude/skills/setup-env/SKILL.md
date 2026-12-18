---
name: setup-env
description: Prepares a Windows PC for developing PCphonic (Rust, Build Tools, Node, Android SDK/NDK, cargo tools, environment variables) and checks what is missing. Use it on a new computer or when a build fails because of missing tools.
---

**Check** first, then install only what is missing (with `winget`, accepting agreements only for those packages). Refresh `PATH` from the registry in every command: new installs do not show up in the already-open session.

| Component | Check | Install |
|---|---|---|
| Git, GitHub CLI | `git --version`, `gh --version` | `winget install Git.Git GitHub.cli` |
| Stable Rust | `rustup show` | `winget install Rustlang.Rustup` |
| MSVC Build Tools | `vswhere -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64` | `winget install Microsoft.VisualStudio.BuildTools` with `--override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"` |
| WebView2 | EdgeUpdate registry | Ships with Windows 11 |
| Node LTS | `node --version` | `winget install OpenJS.NodeJS.LTS` |
| Cargo tools | `cargo nextest --version`, `cargo deny --version`, `cargo tauri --version`, `cargo ndk --version` | `cargo install cargo-nextest cargo-deny tauri-cli cargo-ndk --locked` |
| Android Studio | `C:\Program Files\Android\Android Studio\bin\studio64.exe` | `winget install Google.AndroidStudio` |
| Android SDK | `%LOCALAPPDATA%\Android\Sdk\platform-tools\adb.exe` | The user opens Android Studio once and accepts the setup wizard |
| NDK, cmdline-tools | folders `Sdk\ndk\*`, `Sdk\cmdline-tools\latest` | `sdkmanager "ndk;<version>" "cmdline-tools;latest" "platform-tools" "platforms;android-35" "build-tools;35.0.0"` (accepting licenses: ask the user) |
| Rust Android targets | `rustup target list --installed` | `rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android i686-linux-android` |
| Variables | `ANDROID_HOME`, `NDK_HOME`, `JAVA_HOME` | `ANDROID_HOME=%LOCALAPPDATA%\Android\Sdk`, `NDK_HOME=%ANDROID_HOME%\ndk\<version>`, `JAVA_HOME=C:\Program Files\Android\Android Studio\jbr` (user variables) |

Notes:
- WSL2 and Docker are not needed. Only for `cargo-fuzz` (requires Linux): `wsl --install` needs a reboot, ask first.
- On this machine the global `.gitconfig` cannot be written from the Claude app: git configuration goes in the repo's `.git/config`.

Finish with a table: component, status (ok / installed now / missing and why).
