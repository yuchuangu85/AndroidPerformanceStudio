#!/usr/bin/env python3
"""Run or offline-verify the dedicated, already installed, debuggable APS JVMTI fixture."""
import argparse
import hashlib
import json
import os
import re
import selectors
import secrets
import shutil
import statistics
import subprocess
import sys
import time
from pathlib import Path

PACKAGE = "com.aps.jvmti.fixture"
COMPONENT = PACKAGE + "/" + PACKAGE + ".AllocationSmoke"
FORMAT = "aps-memory-jvmti-experiment"
MODES = ("off", "allocations", "stacks-tags")
PATHS = ("javaNew", "objectArray", "reflection", "jniAllocObject")
CAPTURE_LIMIT = 256 * 1024
REPORT_LIMIT = 64 * 1024
HEX32 = re.compile(r"[0-9a-f]{32}\Z")
HEX64 = re.compile(r"[0-9a-f]{64}\Z")
BOOT_ID = re.compile(r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\Z")
SERIAL = re.compile(r"[A-Za-z0-9][A-Za-z0-9._:\-]{0,127}\Z")
APK_PATH = re.compile(
    r"/data/app/(?:~~[A-Za-z0-9_+=-]+/)?" + re.escape(PACKAGE) + r"-[A-Za-z0-9_+=-]+/base\.apk\Z"
)
VECTORS = (
    "observed", "recorded", "allocationBytes", "tagsApplied", "freeObserved",
    "stackCaptured", "stackErrors", "tagErrors", "budgetDropped", "stackDepthLimited",
)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def obj(value, keys, label):
    require(isinstance(value, dict) and set(keys.split()).issubset(value),
            "Invalid fields in " + label)
    return value


def integer(value, low=0, high=2**63 - 1):
    return type(value) is int and low <= value <= high


def text(value, limit):
    return isinstance(value, str) and 0 < len(value) <= limit and value.isprintable()


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def no_duplicates(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "Duplicate JSON field")
        result[key] = value
    return result


def reject_constant(_):
    raise ValueError("Nonfinite JSON value")


def decode(raw, budget=REPORT_LIMIT):
    require(0 < len(raw) <= budget, "Input exceeds byte budget or is empty")
    return json.loads(raw, object_pairs_hook=no_duplicates, parse_constant=reject_constant)


def read_bytes(path, limit=CAPTURE_LIMIT):
    require(path.is_file() and not path.is_symlink(), "Not a regular evidence file")
    with path.open("rb") as file:
        data = file.read(limit + 1)
    require(len(data) <= limit, "Evidence file exceeds its byte budget")
    return data


def instrument_report(stdout):
    lines = stdout.decode("utf-8").splitlines()
    final = [line for line in lines if line.startswith("INSTRUMENTATION_CODE: ")]
    require(final == ["INSTRUMENTATION_CODE: -1"], "Instrumentation did not succeed")
    reports = [line[len("INSTRUMENTATION_RESULT: report="):].encode("utf-8")
               for line in lines if line.startswith("INSTRUMENTATION_RESULT: report=")]
    require(len(reports) == 1, "Instrumentation did not return one unique report")
    return reports[0]


def validate_native(native, mode):
    if mode == "off":
        require(native is None, "Off run must not claim callback observations")
        return
    obj(native, "version mode allocationEvents objectFreeEvents gcEvents firstStack "
        "gcStarts gcFinishes stoppedCleanly " + " ".join(VECTORS), "native receipt")
    require(integer(native["version"], 1, 1) and
            integer(native["mode"], MODES.index(mode), MODES.index(mode)),
            "Unexpected native mode/schema")
    require(all(type(native[key]) is bool for key in (
        "allocationEvents", "objectFreeEvents", "gcEvents", "stoppedCleanly")),
        "Invalid native capabilities or stop status")
    require(native["allocationEvents"], "Allocation event was not armed")
    if "reentrantSkipped" in native:
        require(integer(native["reentrantSkipped"]), "Invalid skipped recursive callback count")
    require(integer(native["gcStarts"]) and integer(native["gcFinishes"]),
            "Invalid GC counters")
    require(native["gcEvents"] or (native["gcStarts"], native["gcFinishes"]) == (0, 0),
            "GC callbacks counted without capability")
    for key in VECTORS:
        value = native[key]
        require(isinstance(value, list) and len(value) == len(PATHS)
                and all(integer(i) for i in value), "Invalid native vector " + key)
    stack = native["firstStack"]
    require(isinstance(stack, list) and len(stack) == len(PATHS) and
            all(isinstance(row, list) and len(row) <= 64 and all(text(s, 1024) for s in row)
                for row in stack), "Invalid bounded method-stack examples")

    if mode == "allocations":
        require(not native["objectFreeEvents"] and all(not any(native[key]) for key in (
            "tagsApplied", "freeObserved", "tagErrors", "stackErrors", "stackCaptured", "stackDepthLimited"))
            and all(not names for names in stack), "Allocations-only mode contains stack/tag evidence")
    for i in range(len(PATHS)):
        observed, recorded = native["observed"][i], native["recorded"][i]
        require(observed == recorded + native["budgetDropped"][i],
                "Callback accounting does not reconcile")
        require(native["tagsApplied"][i] + native["tagErrors"][i] <= recorded
                and native["stackCaptured"][i] + native["stackErrors"][i] <= recorded,
                "Native quality counters exceed recorded callbacks")
        require(native["freeObserved"][i] <= native["tagsApplied"][i],
                "Free counts cannot exceed applied object tags")
        require(native["objectFreeEvents"] or native["freeObserved"][i] == 0,
                "Free callbacks counted without capability")


def validate_report(report, run, config, device):
    obj(report, "format schemaVersion scope mode completed runNonce device process settings "
        "window expected measurements native health", "experiment report")
    mode = run["mode"]
    require(report["format"] == FORMAT and integer(report["schemaVersion"], 1, 1)
            and report["scope"] == "controlled-debug-fixture-only", "Unsupported experiment schema")
    require(report["mode"] == mode and report["runNonce"] == run["nonce"]
            and report["completed"] is True, "Wrong, stale, or incomplete run")
    source = obj(report["device"], "api release manufacturer model processAbi fixtureVersionCode buildFingerprint",
                 "fixture environment")
    require(type(source["api"]) is int and source["api"] == device["api"]
            and source["buildFingerprint"] == device["buildFingerprint"]
            and source["processAbi"] in device["deviceAbis"]
            and source["processAbi"] in ("arm64-v8a", "x86_64")
            and all(text(source[key], 256) for key in ("release", "manufacturer", "model"))
            and integer(source["fixtureVersionCode"], 1), "Fixture environment does not match device")
    process = obj(report["process"], "pid startTicks", "process identity")
    require(integer(process["pid"], 1, 2**31 - 1) and integer(process["startTicks"], 1),
            "Invalid process identity")
    settings = obj(report["settings"], "batches perPathPerBatch eventBudget execution", "workload settings")
    for key, bound in (("batches", 120), ("perPathPerBatch", 512), ("eventBudget", 1_048_576)):
        require(integer(settings[key], 1, bound) and settings[key] == config[key], "Fixture changed workload")
    require(settings["execution"] == ("visible-frame-workload" if config["frames"] else "headless-worker"),
            "Fixture changed execution lane")
    target = obj(report["expected"], "paths perPath batchesCompleted preWindowPerPath postWindowPerPath",
                 "known allocations")
    expected = settings["batches"] * settings["perPathPerBatch"]
    require(target["paths"] == list(PATHS) and integer(target["perPath"], expected, expected)
            and integer(target["batchesCompleted"], settings["batches"], settings["batches"])
            and integer(target["preWindowPerPath"], 16, 16)
            and integer(target["postWindowPerPath"], 16, 16), "Wrong allocation denominator or controls")
    window = obj(report["window"], "kind startElapsedNs endElapsedNs gcRequestsAfterWork", "measured window")
    require(window["kind"] == "allocation-workload"
            and integer(window["startElapsedNs"], 1) and integer(window["endElapsedNs"], 1)
            and window["endElapsedNs"] > window["startElapsedNs"]
            and integer(window["gcRequestsAfterWork"], 3, 3), "Invalid workload or GC request window")
    for key in ("attachElapsedNs", "stopElapsedNs"):
        if key not in window or window[key] is None:
            require(mode == "off", "Enabled mode lacks a recorder boundary")
        else:
            require(integer(window[key], 1), "Invalid recorder boundary")
    if mode != "off":
        require(window["attachElapsedNs"] <= window["startElapsedNs"] < window["endElapsedNs"] <= window["stopElapsedNs"],
                "Recorder does not bound measured workload")
    health = obj(report["health"], "sameProcess mainThreadResponsive postStopWorkloadPassed recorderStopped",
                 "post-stop health")
    require(all(type(health[key]) is bool for key in (
        "sameProcess", "mainThreadResponsive", "postStopWorkloadPassed", "recorderStopped")),
        "Invalid health flags")

    measurement = obj(report["measurements"], "allocationWallNs allocationCpuMs memoryBefore memoryAfterWork "
                      "memoryAfterCollection memoryAfterStop collectionWallMs collectionCpuMs frames", "measurements")
    require(all(integer(measurement[key]) for key in (
        "allocationWallNs", "allocationCpuMs", "collectionWallMs", "collectionCpuMs")),
        "Invalid timing observation")
    require(measurement["allocationWallNs"] == window["endElapsedNs"] - window["startElapsedNs"],
            "Timing does not match workload boundaries")
    for phase in ("memoryBefore", "memoryAfterWork", "memoryAfterCollection", "memoryAfterStop"):
        row = obj(measurement[phase], "pssKiB rssKiB", "memory sample")
        require(all(row[key] is None or integer(row[key], 1) for key in ("pssKiB", "rssKiB")),
                "Invalid memory observation")
    frames = measurement["frames"]
    if frames is not None:
        require(config["frames"], "Headless run cannot claim visible frame measurements")
        obj(frames, "source observed droppedCallbacks overBudget p50Ns p95Ns maxNs", "frame timing")
        require(frames["source"] == "android.window.FrameMetrics.TOTAL_DURATION"
                and integer(frames["observed"], 1, 512)
                and all(integer(frames[key]) for key in ("droppedCallbacks", "overBudget"))
                and all(integer(frames[key], 1) for key in ("p50Ns", "p95Ns", "maxNs"))
                and frames["p50Ns"] <= frames["p95Ns"] <= frames["maxNs"], "Invalid frame timing")
    validate_native(report["native"], mode)
    require(mode == "off" or sum(report["native"]["recorded"]) <= config["eventBudget"],
            "Recorded callbacks exceed selected event budget")
    require(mode == "off" or report["native"]["stoppedCleanly"] == health["recorderStopped"],
            "Native and Java stop evidence conflicts")
    return report


def run_schedule(rounds):
    return [(i + 1, MODES[(i + j) % len(MODES)]) for i in range(rounds) for j in range(len(MODES))]


def describe(values):
    return {"raw": values, "observedRounds": sum(v is not None for v in values),
            "median": statistics.median(values) if all(v is not None for v in values) else None}


def coverage(rows):
    expected = rows[0]["expected"]["perPath"]
    native = [row["native"] for row in rows]
    if native[0] is None:
        return {"classification": "recorder-off", "paths": None, "gc": None, "objectFree": None}
    paths = {path: {
        "expectedEachRound": expected,
        **{key: [run[key][i] for run in native] for key in VECTORS},
        "firstStack": [run["firstStack"][i] for run in native],
        "knownMissingCallbacks": [max(0, expected - run["observed"][i]) for run in native],
        "unexpectedExtraCallbacks": [max(0, run["observed"][i] - expected) for run in native],
    } for i, path in enumerate(PATHS)}
    count_exact = all(all(value == expected for value in row["recorded"])
                      and not any(row["budgetDropped"]) for row in paths.values())
    stack_requested = rows[0]["mode"] == "stacks-tags"
    stack_exact = stack_requested and all(
        all(value == expected for value in row["stackCaptured"])
        and not any(row["stackErrors"]) and not any(row["stackDepthLimited"])
        for row in paths.values())
    tags_exact = stack_requested and all(
        all(value == expected for value in row["tagsApplied"])
        and not any(row["tagErrors"]) for row in paths.values())
    free_observed = stack_requested and all(
        run["objectFreeEvents"] and any(run["freeObserved"]) for run in native)
    gc = [{"enabled": run["gcEvents"], "starts": run["gcStarts"], "finishes": run["gcFinishes"],
           "requestedAfterWork": report["window"]["gcRequestsAfterWork"]}
          for run, report in zip(native, rows)]
    gc_observed = all(run["enabled"] and run["starts"] > 0 and run["finishes"] > 0 for run in gc)
    return {
        "classification": "partial-experimental-recording",
        "paths": paths,
        "reentrantSkippedAcrossAllClasses": [run.get("reentrantSkipped") for run in native],
        "knownFixtureAllocationCountsMatchEveryRound": count_exact,
        "boundedStacksCoverKnownFixtureEveryRound": stack_exact if stack_requested else None,
        "tagsCoverKnownFixtureEveryRound": tags_exact if stack_requested else None,
        "objectFreeObservedEveryRound": free_observed if stack_requested else None,
        "objectFree": [{"enabled": r["objectFreeEvents"], "observedTaggedObjects": sum(r["freeObserved"])}
                       for r in native],
        "gc": gc,
        "gcObservedEveryRound": gc_observed,
    }


def summarize(reports, config, device, apk_digest):
    groups = {}
    for mode in MODES:
        rows = [row for row in reports if row["mode"] == mode]
        by_mode = [row["measurements"] for row in rows]
        performance = {}
        for key in ("allocationWallNs", "allocationCpuMs", "collectionWallMs", "collectionCpuMs"):
            performance[key] = describe([run[key] for run in by_mode])
        for key in ("pssKiB", "rssKiB"):
            for phase in ("memoryBefore", "memoryAfterWork", "memoryAfterCollection", "memoryAfterStop"):
                performance[phase + "." + key] = describe([run[phase][key] for run in by_mode])
            for phase in ("memoryAfterWork", "memoryAfterCollection", "memoryAfterStop"):
                performance[phase + ".deltaFromBefore." + key] = describe([
                    None if run[phase][key] is None or run["memoryBefore"][key] is None
                    else run[phase][key] - run["memoryBefore"][key] for run in by_mode])
        for key in ("p50Ns", "p95Ns", "maxNs", "observed", "droppedCallbacks", "overBudget"):
            performance["frames." + key] = describe([
                None if run["frames"] is None else run["frames"][key] for run in by_mode])
        groups[mode] = {"rounds": len(rows), "coverage": coverage(rows), "performance": performance,
                        "healthByRound": [row["health"] for row in rows]}
    all_healthy = all(all(row["health"][key] for key in (
        "sameProcess", "mainThreadResponsive", "postStopWorkloadPassed", "recorderStopped"))
                      for row in reports)
    return {
        "format": "aps-memory-jvmti-experiment-summary", "schemaVersion": 1,
        "classification": "partial-experimental-recording",
        "device": device, "processAbi": reports[0]["device"]["processAbi"], "apkSha256": apk_digest,
        "settings": config, "allRunsStoppedAndHealthy": all_healthy, "modes": groups,
        "limitations": [
            "Known allocation denominators are only the fixture's four controlled paths within one test window.",
            "A count match does not prove complete JVM coverage or startup capture; no global Full mode is enabled.",
            "Budget drops are measured; other missing callbacks are gaps against the controlled denominator, not a source-wide loss estimate.",
            "ObjectFree counts only GC-observed disposal of tagged objects, not all frees or proof of survival.",
            "GC requests and GC start/finish callbacks are separate; a boundary may split a collection.",
            "Timing and deltas are descriptive only; frame or memory measurements that were not observed are null.",
            "Raw collector files are local fixture evidence, not signed telemetry or remote-device attestation.",
        ],
    }


def validate_config(config):
    obj(config, "rounds batches perPathPerBatch eventBudget frames", "config")
    require(integer(config["rounds"], 3, 12) and integer(config["batches"], 1, 120)
            and integer(config["perPathPerBatch"], 1, 512)
            and integer(config["eventBudget"], 1, 1_048_576)
            and type(config["frames"]) is bool, "Invalid experiment bounds")


def validate_device(device):
    obj(device, "serial bootId api buildFingerprint deviceAbis", "device")
    require(isinstance(device["serial"], str) and SERIAL.fullmatch(device["serial"])
            and isinstance(device["bootId"], str) and BOOT_ID.fullmatch(device["bootId"])
            and device["bootId"] != "00000000-0000-0000-0000-000000000000"
            and integer(device["api"], 28, 10_000) and text(device["buildFingerprint"], 256)
            and isinstance(device["deviceAbis"], list) and 0 < len(device["deviceAbis"]) <= 8
            and all(text(abi, 32) for abi in device["deviceAbis"]), "Invalid device identity")


def read_manifest(directory):
    manifest = decode(read_bytes(directory / "manifest.json"), CAPTURE_LIMIT)
    obj(manifest, "format schemaVersion settings device apkSha256 runs", "manifest")
    require(manifest["format"] == "aps-memory-jvmti-host-receipt"
            and integer(manifest["schemaVersion"], 1, 1), "Unsupported host receipt")
    config, device = manifest["settings"], manifest["device"]
    validate_config(config)
    validate_device(device)
    require(isinstance(manifest["apkSha256"], str) and HEX64.fullmatch(manifest["apkSha256"]),
            "Missing verified APK digest")
    schedule = run_schedule(config["rounds"])
    require(isinstance(manifest["runs"], list) and len(manifest["runs"]) == len(schedule),
            "Incomplete schedule")
    identities, nonces, prior_end = set(), set(), 0
    reports = []
    for (round_no, mode), run in zip(schedule, manifest["runs"]):
        obj(run, "round mode nonce stdoutSha256 reportSha256", "run receipt")
        require(integer(run["round"], round_no, round_no) and run["mode"] == mode
                and isinstance(run["nonce"], str) and HEX32.fullmatch(run["nonce"])
                and run["nonce"] not in nonces, "Run ordering or nonce changed")
        nonces.add(run["nonce"])
        disk_prefix = f"{round_no:02}-{mode}"
        raw = read_bytes(directory / (disk_prefix + ".stdout"))
        payload = read_bytes(directory / (disk_prefix + ".json"), REPORT_LIMIT)
        require(digest(raw) == run["stdoutSha256"] and digest(payload) == run["reportSha256"]
                and instrument_report(raw) == payload, "Frozen receipt digest mismatch")
        report = validate_report(decode(payload), run, config, device)
        identity = (report["process"]["pid"], report["process"]["startTicks"])
        require(identity not in identities, "Fixture process generation reused")
        identities.add(identity)
        require(report["window"]["startElapsedNs"] > prior_end, "Run windows overlap or were reordered")
        prior_end = report["window"]["endElapsedNs"]
        if reports:
            require(report["device"] == reports[0]["device"], "Fixture ABI or build changed")
        reports.append(report)
    return summarize(reports, config, device, manifest["apkSha256"])


def write_json(path, value):
    with path.open("x", encoding="utf-8") as output:
        json.dump(value, output, ensure_ascii=True, indent=2)
        output.write("\n")


def write_binary(path, value):
    with path.open("xb") as output:
        output.write(value)


def bounded_adb(argv, timeout, limit):
    """Consume bounded bytes from both host ADB pipes; never log raw failures."""
    end = time.monotonic() + timeout
    with subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE) as child:
        try:
            data = {}
            streams = ((child.stdout, limit), (child.stderr, CAPTURE_LIMIT))
            with selectors.DefaultSelector() as selector:
                for pipe, cap in streams:
                    selector.register(pipe, selectors.EVENT_READ, (cap, bytearray()))
                while selector.get_map():
                    remaining = end - time.monotonic()
                    if remaining <= 0:
                        raise ValueError("ADB operation timed out; fixture state is unverified")
                    for key, _ in selector.select(remaining):
                        cap, buf = key.data
                        chunk = os.read(key.fd, min(16384, cap + 1 - len(buf)))
                        if not chunk:
                            data[key.fileobj] = bytes(buf)
                            selector.unregister(key.fileobj)
                            continue
                        buf.extend(chunk)
                        require(len(buf) <= cap, "ADB returned an oversized result")
            require(child.wait(timeout=max(0.0, end - time.monotonic())) == 0,
                    "ADB operation failed; check the fixture and target")
            return data[child.stdout]
        finally:
            # Only terminate the local command we launched. A timed-out
            # instrumentation might still be running; do not kill device apps.
            if child.poll() is None:
                child.kill()


