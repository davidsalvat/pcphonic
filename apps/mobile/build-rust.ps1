<#
.SYNOPSIS
    Builds the phone engine (apps/mobile/rust) for arm64-v8a and generates its Kotlin bindings.

.DESCRIPTION
    1. cargo-ndk builds libpcphonic_mobile.so (release) and copies it into
       android/app/src/main/jniLibs/arm64-v8a/.
    2. The crate's uniffi-bindgen binary (host build, `cli` feature) reads the UniFFI metadata of
       the built library and writes the Kotlin bindings to android/app/build/generated/uniffi/.

    API level 28: AAudio needs 26 and the input preset (VoiceCommunication / Unprocessed) needs 28,
    so the Android app's minSdk must be at least 28.

    Needs NDK_HOME (or ANDROID_HOME with an NDK), the aarch64-linux-android Rust target and
    cargo-ndk (see /setup-env). Both outputs are build artifacts: they are git-ignored.
#>
$ErrorActionPreference = 'Stop'

# A shell opened before the SDK was installed lacks these: take them from the user's settings.
foreach ($name in 'ANDROID_HOME', 'NDK_HOME', 'JAVA_HOME') {
    if (-not [Environment]::GetEnvironmentVariable($name, 'Process')) {
        $value = [Environment]::GetEnvironmentVariable($name, 'User')
        if ($value) { Set-Item "env:$name" $value }
    }
}

$apiLevel = 28
$rustDir = Join-Path $PSScriptRoot 'rust'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$jniLibs = Join-Path $PSScriptRoot 'android\app\src\main\jniLibs'
$bindingsDir = Join-Path $PSScriptRoot 'android\app\build\generated\uniffi'
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repoRoot 'target' }
# The unstripped library in target/ (the copy in jniLibs is stripped by cargo-ndk).
$builtLib = Join-Path $targetDir 'aarch64-linux-android\release\libpcphonic_mobile.so'

Push-Location $rustDir
try {
    cargo ndk -t arm64-v8a -P $apiLevel -o $jniLibs build -p pcphonic-mobile --release
    if ($LASTEXITCODE -ne 0) { throw "cargo ndk build failed (exit $LASTEXITCODE)" }

    cargo run -p pcphonic-mobile --features cli --bin uniffi-bindgen -- `
        generate $builtLib --language kotlin --out-dir $bindingsDir
    if ($LASTEXITCODE -ne 0) { throw "uniffi-bindgen failed (exit $LASTEXITCODE)" }
}
finally {
    Pop-Location
}

$so = Join-Path $jniLibs 'arm64-v8a\libpcphonic_mobile.so'
Write-Host "Library:  $so ($([math]::Round((Get-Item $so).Length / 1KB)) KiB)"
Write-Host "Bindings: $bindingsDir"
