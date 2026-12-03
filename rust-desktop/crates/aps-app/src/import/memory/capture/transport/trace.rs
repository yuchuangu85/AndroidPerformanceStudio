//! Process-bound heapprofd recording owned by one detached-session key. Never
//! uses root, a global tracing stop, application restart or numeric PID kills.
use super::*;
use aps_contracts::SourceDigest;
use aps_perfetto::{
    heap_profile::HeapProfileKind,
    recording::{RecordingRequest, RecordingResult, record_bounded_checked},
};

pub(in crate::import::memory) struct CapturedTrace {
    pub path: PathBuf,
    pub target: HeapCaptureTarget,
    pub boot_id: String,
    pub start_ticks: u64,
    pub sdk: u32,
    pub abi: Option<aps_perfetto::native_symbols::ElfAbi>,
    /// Bounds method attribution to an exact APK mapping from this captured
    /// process, not a similarly named split or a package path guessed later.
    pub art_apks: Option<Vec<(String, SourceDigest)>>,
    // Keep the private trace alive through queries, exports and page changes.
    // Dropping a cancelled/stale result removes only its owned local files.
    _recording: RecordingResult,
}

fn heap_config(pid: u32, kind: HeapProfileKind) -> String {
    let heaps = match kind {
        HeapProfileKind::Native => "",
        HeapProfileKind::Art => "heaps: \"com.android.art\"",
    };
    format!(
        "{IMPACT_CONFIG}\n\
         data_sources {{ config {{ name: \"android.heapprofd\" target_buffer: 0 \
         heapprofd_config {{ sampling_interval_bytes: 4096 pid: {pid} {heaps} \
         continuous_dump_config {{ dump_interval_ms: 1000 }} }} }} }}\n"
    )
}

pub(in crate::import::memory) fn capture_trace(
    target: &HeapCaptureTarget,
    root: &Path,
    kind: HeapProfileKind,
    cancel: &CancellationToken,
) -> Result<CapturedTrace, String> {
    capture_profile(target, root, Some(kind), cancel)
}

pub(in crate::import::memory) fn capture_impact_trace(
    target: &HeapCaptureTarget,
    root: &Path,
    cancel: &CancellationToken,
) -> Result<CapturedTrace, String> {
    capture_profile(target, root, None, cancel)
}

