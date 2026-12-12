#!/usr/bin/env bash
# AirLoom Android build helper for Git Bash / MSYS on Windows.
#
# Produces:
#   android/app/src/main/jniLibs/arm64-v8a/libairloom_core.so
#   android/app/src/main/java/uniffi/airloom_core/airloom_core.kt
#   android/app/build/outputs/apk/debug/app-debug.apk
#
# Set JAVA_HOME to a JDK 17+ (Android Studio JBR works) and ANDROID_HOME to
# the SDK path before running, or edit the defaults below.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CORE="$ROOT/core"
APP="$ROOT/android"
SDK="${ANDROID_HOME:-$LOCALAPPDATA/Android/Sdk}"
JBR="${JAVA_HOME:-C:/Program Files/Android/Android Studio/jbr}"
NDK_VERSION="${NDK_VERSION:-27.0.12077973}"

export JAVA_HOME="$JBR"
export ANDROID_HOME="$SDK"
export ANDROID_SDK_ROOT="$SDK"
export ANDROID_NDK_HOME="$SDK/ndk/$NDK_VERSION"

echo "== 1/4 host library + UniFFI bindings =="
cd "$CORE"
cargo build --features cli
cargo run --features cli --bin uniffi-bindgen -- generate \
  --library "$ROOT/target/debug/airloom_core.dll" \
  --language kotlin --out-dir "$APP/app/src/main/java"

echo "== 2/4 arm64-v8a native library =="
cargo ndk -t arm64-v8a -o "$APP/app/src/main/jniLibs" build --release

echo "== 3/4 assembleDebug =="
cd "$APP"
./gradlew --no-daemon assembleDebug

echo "== 4/4 done =="
echo "APK: $APP/app/build/outputs/apk/debug/app-debug.apk"
