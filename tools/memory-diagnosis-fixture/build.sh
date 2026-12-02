#!/usr/bin/env bash
set -euo pipefail
fixture="$(cd "$(dirname "$0")" && pwd)"
sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"
tools="$sdk/build-tools/${APS_FIXTURE_BUILD_TOOLS:-35.0.1}"
android_jar="$sdk/platforms/android-35/android.jar"
out="$(mktemp -d "${TMPDIR:-/tmp}/aps-memory-fixture.XXXXXX")"
mkdir "$out/classes" "$out/dex"
javac --release 8 -g -cp "$android_jar" -d "$out/classes" "$fixture"/src/com/aps/diagnosticfixture/*.java
"$tools/d8" --lib "$android_jar" --min-api 24 --output "$out/dex" "$out"/classes/com/aps/diagnosticfixture/*.class
"$tools/aapt2" link -I "$android_jar" --manifest "$fixture/AndroidManifest.xml" -o "$out/base.apk"
(cd "$out/dex"; zip -q "$out/base.apk" classes.dex)
"$tools/zipalign" -f 4 "$out/base.apk" "$out/aligned.apk"
keytool -genkeypair -noprompt -keystore "$out/fixture.p12" -storepass fixture-local -keypass fixture-local -alias fixture -dname 'CN=APS Local Fixture' -keyalg RSA -validity 7 >/dev/null 2>&1
"$tools/apksigner" sign --ks "$out/fixture.p12" --ks-pass pass:fixture-local --out "$out/fixture.apk" "$out/aligned.apk"
printf '%s\n' "$out/fixture.apk"
