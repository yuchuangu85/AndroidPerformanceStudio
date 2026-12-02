# APS Memory live Agent — controlled Android fixture

This is a **debug-only, opt-in test APK** (`com.aps.memorylivefixture`), not a
general-purpose injector. It uses LeakCanary 2.14's actual
[AppWatcher](https://square.github.io/leakcanary/fundamentals/) to observe
destroyed Activities, and runs the real Shark 2.14 heap analyzer when the
tester explicitly taps the APK's analysis button. It does not include
LeakCanary's automatic heap-dump module. The APK requests no access to the
network, shared storage, or non-fixture apps.

## Build and exercise

Use JDK 17 or newer, Gradle 9.9.2, AGP 9.5.2, and SDK platform 37. Ensure
`ANDROID_HOME` points to the SDK; the app's runtime minimum is API 24.

```sh
gradle -p tools/memory-live-agent assembleDebug
```

If the distribution and dependencies are already cached, add `--offline`.
Output: `tools/memory-live-agent/build/outputs/apk/debug/aps-memory-live-fixture-debug.apk`.
The build does not install or start anything. On an explicitly authorized test
device, and only for this test APK:

```sh
adb -s "$SERIAL" install -r tools/memory-live-agent/build/outputs/apk/debug/aps-memory-live-fixture-debug.apk
adb -s "$SERIAL" shell am start -n com.aps.memorylivefixture/.MainActivity
```

1. In APS Memory select the fixture device and its running
   `com.aps.memorylivefixture` process, then connect in the live LeakCanary panel.
2. In the fixture tap **Reproduce retained Activity**. Its child Activity
   destroys itself, but a static field keeps it alive. Allow AppWatcher's
   retention delay before drawing conclusions.
3. In the fixture tap **Capture and analyze heap**. The app explicitly requests
   GC, takes a temporary private HPROF, and runs Shark. The dump can pause the
   app and affect measurements. APS displays **completed** and the report when
   available. A temporary heap is not copied to the desktop.
4. For a negative control, stop/restart **only this fixture** in a fresh
   process, reconnect APS, tap **Reproduce released Activity**, then run the
   same manual analysis. Compare this fixture's Activity finding and holding
   field, not the global retained count. Other framework/fixture objects can be
   candidates; zero observed findings is not proof of a leak-free app.

Stopping the desktop listener stops reads; it neither restarts the app nor
cancels an explicitly started app-owned Shark analysis. When finished, uninstall
only this test fixture from the selected device if it is no longer needed.

## App-side wire contract

- One private file is atomically replaced about once per second:
  `files/aps-memory-agent-v1-<pid>.json`. It declares protocol version 1, package
  and process names, PID, Linux process start ticks, a random per-launch session
  ID, monotonically increasing sequence, explicit status, and a retained count.
  Retained counts describe watched candidates, not confirmed leaks.
- `watching` and `retained` are live candidate states; `analyzing` means the
  fixture has accepted the manual request. The latest `completed`/`failed` outcome
  stays until another request. Polling may skip intermediate states; this is
  not an event log. Monotonic heartbeat advances even when the state stays
  unchanged so a static, stale file does not establish a live session.
- A successful analysis embeds a UTF-8 [APS Shark v1 report](../../docs/features/memory-shark-report.md)
  as a string with producer `Shark 2.14`, capped here at 64 KiB, 200 findings,
  and 16 reported nodes per chain. The fixture reports actual Shark trace
  counts and truncation. The v2.14 public trace does not carry the original
  object ID; this protocol does not transfer or expose the private HPROF.
  There are no HPROF jump links unless using another independently bound report.
- Device-side state and the temporary heap are app-private. The launcher does
  not accept any intent extras to start analysis. There is no command server,
  package installation, remote control, or automatic analysis path in the APK.

## Headless device smoke (separate test APK)

The test-only platform instrumentation runner does not unlock the device or use
the fixture UI. It watches one strongly held object and one released object,
checks advancing heartbeat/identity, explicitly invokes the same analysis as the
app button, and asserts that the real Shark report observes the held object and
its static holding field but not the released control. Use only an authorized
test device:

```sh
gradle -p tools/memory-live-agent assembleDebug assembleDebugAndroidTest
adb -s "$SERIAL" install -r tools/memory-live-agent/build/outputs/apk/debug/aps-memory-live-fixture-debug.apk
adb -s "$SERIAL" install -r -t tools/memory-live-agent/build/outputs/apk/androidTest/debug/aps-memory-live-fixture-debug-androidTest.apk
adb -s "$SERIAL" shell am instrument -w -r -e beforeAnalysisMs 12000 -e keepAliveMs 20000 \
  com.aps.memorylivefixture.test/com.aps.memorylivefixture.LiveAgentSmoke
```

The optional waits leave the retained and completed states available for a host
smoke; the runner logs each state's PID and sequence. A successful run prints
`Live Agent: held object and field observed; released control absent.` and
`INSTRUMENTATION_CODE: -1`. It does not validate native desktop interactions,
coverage of all leak types, or profiling overhead.

To exercise the Rust desktop transport and parser against the same real fixture,
run the following from `rust-desktop/` during the runner's hold window. Use the
runner's PID and allow enough keep-alive time for the host test binary to start:

```sh
APS_TEST_LIVE_SERIAL="$SERIAL" APS_TEST_LIVE_PID="$PID" APS_TEST_LIVE_EXPECT_RETAINED=1 \
  cargo test --locked --offline -p aps-app --bin aps-app \
  authorized_fixture_polls_and_validates_shark_evidence -- --ignored --nocapture
```

To integrate with another test APK, use its debug/QA source set, install
AppWatcher for that process, and publish the private v1 file described above
using its real package, process and start ticks. Freeze only a validated Shark
report when analysis succeeds. Keep heap capture and retention rules under the
test application's control; the desktop has no way to start them. For a
multi-process application, do not reuse the fixture's startup cleanup: each
process must own only its own receipt.

## Exit history (Android 11+)

In the debug fixture, select a reproduction and tap **Mark current scene for a
future exit**. This explicitly asks Android to attach a small, versioned stamp
to the *current* process's future exit record: the version code, a fixed scene
token, and the latest retained-candidate count (not a count of confirmed leaks).
No stamp is written automatically. The mark is not a continuous sample or a
guarantee that the tagged scene is what the app was doing exactly at exit.
**Clear future exit context** requests removal of this process's stamp; it does
not erase prior history.

Open the fixture in a new process after a naturally observed exit and tap
**Export recent exits to private JSON**. This reads at most 32 records from the
system's finite own-app history. It does not cause an exit, read Android exit
traces, read another package, collect raw logs or upload anything. If Android's
ring no longer contains an exit, absence is not proof it did not happen. The APK
used to export can differ from the APK that exited: `producerVersionCode`
identifies the exporter; `observedVersionCode`, `scene` and
`retainedCandidateCount` are null when the deceased process did not have a
recognized stamp. PSS and RSS are Android's last available samples in KiB or
null, not memory at the instant of exit. Raw OS reason and status are separate;
`SIGKILL` is not reclassified as low memory.

The JSON is kept in private app storage. On an authorized debug device, copy it
only after explicit export, using the existing test-only `run-as` route:

```sh
(adb -s "$SERIAL" exec-out run-as com.aps.memorylivefixture \
  cat files/aps-memory-exit-history.json) > ./aps-memory-exit-history.json
```

For a headless test from the separate instrumentation APK, run the runner above
with `-e exitHistory export` instead of the LeakCanary timings. It validates the
stamp codec and the actual Android own-package export. To check the historical
stamp across two launches, first pass `-e exitHistory mark` and note the PID. Once
Android recorded that process's exit, rerun with `-e exitHistory export -e
priorPid PID`; the runner requires that the corresponding tagged record exists.
No test runner command contacts a server, reads exit traces, or explicitly
kills a process.
