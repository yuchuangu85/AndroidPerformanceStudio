//! Read-only access to a cooperating debug app's process-scoped status file.
//!
//! This transport never starts an app, injects an agent, requests a heap dump
//! or opens an ADB forward. A fresh payload is proven separately by the wire
//! session's heartbeat gate.

use super::*;
use aps_memory::{diagnosis::DiagnosisProcess, live_agent::MAX_LIVE_AGENT_BYTES};

const STATUS_TIMEOUT: Duration = Duration::from_secs(5);

pub(in crate::import::memory) struct MemoryAgentPipe {
    executor: AndroidExecutor,
    executable: PathBuf,
    target: HeapCaptureTarget,
    identity: ProcessIdentity,
}

impl MemoryAgentPipe {
    pub(in crate::import::memory) fn open(
        target: &HeapCaptureTarget,
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        validate_agent_target(target)?;
        require_active(cancel)?;
        let location = AdbLocator::new().locate(None).map_err(|e| e.to_string())?;
        let executable = location.executable.clone();
        let executor = AndroidExecutor {
            client: AdbClient::new(location).with_timeout(STATUS_TIMEOUT),
        };
        let identity = bind_target(&executor, &executable, target, cancel)?;
        Ok(Self {
            executor,
            executable,
            target: target.clone(),
            identity,
        })
    }

    pub(in crate::import::memory) fn process(&self) -> DiagnosisProcess {
        DiagnosisProcess {
            serial: self.target.serial.clone(),
            pid: self.target.pid,
            process_name: self.target.process_name.clone(),
            package_name: self.target.package_name.clone(),
            boot_id: self.identity.boot_id.clone(),
            start_ticks: self.identity.start_ticks,
        }
    }

