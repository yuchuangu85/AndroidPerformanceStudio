#!/usr/bin/env bash
# Builds only the dedicated debug fixture; no device operations.
set -euo pipefail
fixture="$(cd "$(dirname "$0")" && pwd)"
sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"
build_tools="$sdk/build-tools/${APS_USAGE_BUILD_TOOLS:-35.0.1}"
android_jar="$sdk/platforms/android-35/android.jar"
ndk="${ANDROID_NDK_HOME:-$sdk/ndk/28.0.12433566}"
case "$(uname -s)" in
  Darwin) host=darwin-x86_64 ;;
  Linux) host=linux-x86_64 ;;
  *) echo "The fixture build supports macOS and Linux hosts." >&2; exit 2 ;;
esac
abi=${APS_USAGE_ABI:-arm64-v8a}
case "$abi" in
  arm64-v8a) triple=aarch64-linux-android ;;
  x86_64) triple=x86_64-linux-android ;;
  *) echo "Use arm64-v8a or x86_64 for the fixture." >&2; exit 2 ;;
esac
compiler="$ndk/toolchains/llvm/prebuilt/$host/bin/${triple}28-clang"
out="$(mktemp -d "${TMPDIR:-/tmp}/aps-usage-fixture.XXXXXX")"
chmod 700 "$out"
mkdir -p "$out/classes" "$out/dex" "$out/lib/$abi"
javac --release 8 -g -cp "$android_jar" -d "$out/classes" "$fixture"/src/com/aps/memoryusagefixture/*.java
"$build_tools/d8" --lib "$android_jar" --min-api 28 --output "$out/dex" "$out"/classes/com/aps/memoryusagefixture/*.class
"$compiler" -g -O1 -fno-omit-frame-pointer -fPIC -shared -Wall -Wextra -Werror -Wl,--build-id=sha1 \
  -fdebug-prefix-map="$fixture"=. "$fixture/native/usage.c" -o "$out/lib/$abi/libapsusage.so"
"$build_tools/aapt2" link -I "$android_jar" --manifest "$fixture/AndroidManifest.xml" -o "$out/base.apk"
(cd "$out/dex"; zip -q "$out/base.apk" classes.dex)
(cd "$out"; zip -q base.apk "lib/$abi/libapsusage.so")
"$build_tools/zipalign" -f 4 "$out/base.apk" "$out/aligned.apk"
keytool -genkeypair -noprompt -keystore "$out/fixture.p12" -storepass fixture-local \
  -keypass fixture-local -alias fixture -dname 'CN=APS Memory Usage Fixture' -keyalg RSA -validity 7 >/dev/null 2>&1
"$build_tools/apksigner" sign --ks "$out/fixture.p12" --ks-pass pass:fixture-local --out "$out/fixture.apk" "$out/aligned.apk"
"$build_tools/apksigner" verify "$out/fixture.apk"
printf '%s\n' "$out/fixture.apk"
