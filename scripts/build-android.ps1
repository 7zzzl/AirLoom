# AirLoom Android build helper
#
# Produces:
#   * android/app/src/main/jniLibs/arm64-v8a/libairloom_core.so
#   * android/app/src/main/java/uniffi/airloom_core/airloom_core.kt
#   * android/app/build/outputs/apk/debug/app-debug.apk
#
# Required: Rust (with aarch64-linux-android), cargo-ndk, Android SDK
# (platform 35, build-tools 35, NDK 27.0.12077973) and a JDK 17+.
# Android Studio's bundled JBR works: set $Jbr below or JAVA_HOME.

param(
    [string]$Sdk = "$env:LOCALAPPDATA\Android\Sdk",
    [string]$Jbr = "C:\Program Files\Android\Android Studio\jbr",
    [string]$NdkVersion = "27.0.12077973"
)

$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot -Parent
$core = Join-Path $root "core"
$app = Join-Path $root "android"

$env:JAVA_HOME = $Jbr
$env:ANDROID_HOME = $Sdk
$env:ANDROID_SDK_ROOT = $Sdk

Write-Host "== 1/4 host library + UniFFI bindings =="
Push-Location $core
cargo build --features cli
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
$hostLib = Join-Path $root "target\debug\airloom_core.dll"
cargo run --features cli --bin uniffi-bindgen -- generate --library $hostLib --language kotlin --out-dir (Join-Path $app "app\src\main\java")
if ($LASTEXITCODE -ne 0) { throw "uniffi-bindgen failed" }
Pop-Location

Write-Host "== 2/4 arm64-v8a native library =="
Push-Location $core
$env:ANDROID_NDK_HOME = Join-Path $Sdk "ndk\$NdkVersion"
cargo ndk -t arm64-v8a -o (Join-Path $app "app\src\main\jniLibs") build --release
if ($LASTEXITCODE -ne 0) { throw "cargo ndk failed" }
Pop-Location

Write-Host "== 3/4 assembleDebug =="
Push-Location $app
.\gradlew --no-daemon assembleDebug
if ($LASTEXITCODE -ne 0) { throw "gradle assembleDebug failed" }
Pop-Location

$apk = Join-Path $app "app\build\outputs\apk\debug\app-debug.apk"
Write-Host "== 4/4 done =="
Write-Host "APK: $apk"