fn capture_profile(
    target: &HeapCaptureTarget,
    root: &Path,
    kind: Option<HeapProfileKind>,
    cancel: &CancellationToken,
) -> Result<CapturedTrace, String> {
    validate_target(target, root)?;
    check_cancelled(cancel)?;
    let location = AdbLocator::new().locate(None).map_err(|e| e.to_string())?;
    let executable = location.executable.clone();
    let executor = AndroidExecutor {
        client: AdbClient::new(location).with_timeout(COMMAND_TIMEOUT),
    };
    verify_descriptor(target, &executor.target_snapshot(&target.serial, cancel)?)?;
    let identity = read_identity(&executor, &executable, target, cancel)?;
    let sdk = run_checked(
        &executor,
        &request(&executable, &target.serial, COMMAND_TIMEOUT).args([
            "shell",
            "getprop",
            "ro.build.version.sdk",
        ]),
        cancel,
        "Read heapprofd API level",
    )?;
    let sdk = String::from_utf8_lossy(&sdk.stdout)
        .trim()
        .parse::<u32>()
        .unwrap_or(0);
    let minimum = match kind {
        Some(HeapProfileKind::Art) => 31,
        Some(HeapProfileKind::Native) => 29,
        None => 28,
    };
    if sdk < minimum {
        return Err(format!(
            "This heap profiling mode requires Android API {minimum} or newer."
        ));
    }
    let config = kind.map_or_else(
        || IMPACT_CONFIG.to_owned(),
        |kind| heap_config(target.pid, kind),
    );
    let read_abi = || {
        let executable_path = format!("/proc/{}/exe", target.pid);
        let mut command = request(&executable, &target.serial, COMMAND_TIMEOUT).args([
            "exec-out",
            "head",
            "-c",
            "20",
            &executable_path,
        ]);
        command.stdout_limit = 20;
        let bytes = run_checked(&executor, &command, cancel, "Read target ELF header")
            .or_else(|_| {
                // The direct read may be denied for a debuggable target. Do not
                // substitute the device architecture or a package ABI hint.
                let mut command = request(&executable, &target.serial, COMMAND_TIMEOUT).args([
                    "exec-out",
                    "run-as",
                    &target.package_name,
                    "head",
                    "-c",
                    "20",
                    &executable_path,
                ]);
                command.stdout_limit = 20;
                run_checked(
                    &executor,
                    &command,
                    cancel,
                    "Read target ELF header as the debug package",
                )
            })
            .ok()?;
        aps_perfetto::native_symbols::ElfAbi::from_elf_header(&bytes.stdout)
    };
    let abi = (kind == Some(HeapProfileKind::Native))
        .then(read_abi)
        .flatten();
    let read_art_build = || {
        let probe = diagnosis::DiagnosisProbe::open(target.clone(), root, cancel).ok()?;
        let observed = probe.process();
        if observed.boot_id != identity.boot_id || observed.start_ticks != identity.start_ticks {
            return None;
        }
        probe.observed_apks(cancel).ok()
    };
    let art_before = (kind == Some(HeapProfileKind::Art))
        .then(read_art_build)
        .flatten();
    let mut recheck = || verify_identity(&executor, &executable, target, &identity, cancel);
    let recording = record_bounded_checked(
        &RecordingRequest {
            adb_executable: &executable,
            serial: &target.serial,
            output_root: root,
            config_body: &config,
            duration: Duration::from_secs(10),
        },
        cancel,
        &mut recheck,
    )
    .map_err(|e| {
        if kind.is_none() { return e.to_string(); }
        format!(
            "{e} Heap profiling requires a debuggable/profileable target and shell profiling permission; no root or permission changes were attempted."
        )
    })?;
    // Transport completion alone is not authority to attribute data to a PID
    // which was reused, or to publish after device/target cancellation.
    verify_identity(&executor, &executable, target, &identity, cancel)?;
    let abi = abi.filter(|value| Some(*value) == read_abi());
    let art_apks = art_before.filter(|before| read_art_build().as_ref() == Some(before));
    check_cancelled(cancel)?;
    Ok(CapturedTrace {
        path: recording.paths.local_trace.clone(),
        target: target.clone(),
        boot_id: identity.boot_id,
        start_ticks: identity.start_ticks,
        sdk,
        abi,
        art_apks,
        _recording: recording,
    })
}

