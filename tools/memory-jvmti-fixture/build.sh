#!/usr/bin/env bash
# Build only the dedicated, self-targeted debug fixture; never install or attach.
set -euo pipefail
fixture="$(cd "$(dirname "$0")" && pwd)"
sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"
build_tools="$sdk/build-tools/${APS_JVMTI_BUILD_TOOLS:-35.0.1}"
android_jar="$sdk/platforms/android-${APS_JVMTI_COMPILE_API:-35}/android.jar"
ndk="${ANDROID_NDK_HOME:-$sdk/ndk/28.0.12433566}"
case "$(uname -s)" in
  Darwin) host=darwin-x86_64; jni_host=darwin; java_home="${JAVA_HOME:-$(/usr/libexec/java_home)}" ;;
  Linux) host=linux-x86_64; jni_host=linux; java_home="${JAVA_HOME:-$(dirname "$(dirname "$(readlink -f "$(command -v javac)")")")}" ;;
  *) echo "The fixture build supports macOS and Linux hosts." >&2; exit 2 ;;
esac
abi=${APS_JVMTI_ABI:-arm64-v8a}
case "$abi" in
  arm64-v8a) triple=aarch64-linux-android ;;
  x86_64) triple=x86_64-linux-android ;;
  *) echo "Use arm64-v8a or x86_64 for the experimental fixture." >&2; exit 2 ;;
esac
compiler="$ndk/toolchains/llvm/prebuilt/$host/bin/${triple}28-clang++"
out="$(mktemp -d "${TMPDIR:-/tmp}/aps-jvmti-fixture.XXXXXX")"
chmod 700 "$out"
mkdir -p "$out/classes" "$out/dex" "$out/lib/$abi"
sources=()
while IFS= read -r -d '' source; do sources+=("$source"); done < <(find "$fixture/android/src/main" -name '*.java' -print0)
native=()
while IFS= read -r -d '' source; do native+=("$source"); done < <(find "$fixture/native" \( -name '*.cc' -o -name '*.cpp' \) -print0)
"${java_home}/bin/javac" --release 8 -g -cp "$android_jar" -d "$out/classes" "${sources[@]}"
(
  cd "$out/classes"
  "${java_home}/bin/jar" cf "$out/program.jar" .
)
"$build_tools/d8" --lib "$android_jar" --min-api 28 --output "$out/dex" "$out/program.jar"
# The Android NDK owns JNI types. The standard JVMTI declarations come from
# the JDK, searched after the NDK's headers; the agent requests API v1.2 only.
"$compiler" -std=c++17 -O2 -fPIC -shared -static-libstdc++ -Wall -Wextra -Werror \
  -idirafter "$java_home/include" -idirafter "$java_home/include/$jni_host" \
  "${native[@]}" -o "$out/lib/$abi/libapsjvmti.so"
"$build_tools/aapt2" link -I "$android_jar" \
  --manifest "$fixture/android/src/main/AndroidManifest.xml" -o "$out/base.apk"
(cd "$out/dex"; zip -q "$out/base.apk" classes.dex)
(cd "$out"; zip -q base.apk "lib/$abi/libapsjvmti.so")
"$build_tools/zipalign" -f 4 "$out/base.apk" "$out/aligned.apk"
"${java_home}/bin/keytool" -genkeypair -noprompt -keystore "$out/fixture.p12" \
  -storepass fixture-local -keypass fixture-local -alias fixture -dname 'CN=APS JVMTI Local Fixture' \
  -keyalg RSA -validity 7 >/dev/null 2>&1
"$build_tools/apksigner" sign --ks "$out/fixture.p12" --ks-pass pass:fixture-local \
  --out "$out/fixture.apk" "$out/aligned.apk"
"$build_tools/apksigner" verify "$out/fixture.apk"
printf '%s\n' "$out/fixture.apk"
