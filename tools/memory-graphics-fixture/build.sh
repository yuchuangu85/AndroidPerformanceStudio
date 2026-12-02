#!/usr/bin/env bash
# Builds only this debug fixture; performs no device operations.
set -euo pipefail
fixture="$(cd "$(dirname "$0")" && pwd)"
sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"
build_tools="$sdk/build-tools/${APS_GRAPHICS_BUILD_TOOLS:-35.0.1}"
android_jar="$sdk/platforms/android-35/android.jar"
out="$(mktemp -d "${TMPDIR:-/tmp}/aps-graphics-fixture.XXXXXX")"
chmod 700 "$out"
mkdir -p "$out/classes" "$out/dex" "$out/assets"
python3 - "$out/assets/image.png" <<'PY'
import struct
import sys
import zlib

def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

width = height = 1024
row = bytes(component for x in range(width) for component in (18 + x // 8, 92, 167, 255))
header = struct.pack(">2I5B", width, height, 8, 6, 0, 0, 0)
with open(sys.argv[1], "wb") as image:
    image.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
                + chunk(b"IDAT", zlib.compress((b"\x00" + row) * height))
                + chunk(b"IEND", b""))
PY
javac --release 8 -g -cp "$android_jar" -d "$out/classes" "$fixture"/src/com/aps/memorygraphicsfixture/*.java
"$build_tools/d8" --lib "$android_jar" --min-api 31 --output "$out/dex" "$out"/classes/com/aps/memorygraphicsfixture/*.class
"$build_tools/aapt2" link -I "$android_jar" --manifest "$fixture/AndroidManifest.xml" -A "$out/assets" -o "$out/base.apk"
(cd "$out/dex"; zip -q "$out/base.apk" classes.dex)
"$build_tools/zipalign" -f 4 "$out/base.apk" "$out/aligned.apk"
keytool -genkeypair -noprompt -keystore "$out/fixture.p12" -storepass fixture-local \
  -keypass fixture-local -alias fixture -dname 'CN=APS Memory Graphics Fixture' -keyalg RSA -validity 7 >/dev/null 2>&1
"$build_tools/apksigner" sign --ks "$out/fixture.p12" --ks-pass pass:fixture-local --out "$out/fixture.apk" "$out/aligned.apk"
"$build_tools/apksigner" verify "$out/fixture.apk"
printf '%s\n' "$out/fixture.apk"