// Named tracepoints may be unavailable on a particular Android kernel. Query
// results, not the presence of a config entry, expose observed coverage.
const IMPACT_CONFIG: &str = r#"
buffers { size_kb: 16384 fill_policy: RING_BUFFER }
data_sources { config { name: "linux.process_stats" process_stats_config {
  scan_all_processes_on_start: true
} } }
data_sources { config { name: "linux.ftrace" ftrace_config {
  atrace_categories: "dalvik"
  ftrace_events: "sched/sched_switch"
  ftrace_events: "sched/sched_waking"
  ftrace_events: "sched/sched_blocked_reason"
  ftrace_events: "vmscan/mm_vmscan_direct_reclaim_begin"
  ftrace_events: "vmscan/mm_vmscan_direct_reclaim_end"
  ftrace_events: "vmscan/mm_vmscan_kswapd_wake"
  ftrace_events: "vmscan/mm_vmscan_kswapd_sleep"
  ftrace_events: "exceptions/page_fault_user"
  ftrace_events: "filemap/mm_filemap_fault"
  ftrace_events: "block/block_rq_issue"
  ftrace_events: "block/block_rq_complete"
} } }
data_sources { config { name: "android.surfaceflinger.frametimeline" } }
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_config_is_pid_scoped_and_leaves_bounds_to_the_owned_recorder() {
        let config = heap_config(42, HeapProfileKind::Native);
        assert!(config.contains("name: \"android.heapprofd\""));
        assert!(config.contains("sampling_interval_bytes: 4096 pid: 42"));
        assert!(config.contains("continuous_dump_config { dump_interval_ms: 1000 }"));
        assert!(!config.contains("com.android.art"));
        assert!(!config.contains("process_cmdline"));
        assert!(!config.contains("duration_ms"));
        assert!(!config.contains("max_file_size_bytes"));
        assert!(config.contains("sched/sched_switch"));
        assert!(config.contains("atrace_categories: \"dalvik\""));
        assert!(config.contains("android.surfaceflinger.frametimeline"));
    }

    #[test]
    fn art_config_selects_only_the_platform_art_sampling_heap() {
        let config = heap_config(314, HeapProfileKind::Art);
        assert!(config.contains("pid: 314 heaps: \"com.android.art\""));
        assert!(config.contains("continuous_dump_config { dump_interval_ms: 1000 }"));
        assert!(!config.contains("process_cmdline"));
        assert!(!config.contains("all_heaps"));
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
#[ignore = "requires APS_TEST_MEMORY_FIXTURE_SERIAL/PID for the explicitly installed diagnostic fixture"]
fn record_real_memory_impact_trace() {
    let serial = std::env::var("APS_TEST_MEMORY_FIXTURE_SERIAL").unwrap();
    let pid = std::env::var("APS_TEST_MEMORY_FIXTURE_PID")
        .unwrap()
        .parse()
        .unwrap();
    let process = "com.aps.diagnosticfixture";
    let target = HeapCaptureTarget {
        serial,
        pid,
        process_name: process.into(),
        package_name: process.into(),
    };
    let cancel = CancellationToken::new();
    let root = TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let captured = capture_impact_trace(&target, root.path(), &cancel).unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let tool = aps_perfetto::TraceProcessor::from_repository(&repo, &cancel).unwrap();
    let session = aps_perfetto::TraceSession::open(tool, &captured.path, &cancel).unwrap();
    let targets = session
        .memory_impact_targets_for_pid(Some(pid), &cancel)
        .unwrap();
    let upid = targets
        .targets
        .iter()
        .find(|row| row.pid == pid)
        .unwrap_or_else(|| panic!("selected PID not in trace: {targets:?}"))
        .upid;
    let report = session
        .memory_impact(upid, targets.start_ns, targets.end_ns, &cancel)
        .unwrap();
    assert!(
        report
            .signals
            .iter()
            .any(|signal| !signal.events.is_empty())
    );
    for signal in &report.signals {
        println!(
            "{:?}: {:?}, {} events",
            signal.kind,
            signal.coverage,
            signal.events.len()
        );
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
#[ignore = "requires the authorized memory usage fixture in its native scenario, before allocation"]
fn record_real_native_sampled_allocation_rate() {
    let serial = std::env::var("APS_TEST_USAGE_SERIAL").unwrap();
    let pid = std::env::var("APS_TEST_USAGE_PID")
        .unwrap()
        .parse()
        .unwrap();
    let process = "com.aps.memoryusagefixture";
    let target = HeapCaptureTarget {
        serial,
        pid,
        process_name: process.into(),
        package_name: process.into(),
    };
    let cancel = CancellationToken::new();
    let root = TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let trace = capture_trace(&target, root.path(), HeapProfileKind::Native, &cancel).unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let tool = aps_perfetto::TraceProcessor::from_repository(&repo, &cancel).unwrap();
    let session = aps_perfetto::TraceSession::open(tool, &trace.path, &cancel).unwrap();
    let targets = session
        .memory_impact_targets_for_pid(Some(pid), &cancel)
        .unwrap();
    assert_eq!(targets.targets.len(), 1, "{targets:?}");
    let mut window = session.heap_profile_window(&cancel).unwrap().unwrap();
    // As in the diagnosis view's default, keep the terminal trace observation.
    window.end_ns = window.end_ns.saturating_add(1);
    let rates = session
        .heap_allocation_rates(targets.targets[0].upid, window, &cancel)
        .unwrap();
    assert!(!rates.detected_loss, "{rates:?}");
    if !rates
        .rows
        .iter()
        .any(|rate| rate.heap_name == "libc.malloc")
    {
        let page = session
            .heap_profile(HeapProfileKind::Native, Some(pid), 0, 5, &cancel)
            .unwrap();
        panic!("No libc.malloc allocation rate: {rates:?}, window {window:?}, samples {page:?}");
    }
    for rate in rates.rows {
        println!(
            "{}: {:.2} KiB/s over {:.2} s (sampled)",
            rate.heap_name,
            rate.bytes_per_second() / 1024.0,
            (rate.last_observation_ns - rate.first_observation_ns) as f64 / 1e9
        );
    }
}
