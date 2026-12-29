#!/usr/bin/env bash
set -euo pipefail
case ${BASH_SOURCE[0]} in */*) cd "${BASH_SOURCE[0]%/*}" ;; esac
DEFAULT_SDK=/opt/homebrew/share/android-commandlinetools
SDK=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$DEFAULT_SDK}}
BT_VERSION=${ANDROID_BUILD_TOOLS:-37.0.0}
PLATFORM_NAME=${ANDROID_PLATFORM:-android-37.0}
BT=$SDK/build-tools/$BT_VERSION
PLATFORM=$SDK/platforms/$PLATFORM_NAME
AJ=$PLATFORM/android.jar
D8=$BT/d8
SEP=:
WINDOWS=
EXE=
case $(uname -s) in MINGW*|MSYS*|CYGWIN*) D8=$BT/d8.bat; SEP=';'; WINDOWS=1; EXE=.exe ;; esac
NDK_VERSION=27.1.12297006
NDK=${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-${ANDROID_NDK_LATEST_HOME:-}}}
if [ -z "$NDK" ] && [ -d "$SDK/ndk" ]; then NDK=$SDK/ndk/$(ls "$SDK/ndk" | sort -V | tail -1); fi
if [ "${1:-}" = --print-ndk ]; then
  printf '%s\n' "$NDK"
  exit 0
fi
# GitHub's Windows images set ANDROID_NDK_HOME as C:\Android\...; Git Bash globs only a Unix-style path.
if [ -n "$WINDOWS" ] && [ -n "$NDK" ]; then NDK=$(cygpath -u "$NDK"); fi
CLANG=$(ls "$NDK"/toolchains/llvm/prebuilt/*/bin/clang"$EXE" 2>/dev/null | head -1 || true)

problems=()
if [ ! -d "$SDK" ]; then
  problems+=("- no Android SDK at $SDK")
else
  if [ ! -d "$BT" ]; then
    found=$(ls "$SDK/build-tools" 2>/dev/null | tr '\n' ' ' | sed 's/ $//')
    problems+=("- build-tools $BT_VERSION not found under $SDK (found: ${found:-none})")
  else
    [ -x "$BT/aidl" ] || problems+=("- aidl: not in $BT")
    [ -f "$D8" ] || problems+=("- d8: not in $BT")
    [ -f "$BT/core-lambda-stubs.jar" ] || problems+=("- core-lambda-stubs.jar: not in $BT")
  fi
  [ -f "$AJ" ] || problems+=("- android.jar: platform $PLATFORM_NAME not found at $PLATFORM")
fi
command -v javac >/dev/null 2>&1 || problems+=("- javac: no JDK on PATH; install JDK 17")

if [ ${#problems[@]} -gt 0 ]; then
  {
    echo "error: cannot build the Android agent:"
    printf '  %s\n' "${problems[@]}"
    if [ -n "${ANDROID_HOME:-}" ]; then
      echo "ANDROID_HOME=$ANDROID_HOME."
    else
      echo "ANDROID_HOME is unset, so the SDK defaults to ${ANDROID_SDK_ROOT:-$DEFAULT_SDK}."
    fi
    echo "Do one of these:"
    echo "  install the tools:   sdkmanager \"build-tools;$BT_VERSION\" \"platforms;$PLATFORM_NAME\" (and JDK 17)"
    echo "  use another SDK:     ANDROID_HOME=<sdk directory>"
    echo "  use other versions:  ANDROID_BUILD_TOOLS=<version> ANDROID_PLATFORM=<android-NN.N>"
    echo "  use a built jar:     PHONEDRIVER_AGENT_JAR=<path to phonedriver-agent.jar> (none is published yet)"
    echo "  skip Android:        cargo build --release -p phonedriver --no-default-features (iOS only)"
  } >&2
  exit 1
fi

OUT=${OUT:-build}
if [ -n "$WINDOWS" ]; then OUT=$(cygpath -u "$OUT"); fi
rm -rf "$OUT" && mkdir -p "$OUT/classes" "$OUT/gen/com/genymobile/scrcpy"
cat > "$OUT/gen/com/genymobile/scrcpy/BuildConfig.java" <<JAVA
package com.genymobile.scrcpy;
public final class BuildConfig { public static final boolean DEBUG = false; public static final String VERSION_NAME = "phonedriver"; }
JAVA
# aidl on Windows joins the import path with a backslash and rejects a source file whose directory has forward slashes.
GEN=$(cd "$OUT/gen" && pwd)
if [ -n "$WINDOWS" ]; then GEN=$(cygpath -m "$GEN"); fi
for name in android/view/IDisplayWindowListener android/app/IActivityController; do
  if [ -n "$WINDOWS" ]; then
    AIDL_ROOT=$(cygpath -w "$PWD/aidl")
    (cd aidl && "$BT/aidl" -o"$GEN" "-I$AIDL_ROOT" -p "$PLATFORM/framework.aidl" "$AIDL_ROOT\\${name//\//\\}.aidl")
  else
    (cd aidl && "$BT/aidl" -o"$GEN" -I. -p "$PLATFORM/framework.aidl" "$name.aidl")
  fi
done
javac -encoding UTF-8 -bootclasspath "$AJ" -cp "$BT/core-lambda-stubs.jar" -d "$OUT/classes" -source 1.8 -target 1.8 -Xlint:-options \
  -sourcepath "src$SEP$GEN" src/dev/phonedriver/agent/*.java
(cd "$OUT/classes" && "$D8" --min-api 26 --release --classpath "$AJ" --output ../agent.zip $(find . -name '*.class'))
mv "$OUT/agent.zip" "$OUT/phonedriver-agent.jar"
if [ -z "$CLANG" ]; then
  echo "note: no Android NDK at ${NDK:-$SDK/ndk}, so this jar has no Compose reader and \`launch --source\` refuses; install it with sdkmanager \"ndk;$NDK_VERSION\" or set ANDROID_NDK_HOME" >&2
  exit 0
fi
for pair in aarch64-linux-android29:arm64-v8a armv7a-linux-androideabi29:armeabi-v7a x86_64-linux-android29:x86_64 i686-linux-android29:x86; do
  mkdir -p "$OUT/native/jvmti/${pair#*:}"
  "$CLANG" --target="${pair%%:*}" -shared -fPIC -O2 -s -Wall -Werror -Wl,-z,max-page-size=16384 \
    -o "$OUT/native/jvmti/${pair#*:}/libphonedriver-compose.so" jvmti/compose.c
done
(cd "$OUT/native" && "$(dirname "$(command -v javac)")/jar$EXE" uf ../phonedriver-agent.jar jvmti)
