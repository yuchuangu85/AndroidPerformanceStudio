//! Bounded, read-only observations of the strongly verified selected process.
//! Raw text stays in memory; the coordinator owns artifact persistence.
use super::{diagnosis::DiagnosisProbe, *};
use aps_memory::diagnosis::DiagnosisProcess;
use std::collections::BTreeSet;

pub(in crate::import::memory) const MEMINFO: &str = "meminfo";
pub(in crate::import::memory) const STATUS: &str = "proc_status";
pub(in crate::import::memory) const MAPS: &str = "proc_maps";
pub(in crate::import::memory) const SMAPS: &str = "proc_smaps";
pub(in crate::import::memory) const TASKS: &str = "task_inventory";
const MAX_THREADS: usize = 128;
const MAX_ARTIFACT_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 12 * 1024 * 1024;
const INVENTORY_BYTES: usize = 4096;
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub(in crate::import::memory) struct RawProcessObservations {
    pub process: DiagnosisProcess,
    /// Monotonic elapsed milliseconds from the beginning of this capture.
    pub started_ms: u64,
    pub ended_ms: u64,
    pub artifacts: Vec<RawProcessArtifact>,
}

#[derive(Debug)]
pub(in crate::import::memory) struct RawProcessArtifact {
    pub source: String,
    pub started_ms: u64,
    pub ended_ms: u64,
    pub result: Result<String, ProcessObservationError>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::import::memory) enum ProcessObservationErrorKind {
    PermissionDenied,
    Unavailable,
    OutputLimit,
    InvalidResponse,
    Timeout,
    CommandFailed,
}

#[derive(Debug)]
pub(in crate::import::memory) struct ProcessObservationError {
    pub kind: ProcessObservationErrorKind,
    pub message: String,
}

#[derive(Clone, Copy)]
enum Source {
    Meminfo,
    Status,
    Maps,
    Smaps,
    Tasks,
    ThreadComm(u32),
    ThreadStatus(u32),
}

impl Source {
    fn key(self) -> String {
        match self {
            Self::Meminfo => MEMINFO.into(),
            Self::Status => STATUS.into(),
            Self::Maps => MAPS.into(),
            Self::Smaps => SMAPS.into(),
            Self::Tasks => TASKS.into(),
            Self::ThreadComm(tid) => format!("task_{tid}_comm"),
            Self::ThreadStatus(tid) => format!("task_{tid}_status"),
        }
    }

    fn request(self, executable: &Path, target: &HeapCaptureTarget) -> ProcessRequest {
        let pid = target.pid;
        let mut req = request(executable, &target.serial, COMMAND_TIMEOUT);
        req.stdout_limit = match self {
            Self::Meminfo | Self::Maps | Self::Smaps => MAX_ARTIFACT_BYTES,
            Self::Tasks => INVENTORY_BYTES,
            _ => OUTPUT_LIMIT,
        };
        match self {
            Self::Meminfo => req.args(["shell", "dumpsys", "meminfo", "-a", &pid.to_string()]),
            Self::Tasks => req.args(["shell", "ls", "-1", &format!("/proc/{pid}/task")]),
            other => {
                let path = match other {
                    Self::Status => format!("/proc/{pid}/status"),
                    Self::Maps => format!("/proc/{pid}/maps"),
                    Self::Smaps => format!("/proc/{pid}/smaps"),
                    Self::ThreadComm(tid) => format!("/proc/{pid}/task/{tid}/comm"),
                    Self::ThreadStatus(tid) => format!("/proc/{pid}/task/{tid}/status"),
                    _ => unreachable!(),
                };
                req.args(["shell", "cat", &path])
            }
        }
    }
}

fn validate_thread_response(expected_tid: u32, text: &str) -> Result<(), ProcessObservationError> {
    let pid = text
        .lines()
        .find_map(|line| line.strip_prefix("Pid:").map(str::trim))
        .ok_or_else(|| {
            observation_error(
                ProcessObservationErrorKind::InvalidResponse,
                "Thread response is missing Pid",
            )
        })?
        .parse::<u32>()
        .map_err(|_| {
            observation_error(
                ProcessObservationErrorKind::InvalidResponse,
                "Thread response has invalid Pid",
            )
        })?;
    if pid != expected_tid {
        return Err(observation_error(
            ProcessObservationErrorKind::InvalidResponse,
            "Thread response belongs to a different TID",
        ));
    }
    Ok(())
}