    pub(in crate::import::memory) fn poll(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, String> {
        poll_with(
            &self.executor,
            &self.executable,
            &self.target,
            &self.identity,
            cancel,
        )
    }
}

fn validate_agent_target(target: &HeapCaptureTarget) -> Result<(), String> {
    validate_serial(&target.serial).map_err(|error| error.to_string())?;
    let package = &target.package_name;
    // adb exec-out joins command arguments for execution on Android. Only
    // this literal package grammar and the generated numeric path may reach it.
    if !(1..=i32::MAX as u32).contains(&target.pid)
        || package.len() > 255
        || !package.split('.').all(|part| {
            part.as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
    {
        return Err("Select a valid running application for the Memory Agent.".into());
    }
    Ok(())
}

fn require_active(cancel: &CancellationToken) -> Result<(), String> {
    if cancel.is_cancelled() {
        Err("Memory Agent monitoring stopped.".into())
    } else {
        Ok(())
    }
}

fn bind_target(
    executor: &impl HeapExecutor,
    executable: &Path,
    target: &HeapCaptureTarget,
    cancel: &CancellationToken,
) -> Result<ProcessIdentity, String> {
    require_active(cancel)?;
    let identity = read_identity(executor, executable, target, cancel)?;
    let snapshot = executor.target_snapshot(&target.serial, cancel)?;
    verify_descriptor(target, &snapshot)?;
    // run-as PACKAGE defaults to Android user 0. Never use that path against
    // a work profile/secondary-user instance of the same package.
    let mut selected = snapshot
        .processes
        .iter()
        .filter(|process| process.pid == target.pid);
    if !selected
        .next()
        .is_some_and(|process| owner_application_user(&process.user))
        || selected.next().is_some()
    {
        return Err(
            "Memory Agent v1 requires a regular app process in the primary Android user (user 0)."
                .into(),
        );
    }
    check_target(executor, executable, target, &identity, cancel)?;
    Ok(identity)
}

fn owner_application_user(user: &str) -> bool {
    if let Some(app) = user.strip_prefix("u0_a") {
        return app.parse::<u32>().is_ok_and(|index| index < 10_000)
            && app.bytes().all(|byte| byte.is_ascii_digit());
    }
    user.parse::<u32>()
        .is_ok_and(|uid| (10_000..20_000).contains(&uid))
        && user.bytes().all(|byte| byte.is_ascii_digit())
}

fn check_target(
    executor: &impl HeapExecutor,
    executable: &Path,
    target: &HeapCaptureTarget,
    expected: &ProcessIdentity,
    cancel: &CancellationToken,
) -> Result<(), String> {
    require_active(cancel)?;
    let observed = read_identity(executor, executable, target, cancel);
    require_active(cancel)?;
    match observed {
        Ok(identity) if identity == *expected => Ok(()),
        _ => Err("Cannot verify the selected Memory Agent process. The device may have disconnected or the process may have restarted; select a running process and reconnect.".into()),
    }
}

fn status_request(executable: &Path, target: &HeapCaptureTarget) -> Result<ProcessRequest, String> {
    validate_agent_target(target)?;
    let remote = format!("files/aps-memory-agent-v1-{}.json", target.pid);
    let mut command = request(executable, &target.serial, STATUS_TIMEOUT)
        .args(["exec-out", "run-as", &target.package_name, "cat"])
        .arg(remote);
    command.stdout_limit = MAX_LIVE_AGENT_BYTES;
    Ok(command)
}

fn poll_with(
    executor: &impl HeapExecutor,
    executable: &Path,
    target: &HeapCaptureTarget,
    identity: &ProcessIdentity,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, String> {
    let command = status_request(executable, target)?;
    check_target(executor, executable, target, identity, cancel)?;
    let output = executor.run(&command, cancel);
    // Recheck even when the read failed, so a stale or gone process is not
    // described as a missing agent. No bytes are published after a restart.
    check_target(executor, executable, target, identity, cancel)?;
    require_active(cancel)?;
    match output {
        Ok(output)
            if output.status.success()
                && output.stderr.is_empty()
                && output.stdout.len() <= MAX_LIVE_AGENT_BYTES
                && output.stdout.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{') =>
        {
            Ok(output.stdout)
        }
        Err(ProcessError::OutputLimit(_)) => {
            Err("Memory Agent status exceeds its size limit.".into())
        }
        _ => {
            // adb exec-out does not necessarily distinguish remote stderr or
            // exit status. Do not display potentially sensitive device output.
            Err("Memory Agent status is unavailable. Check the selected debuggable APK, start its in-app monitor, and try again.".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aps_adb::{AndroidPackage, AndroidProcess};
    use std::{cell::RefCell, collections::VecDeque, process::ExitStatus};

    const BOOT: &str = "01234567-89ab-cdef-0123-456789abcdef";
    const OTHER_BOOT: &str = "11234567-89ab-cdef-0123-456789abcdef";

    fn target() -> HeapCaptureTarget {
        HeapCaptureTarget {
            serial: "emulator-5554".into(),
            pid: 123,
            process_name: "com.example.app:worker".into(),
            package_name: "com.example.app".into(),
        }
    }

    fn output(stdout: impl Into<Vec<u8>>) -> ProcessOutput {
        #[cfg(unix)]
        use std::os::unix::process::ExitStatusExt;
        #[cfg(windows)]
        use std::os::windows::process::ExitStatusExt;
        ProcessOutput {
            status: ExitStatus::from_raw(0),
            stdout: stdout.into(),
            stderr: vec![],
        }
    }

    fn identity_reply(boot: &str, ticks: u64) -> ProcessOutput {
        output(format!(
            "{boot}\n123 (example ) worker) S {} {ticks} 0 0\n{boot}\n",
            ["0"; 18].join(" "),
        ))
    }

    struct MockExecutor {
        // None: selected process absent from target selection snapshot.
        snapshot: Option<TargetSnapshot>,
        replies: RefCell<VecDeque<Result<ProcessOutput, ProcessError>>>,
        reads: RefCell<Vec<bool>>,
        cancel_on_status: bool,
    }

    impl MockExecutor {
        fn new(replies: impl IntoIterator<Item = Result<ProcessOutput, ProcessError>>) -> Self {
            let target = target();
            Self {
                snapshot: Some(TargetSnapshot {
                    packages: vec![AndroidPackage {
                        package_name: target.package_name,
                    }],
                    processes: vec![AndroidProcess {
                        pid: target.pid,
                        parent_pid: 1,
                        user: "u0_a123".into(),
                        name: target.process_name,
                    }],
                }),
                replies: RefCell::new(replies.into_iter().collect()),
                reads: RefCell::new(Vec::new()),
                cancel_on_status: false,
            }
        }
    }

    impl HeapExecutor for MockExecutor {
        fn devices(&self, _: &CancellationToken) -> Result<Vec<AdbDevice>, String> {
            unreachable!()
        }

        fn target_snapshot(
            &self,
            _: &str,
            _: &CancellationToken,
        ) -> Result<TargetSnapshot, String> {
            Ok(self.snapshot.clone().unwrap_or_default())
        }

        fn run(
            &self,
            request: &ProcessRequest,
            cancel: &CancellationToken,
        ) -> Result<ProcessOutput, ProcessError> {
            let status = request.arguments[2] == "exec-out";
            self.reads.borrow_mut().push(status);
            if status && self.cancel_on_status {
                cancel.cancel();
            }
            self.replies.borrow_mut().pop_front().unwrap()
        }
    }

    #[test]
    fn read_request_contains_only_safe_package_and_generated_filename() {
        let mut target = target();
        let request = status_request(Path::new("adb"), &target).unwrap();
        assert_eq!(
            request.arguments,
            [
                "-s",
                "emulator-5554",
                "exec-out",
                "run-as",
                "com.example.app",
                "cat",
                "files/aps-memory-agent-v1-123.json",
            ]
        );
        assert_eq!(request.stdout_limit, MAX_LIVE_AGENT_BYTES);
        assert_eq!(request.timeout, STATUS_TIMEOUT);
        assert!(request.stdin.is_none());
        for bad in [
            "",
            "com..app",
            "com.test;id",
            "--user",
            "com$foo",
            "a/b",
            "a\nb",
        ] {
            target.package_name = bad.into();
            assert!(status_request(Path::new("adb"), &target).is_err(), "{bad}");
        }
        target.package_name = "com.example.app".into();
        target.pid = 0;
        assert!(status_request(Path::new("adb"), &target).is_err());
    }

    #[test]
    fn target_descriptor_and_start_ticks_are_both_required_to_bind() {
        let adb = Path::new("adb");
        let token = CancellationToken::new();
        let mut executor = MockExecutor::new([Ok(identity_reply(BOOT, 10))]);
        executor.snapshot = None;
        assert!(bind_target(&executor, adb, &target(), &token).is_err());
        assert_eq!(*executor.reads.borrow(), [false]);

        let executor =
            MockExecutor::new([Ok(identity_reply(BOOT, 10)), Ok(identity_reply(BOOT, 11))]);
        assert!(bind_target(&executor, adb, &target(), &token).is_err());
        assert_eq!(*executor.reads.borrow(), [false, false]);
    }

    #[test]
    fn non_primary_android_user_is_not_rebound_to_primary_package_data() {
        assert!(owner_application_user("u0_a123"));
        assert!(owner_application_user("10123"));
        for user in [
            "u10_a123",
            "1010123",
            "u0_i123",
            "root",
            "shell",
            "u0_a10000",
        ] {
            assert!(!owner_application_user(user), "{user}");
        }
        let mut executor = MockExecutor::new([Ok(identity_reply(BOOT, 10))]);
        executor.snapshot.as_mut().unwrap().processes[0].user = "u10_a123".into();
        assert!(
            bind_target(
                &executor,
                Path::new("adb"),
                &target(),
                &CancellationToken::new()
            )
            .unwrap_err()
            .contains("user 0")
        );
        assert_eq!(*executor.reads.borrow(), [false]);
    }

    #[test]
    fn output_is_discarded_when_identity_changes_or_monitoring_stops() {
        let adb = Path::new("adb");
        let pinned = ProcessIdentity {
            boot_id: BOOT.into(),
            start_ticks: 10,
        };
        let token = CancellationToken::new();
        for boot in [BOOT, OTHER_BOOT] {
            let ticks = if boot == BOOT { 11 } else { 10 };
            let executor = MockExecutor::new([
                Ok(identity_reply(BOOT, 10)),
                Ok(output(b"{}".to_vec())),
                Ok(identity_reply(boot, ticks)),
            ]);
            assert!(poll_with(&executor, adb, &target(), &pinned, &token).is_err());
            assert_eq!(*executor.reads.borrow(), [false, true, false]);
        }
        let mut executor =
            MockExecutor::new([Ok(identity_reply(BOOT, 10)), Ok(output(b"{}".to_vec()))]);
        executor.cancel_on_status = true;
        assert!(poll_with(&executor, adb, &target(), &pinned, &token).is_err());
        assert_eq!(*executor.reads.borrow(), [false, true]);
    }

    #[test]
    fn only_verified_json_candidate_bytes_are_returned_without_device_errors() {
        let pinned = ProcessIdentity {
            boot_id: BOOT.into(),
            start_ticks: 10,
        };
        let token = CancellationToken::new();
        let poll = |status| {
            let executor = MockExecutor::new([
                Ok(identity_reply(BOOT, 10)),
                status,
                Ok(identity_reply(BOOT, 10)),
            ]);
            poll_with(&executor, Path::new("adb"), &target(), &pinned, &token)
        };
        assert_eq!(poll(Ok(output("{}"))).unwrap(), b"{}");
        // Some ADB exec-out versions put remote error output into a successful
        // stdout stream. Its application-controlled details stay private.
        let error = poll(Ok(output("run-as: SECRET is not debuggable"))).unwrap_err();
        assert!(!error.contains("SECRET"));
        assert!(
            poll(Err(ProcessError::OutputLimit(aps_platform::Stream::Stdout)))
                .unwrap_err()
                .contains("size limit")
        );
    }
}
