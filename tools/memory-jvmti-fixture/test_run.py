"""Credential/device-free contract tests for the JVMTI fixture evidence verifier."""
import json
import sys
import tempfile
import unittest
from pathlib import Path

import run


DEVICE = {"serial": "owned-test", "bootId": "a8b20f89-734d-456b-abdd-61a692a7ce92",
          "api": 35, "buildFingerprint": "dev/device/build:15/test/release-keys",
          "deviceAbis": ["arm64-v8a"]}
SETTINGS = {"rounds": 3, "batches": 2, "perPathPerBatch": 4, "eventBudget": 128, "frames": False}


def receipt(mode, nonce, ordinal):
    count = [8] * 4
    vector = [0] * 4
    start = ordinal * 100
    native = None
    if mode != "off":
        tagging = mode == "stacks-tags"
        native = {key: vector.copy() for key in run.VECTORS}
        native.update({
            "version": 1, "mode": 2 if tagging else 1, "allocationEvents": True,
            "objectFreeEvents": tagging, "gcEvents": True, "observed": count.copy(),
            "recorded": count.copy(), "allocationBytes": [256] * 4,
            "tagsApplied": count.copy() if tagging else vector.copy(),
            "freeObserved": [1, 2, 0, 0] if tagging else vector.copy(),
            "stackCaptured": count.copy() if tagging else vector.copy(),
            "firstStack": [["controlled"]] * 4 if tagging else [[] for _ in run.PATHS],
            "gcStarts": 3, "gcFinishes": 3, "stoppedCleanly": True, "reentrantSkipped": 0,
        })
    return {
        "format": run.FORMAT, "schemaVersion": 1, "scope": "controlled-debug-fixture-only",
        "mode": mode, "completed": True, "runNonce": nonce,
        "device": {**{k: DEVICE[k] for k in ("api", "buildFingerprint")}, "release": "15",
                   "manufacturer": "APS", "model": "Fixture", "processAbi": "arm64-v8a",
                   "fixtureVersionCode": 1},
        "process": {"pid": 200 + ordinal, "startTicks": 100 + ordinal},
        "settings": {**{k: SETTINGS[k] for k in ("batches", "perPathPerBatch", "eventBudget")},
                     "execution": "headless-worker"},
        "window": {"kind": "allocation-workload", "startElapsedNs": start,
                   "endElapsedNs": start + 10, "gcRequestsAfterWork": 3,
                   "attachElapsedNs": start - 1 if native else None,
                   "stopElapsedNs": start + 30 if native else None},
        "expected": {"paths": list(run.PATHS), "perPath": 8, "batchesCompleted": 2,
                     "preWindowPerPath": 16, "postWindowPerPath": 16},
        "measurements": {"allocationWallNs": 10, "allocationCpuMs": 2, "collectionWallMs": 7,
                         "collectionCpuMs": 1, "frames": None,
                         **{key: {"pssKiB": 10, "rssKiB": None} for key in
                            ("memoryBefore", "memoryAfterWork", "memoryAfterCollection", "memoryAfterStop")}},
        "native": native,
        "health": {"sameProcess": True, "mainThreadResponsive": True,
                   "postStopWorkloadPassed": True, "recorderStopped": True},
    }


def freeze(directory, edit=lambda _: None):
    reports, runs = [], []
    for i, (round_no, mode) in enumerate(run.run_schedule(3), start=1):
        nonce = f"{i:032x}"
        reports.append(receipt(mode, nonce, i))
        runs.append({"round": round_no, "mode": mode, "nonce": nonce})
    edit(reports)
    for report, row in zip(reports, runs):
        payload = json.dumps(report, separators=(",", ":")).encode()
        stdout = b"INSTRUMENTATION_RESULT: report=" + payload + b"\nINSTRUMENTATION_CODE: -1\n"
        prefix = directory / f"{row['round']:02}-{row['mode']}"
        prefix.with_suffix(".json").write_bytes(payload)
        prefix.with_suffix(".stdout").write_bytes(stdout)
        row.update({"reportSha256": run.digest(payload), "stdoutSha256": run.digest(stdout)})
    manifest = {"format": "aps-memory-jvmti-host-receipt", "schemaVersion": 1,
                "settings": SETTINGS, "device": DEVICE, "apkSha256": "a" * 64, "runs": runs}
    (directory / "manifest.json").write_text(json.dumps(manifest))