pub(in crate::import::memory) fn capture_process_observations(
    probe: &DiagnosisProbe,
    cancel: &CancellationToken,
) -> Result<RawProcessObservations, String> {
    capture_with(
        probe.executor(),
        probe.executable(),
        probe.target(),
        probe.process(),
        cancel,
        || probe.verify(cancel),
    )
}

fn capture_with(
    executor: &impl HeapExecutor,
    executable: &Path,
    target: &HeapCaptureTarget,
    process: DiagnosisProcess,
    cancel: &CancellationToken,
    verify: impl Fn() -> Result<(), String>,
) -> Result<RawProcessObservations, String> {
    let start = Instant::now();
    verify()?;
    let mut artifacts = Vec::new();
    let mut total = 0;
    let mut sources = vec![
        Source::Meminfo,
        Source::Status,
        Source::Maps,
        Source::Smaps,
        Source::Tasks,
    ];
    let mut index = 0;
    while index < sources.len() {
        check_cancelled(cancel)?;
        verify()?;
        let source = sources[index];
        let started_ms = elapsed_ms(start);
        let mut req = source.request(executable, target);
        let remaining = CAPTURE_TIMEOUT.saturating_sub(start.elapsed());
        let mut result = if remaining.is_zero() {
            Err(observation_error(
                ProcessObservationErrorKind::Timeout,
                "Process observation time budget exhausted",
            ))
        } else if total >= MAX_TOTAL_BYTES {
            Err(observation_error(
                ProcessObservationErrorKind::OutputLimit,
                "Process observation byte budget exhausted",
            ))
        } else {
            req.timeout = req.timeout.min(remaining);
            req.stdout_limit = req.stdout_limit.min(MAX_TOTAL_BYTES - total);
            run_checked(executor, &req, cancel, "Read selected process observation")
                .map_err(classify_error)
                .and_then(|output| {
                    // Also validate the boundary for injectable executors.
                    if output.stdout.len() > req.stdout_limit
                        || output.stderr.len() > req.stderr_limit
                    {
                        return Err(observation_error(
                            ProcessObservationErrorKind::OutputLimit,
                            "Process observation output limit exceeded",
                        ));
                    }
                    total += output.stdout.len();
                    if matches!(source, Source::Meminfo) && reports_command_error(&output.stdout) {
                        return Err(classify_error(sanitized_diagnostic(&output.stdout)));
                    }
                    if let Source::ThreadStatus(expected_tid) = source {
                        let text = std::str::from_utf8(&output.stdout).map_err(|_| {
                            observation_error(
                                ProcessObservationErrorKind::InvalidResponse,
                                "Thread status is not UTF-8",
                            )
                        })?;
                        validate_thread_response(expected_tid, text)?;
                    }
                    String::from_utf8(output.stdout).map_err(|_| {
                        observation_error(
                            ProcessObservationErrorKind::InvalidResponse,
                            "Process observation is not UTF-8",
                        )
                    })
                })
        };
        check_cancelled(cancel)?;
        verify()?;
        if matches!(source, Source::Tasks) {
            if let Ok(text) = &result {
                match parse_tasks(text) {
                    Ok(tids) => {
                        for tid in tids {
                            sources.extend([Source::ThreadComm(tid), Source::ThreadStatus(tid)]);
                        }
                    }
                    Err(error) => result = Err(error),
                }
            }
        }
        artifacts.push(RawProcessArtifact {
            source: source.key(),
            started_ms,
            ended_ms: elapsed_ms(start),
            result,
        });
        index += 1;
    }
    verify()?;
    Ok(RawProcessObservations {
        process,
        started_ms: 0,
        ended_ms: elapsed_ms(start),
        artifacts,
    })
}

fn elapsed_ms(start: Instant) -> u64 {
    start.elapsed().as_millis().min(u64::MAX as u128) as u64
}

fn observation_error(kind: ProcessObservationErrorKind, message: &str) -> ProcessObservationError {
    ProcessObservationError {
        kind,
        message: message.into(),
    }
}

fn classify_error(message: String) -> ProcessObservationError {
    let lower = message.to_ascii_lowercase();
    let kind = if lower.contains("permission denied")
        || lower.contains("operation not permitted")
        || lower.contains("permission denial")
    {
        ProcessObservationErrorKind::PermissionDenied
    } else if lower.contains("limit exceeded") {
        ProcessObservationErrorKind::OutputLimit
    } else if lower.contains("timed out") || lower.contains("output handles did not close") {
        ProcessObservationErrorKind::Timeout
    } else if [
        "no such file",
        "not found",
        "no process",
        "unknown process",
        "can't find",
        "cannot find",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        ProcessObservationErrorKind::Unavailable
    } else {
        ProcessObservationErrorKind::CommandFailed
    };
    ProcessObservationError { kind, message }
}

