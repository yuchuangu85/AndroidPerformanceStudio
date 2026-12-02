# Java memory-diagnosis fixture

This standalone debug APK is built with the locally installed JDK and Android
SDK (platform 35, build-tools 35.0.1 by default). The script prints the APK
path and generates a temporary signing key in the same private build directory.
Nothing is automatically installed or started by the script.

Use an authorized emulator or test device. Build with
`bash tools/memory-diagnosis-fixture/build.sh`, then install only that APK on
the selected test device (test package: `com.aps.diagnosticfixture`). Launch:

    adb -s "$SERIAL" shell am start -W -n com.aps.diagnosticfixture/.MainActivity --ez hold true

The child Activity finishes on the next UI callback and logs its destruction.
With `hold=true`, the static `ScreenActivity.retainedScreen` field holds the
destroyed Activity. For a negative control, stop **only this test package** and
start a new process with `--ez hold false`. This is a runtime control in one
test APK, not evidence comparing two production builds.

To reproduce the backend smoke, build the debug `aps-memory-worker` first.
Set `APS_TEST_MEMORY_FIXTURE_SERIAL`, `APS_TEST_MEMORY_FIXTURE_PID`,
`APS_TEST_MEMORY_FIXTURE_APK_SHA` (actual fixture APK SHA-256), and
`APS_TEST_MEMORY_FIXTURE_EXPECT_HOLD` (true or false), then from `rust-desktop`:

    cargo test --locked --offline -p aps-app --bin aps-app authorized_fixture_captures_and_archives_real_heap -- --ignored --nocapture

This tests real device identity, meminfo, APK hashes, heap transfer, worker
findings, receipt save/restore and retained heap byte verification. It neither
checks every native desktop click nor proves retention/absence outside the
fixture. Uninstall only this test package when finished.