class VerifyTests(unittest.TestCase):
    def test_rotating_independent_rounds_keep_exact_counts_and_nulls_separate(self):
        self.assertEqual(run.run_schedule(3)[3:6],
                         [(2, "allocations"), (2, "stacks-tags"), (2, "off")])
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)
            freeze(path)
            summary = run.read_manifest(path)
            self.assertTrue(summary["allRunsStoppedAndHealthy"])
            self.assertEqual(summary["classification"], "partial-experimental-recording")
            self.assertIsNone(summary["modes"]["off"]["coverage"]["gc"])
            row = summary["modes"]["stacks-tags"]
            self.assertTrue(row["coverage"]["knownFixtureAllocationCountsMatchEveryRound"])
            self.assertEqual(row["coverage"]["objectFree"][0]["observedTaggedObjects"], 3)
            self.assertIsNone(row["performance"]["frames.p95Ns"]["median"])
            self.assertIsNone(row["performance"]["memoryAfterWork.rssKiB"]["median"])
            self.assertEqual(row["performance"]["memoryAfterWork.pssKiB"]["median"], 10)

    def test_fresh_report_cannot_reuse_process_or_overlap_workload(self):
        for edit, error in (
            (lambda rows: rows[1].update(process=rows[0]["process"]), "generation"),
            (lambda rows: rows[1].update(window=rows[0]["window"]), "recorder boundary"),
            (lambda rows: rows[1].update(runNonce=rows[0]["runNonce"]), "stale"),
        ):
            with self.subTest(error=error), tempfile.TemporaryDirectory() as temp:
                path = Path(temp)
                freeze(path, edit)
                with self.assertRaisesRegex(ValueError, error):
                    run.read_manifest(path)

    def test_dropped_allocations_are_not_hidden_by_matching_recorded_count(self):
        def edit(rows):
            rows[1]["native"]["observed"][0] += 1
            rows[1]["native"]["budgetDropped"][0] += 1

        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)
            freeze(path, edit)
            coverage = run.read_manifest(path)["modes"]["allocations"]["coverage"]
            self.assertFalse(coverage["knownFixtureAllocationCountsMatchEveryRound"])
            self.assertEqual(coverage["paths"]["javaNew"]["budgetDropped"], [1, 0, 0])

    def test_corruption_duplicate_and_unknown_zero_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)
            freeze(path)
            with (path / "01-off.json").open("ab") as file:
                file.write(b" ")
            with self.assertRaisesRegex(ValueError, "digest mismatch"):
                run.read_manifest(path)
        with self.assertRaisesRegex(ValueError, "Duplicate"):
            run.decode(b'{"status":1,"status":2}')
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)
            freeze(path, lambda rows: rows[0]["measurements"]["memoryBefore"].update(rssKiB=0))
            with self.assertRaisesRegex(ValueError, "Invalid memory"):
                run.read_manifest(path)

    def test_installed_debug_apk_path_is_fixed_package_and_shell_literal(self):
        pkg = run.PACKAGE
        self.assertIsNotNone(run.APK_PATH.fullmatch(f"/data/app/~~abcd==/{pkg}-xyz==/base.apk"))
        self.assertIsNotNone(run.APK_PATH.fullmatch(f"/data/app/{pkg}-xyz==/base.apk"))
        self.assertIsNone(run.APK_PATH.fullmatch(f"/data/app/~~abcd==/other.app-xyz==/base.apk"))
        self.assertIsNone(run.APK_PATH.fullmatch(f"/data/app/~~abcd==/{pkg}-;whoami/base.apk"))

    def test_bounded_adb_honors_cap_and_timeout(self):
        cmd = [sys.executable, "-c", "import sys; sys.stdout.write('abcd')"]
        self.assertEqual(run.bounded_adb(cmd, 3, 4), b"abcd")
        with self.assertRaisesRegex(ValueError, "oversized"):
            run.bounded_adb(cmd, 3, 3)
        with self.assertRaisesRegex(ValueError, "timed out"):
            run.bounded_adb([sys.executable, "-c", "import time; time.sleep(10)"], 0.1, 10)


if __name__ == "__main__":
    unittest.main()