fn parse_tasks(text: &str) -> Result<Vec<u32>, ProcessObservationError> {
    if text.len() > INVENTORY_BYTES {
        return Err(observation_error(
            ProcessObservationErrorKind::OutputLimit,
            "Thread inventory byte limit exceeded",
        ));
    }
    let mut tids = BTreeSet::new();
    for line in text.lines() {
        if line.is_empty() || !line.bytes().all(|b| b.is_ascii_digit()) || line.starts_with('0') {
            return Err(observation_error(
                ProcessObservationErrorKind::InvalidResponse,
                "Thread inventory contains a non-canonical numeric TID",
            ));
        }
        let tid = line.parse::<u32>().map_err(|_| {
            observation_error(
                ProcessObservationErrorKind::InvalidResponse,
                "Thread inventory TID is out of range",
            )
        })?;
        if !tids.insert(tid) {
            return Err(observation_error(
                ProcessObservationErrorKind::InvalidResponse,
                "Thread inventory contains duplicate TIDs",
            ));
        }
        if tids.len() > MAX_THREADS {
            return Err(observation_error(
                ProcessObservationErrorKind::OutputLimit,
                "Thread inventory exceeds 128 threads; thread details were not captured",
            ));
        }
    }
    if tids.is_empty() {
        return Err(observation_error(
            ProcessObservationErrorKind::Unavailable,
            "Thread inventory is empty",
        ));
    }
    Ok(tids.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn target() -> HeapCaptureTarget {
        HeapCaptureTarget {
            serial: "emulator-5554".into(),
            pid: 123,
            process_name: "com.example.app".into(),
            package_name: "com.example.app".into(),
        }
    }

    fn process() -> DiagnosisProcess {
        DiagnosisProcess {
            serial: target().serial,
            pid: 123,
            process_name: target().process_name,
            package_name: target().package_name,
            boot_id: "01234567-89ab-cdef-0123-456789abcdef".into(),
            start_ticks: 42,
        }
    }

    struct FakeExecutor {
        calls: Cell<usize>,
        oversized: bool,
    }

    impl HeapExecutor for FakeExecutor {
        fn devices(&self, _: &CancellationToken) -> Result<Vec<AdbDevice>, String> {
            panic!("unexpected discovery")
        }
        fn target_snapshot(
            &self,
            _: &str,
            _: &CancellationToken,
        ) -> Result<TargetSnapshot, String> {
            panic!("unexpected discovery")
        }
        fn run(
            &self,
            req: &ProcessRequest,
            _: &CancellationToken,
        ) -> Result<ProcessOutput, ProcessError> {
            self.calls.set(self.calls.get() + 1);
            assert!(req.stdout_limit <= MAX_ARTIFACT_BYTES);
            assert!(req.stderr_limit <= OUTPUT_LIMIT);
            assert!(req.timeout <= COMMAND_TIMEOUT);
            let stdout = if self.oversized {
                vec![b'x'; req.stdout_limit + 1]
            } else if req.arguments.get(3).is_some_and(|s| s == "ls") {
                b"123\n124\n".to_vec()
            } else if req
                .arguments
                .last()
                .is_some_and(|s| s == "/proc/123/task/123/status")
            {
                b"Name:\tmain\nState:\tS (sleeping)\nTgid:\t123\nPid:\t123\n".to_vec()
            } else if req
                .arguments
                .last()
                .is_some_and(|s| s == "/proc/123/task/124/status")
            {
                b"Name:\tworker\nState:\tS (sleeping)\nTgid:\t123\nPid:\t124\n".to_vec()
            } else {
                b"raw\n".to_vec()
            };
            #[cfg(unix)]
            let status = {
                use std::os::unix::process::ExitStatusExt;
                std::process::ExitStatus::from_raw(0)
            };
            #[cfg(windows)]
            let status = {
                use std::os::windows::process::ExitStatusExt;
                std::process::ExitStatus::from_raw(0)
            };
            Ok(ProcessOutput {
                status,
                stdout,
                stderr: Vec::new(),
            })
        }
    }

    #[::core::prelude::v1::test]
    fn thread_response_must_match_requested_tid() {
        assert!(validate_thread_response(42, "Pid:\t42\nTgid:\t40\n").is_ok());
        assert!(validate_thread_response(42, "Pid:\t43\nTgid:\t40\n").is_err());
        assert!(validate_thread_response(42, "Tgid:\t40\n").is_err());
    }

    #[::core::prelude::v1::test]
    fn commands_are_a_fixed_read_only_allowlist() {
        for (source, expected) in [
            (Source::Meminfo, vec!["dumpsys", "meminfo", "-a", "123"]),
            (Source::Status, vec!["cat", "/proc/123/status"]),
            (Source::Maps, vec!["cat", "/proc/123/maps"]),
            (Source::Smaps, vec!["cat", "/proc/123/smaps"]),
            (Source::Tasks, vec!["ls", "-1", "/proc/123/task"]),
            (
                Source::ThreadComm(124),
                vec!["cat", "/proc/123/task/124/comm"],
            ),
            (
                Source::ThreadStatus(124),
                vec!["cat", "/proc/123/task/124/status"],
            ),
        ] {
            let mut selected = target();
            selected.process_name = "bad; sh -c arbitrary".into();
            selected.package_name = "bad$(command)".into();
            let req = source.request(Path::new("adb"), &selected);
            let args: Vec<_> = req.arguments.iter().map(|s| s.to_str().unwrap()).collect();
            assert_eq!(&args[..3], &["-s", "emulator-5554", "shell"]);
            assert_eq!(&args[3..], expected);
        }
    }

    #[::core::prelude::v1::test]
    fn thread_inventory_is_bounded_and_rejects_shell_paths_and_duplicates() {
        let inventory = (1..=128).map(|n| format!("{n}\n")).collect::<String>();
        assert_eq!(parse_tasks(&inventory).unwrap().len(), 128);
        assert_eq!(
            parse_tasks(&(inventory + "129\n")).unwrap_err().kind,
            ProcessObservationErrorKind::OutputLimit
        );
        for text in [
            "",
            "0\n",
            "01\n",
            "../1\n",
            "1;id\n",
            "1 2\n",
            "1\n1\n",
            "4294967296\n",
            "1\n\n",
        ] {
            assert!(parse_tasks(text).is_err(), "{text:?}");
        }
        assert!(parse_tasks(&"1".repeat(INVENTORY_BYTES + 1)).is_err());
    }

    #[::core::prelude::v1::test]
    fn observations_keep_raw_text_timing_and_bound_output() {
        let fake = FakeExecutor {
            calls: Cell::new(0),
            oversized: false,
        };
        let checks = Cell::new(0);
        let result = capture_with(
            &fake,
            Path::new("adb"),
            &target(),
            process(),
            &CancellationToken::new(),
            || {
                checks.set(checks.get() + 1);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(result.artifacts.len(), 9);
        assert_eq!(checks.get(), 20);
        assert!(
            result
                .artifacts
                .iter()
                .all(|a| a.started_ms <= a.ended_ms && a.result.is_ok())
        );
        assert_eq!(result.artifacts[5].source, "task_123_comm");
        let fake = FakeExecutor {
            calls: Cell::new(0),
            oversized: true,
        };
        let result = capture_with(
            &fake,
            Path::new("adb"),
            &target(),
            process(),
            &CancellationToken::new(),
            || Ok(()),
        )
        .unwrap();
        assert_eq!(result.artifacts.len(), 5);
        assert!(result.artifacts.iter().all(
            |a| a.result.as_ref().unwrap_err().kind == ProcessObservationErrorKind::OutputLimit
        ));
    }

    #[::core::prelude::v1::test]
    fn identity_drift_aborts_even_after_successful_observation() {
        let fake = FakeExecutor {
            calls: Cell::new(0),
            oversized: false,
        };
        let checks = Cell::new(0);
        let result = capture_with(
            &fake,
            Path::new("adb"),
            &target(),
            process(),
            &CancellationToken::new(),
            || {
                checks.set(checks.get() + 1);
                if checks.get() == 3 {
                    Err("PID reused".into())
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(result.unwrap_err(), "PID reused");
        assert_eq!(fake.calls.get(), 1);
    }

    #[::core::prelude::v1::test]
    fn failures_are_not_zero_measurements() {
        for (text, expected) in [
            (
                "Permission denied",
                ProcessObservationErrorKind::PermissionDenied,
            ),
            (
                "No such file or directory",
                ProcessObservationErrorKind::Unavailable,
            ),
            (
                "Host process Stdout limit exceeded",
                ProcessObservationErrorKind::OutputLimit,
            ),
            (
                "Host process timed out",
                ProcessObservationErrorKind::Timeout,
            ),
            ("failed", ProcessObservationErrorKind::CommandFailed),
        ] {
            assert_eq!(classify_error(text.into()).kind, expected);
        }
    }
}