def execute(serial, apk, directory, config):
    require(isinstance(serial, str) and SERIAL.fullmatch(serial), "Invalid ADB serial")
    validate_config(config)
    require(apk.is_file() and apk.stat().st_size <= 64 * 1024 * 1024,
            "Select a bounded local fixture APK")
    adb = shutil.which("adb")
    require(adb is not None, "adb was not found on PATH")
    with apk.open("rb") as file:
        local_digest = hashlib.file_digest(file, "sha256").hexdigest()

    def call(args, timeout=15, limit=CAPTURE_LIMIT):
        return bounded_adb([adb, "-s", serial, *args], timeout, limit)

    def line(*args):
        value = call(["shell", *args], limit=4096).decode("utf-8").strip()
        require("\n" not in value and "\r" not in value, "Unexpected multiline device identity")
        return value

    def apk_identity():
        response = line("pm", "path", "--user", "0", PACKAGE)
        require(response.startswith("package:"), "Install only the standalone APS fixture before the experiment")
        path = response.removeprefix("package:")
        require(APK_PATH.fullmatch(path) and ".." not in Path(path).parts,
                "Unexpected installed APK path (split APK unsupported)")
        observed = line("sha256sum", path).split()
        require(observed == [local_digest, path], "Installed fixture differs from the selected APK")
        return observed[0]

    def identify():
        value = {
            "serial": serial, "bootId": line("cat", "/proc/sys/kernel/random/boot_id"),
            "api": int(line("getprop", "ro.build.version.sdk")),
            "buildFingerprint": line("getprop", "ro.build.fingerprint"),
            "deviceAbis": line("getprop", "ro.product.cpu.abilist").split(","),
        }
        validate_device(value)
        return value

    device = identify()
    require(apk_identity() == local_digest, "Cannot verify installed fixture")
    directory.mkdir(mode=0o700)
    manifest = {"format": "aps-memory-jvmti-host-receipt", "schemaVersion": 1,
                "settings": config, "device": device, "apkSha256": local_digest, "runs": []}
    identities = set()
    for round_no, mode in run_schedule(config["rounds"]):
        require(identify() == device and apk_identity() == local_digest,
                "Device boot/build or APK changed before the run")
        nonce = secrets.token_hex(16)
        argv = ["shell", "am", "instrument", "--user", "0", "-w", "-r",
                "-e", "mode", mode, "-e", "batches", str(config["batches"]),
                "-e", "perBatch", str(config["perPathPerBatch"]),
                "-e", "budget", str(config["eventBudget"]), "-e", "runNonce", nonce]
        if config["frames"]:
            argv += ["-e", "frames", "true"]
        stdout = call([*argv, COMPONENT], timeout=90)
        prefix = directory / f"{round_no:02}-{mode}"
        write_binary(prefix.with_suffix(".stdout"), stdout)
        payload = instrument_report(stdout)
        report_file = call(["exec-out", "run-as", PACKAGE, "cat",
                            "files/aps-jvmti-experiment.json"], limit=REPORT_LIMIT)
        require(report_file == payload, "Private receipt differs from the current instrumentation result")
        require(identify() == device and apk_identity() == local_digest,
                "Device boot/build or APK changed during the run")
        run = {"round": round_no, "mode": mode, "nonce": nonce,
               "stdoutSha256": digest(stdout), "reportSha256": digest(payload)}
        report = validate_report(decode(payload), run, config, device)
        identity = (report["process"]["pid"], report["process"]["startTicks"])
        require(identity not in identities, "Fixture process generation reused")
        identities.add(identity)
        write_binary(prefix.with_suffix(".json"), payload)
        manifest["runs"].append(run)
        print(f"Round {round_no}: {mode} frozen", file=sys.stderr)
    write_json(directory / "manifest.json", manifest)
    summary = read_manifest(directory)
    write_json(directory / "summary.json", summary)
    return summary


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--verify", type=Path, help="Recompute summary from an existing local run directory")
    parser.add_argument("--serial")
    parser.add_argument("--apk", type=Path)
    parser.add_argument("--out", type=Path, help="New private directory; existing files are never overwritten")
    parser.add_argument("--rounds", type=int)
    parser.add_argument("--batches", type=int)
    parser.add_argument("--per-batch", type=int)
    parser.add_argument("--budget", type=int)
    parser.add_argument("--frames", action="store_true", help="Opt in to a visible fixture workload on an already unlocked device")
    args = parser.parse_args(argv)
    try:
        if args.verify:
            require(not args.frames and all(value is None for value in (
                args.serial, args.apk, args.out, args.rounds, args.batches, args.per_batch, args.budget)),
                "--verify accepts only a local evidence directory")
            summary = read_manifest(args.verify)
        else:
            require(args.serial and args.apk and args.out, "Select --serial, --apk and a new --out directory")
            config = {"rounds": args.rounds if args.rounds is not None else 3,
                      "batches": args.batches if args.batches is not None else 40,
                      "perPathPerBatch": args.per_batch if args.per_batch is not None else 128,
                      "eventBudget": args.budget if args.budget is not None else 1_048_576,
                      "frames": args.frames}
            summary = execute(args.serial, args.apk, args.out, config)
        print(json.dumps(summary, ensure_ascii=True, indent=2))
        return 0 if summary["allRunsStoppedAndHealthy"] else 1
    except (ValueError, OSError, subprocess.TimeoutExpired, RecursionError) as error:
        print(f"APS JVMTI experiment: {error}", file=sys.stderr)
        return 1
    except KeyboardInterrupt:
        print("APS JVMTI experiment interrupted; no completed summary will be promoted on partial collection.",
              file=sys.stderr)
        return 130


if __name__ == "__main__":
    raise SystemExit(main())
