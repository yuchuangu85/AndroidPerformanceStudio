//! Read-only strong process and installed-build observations for diagnosis.
use super::*;
use aps_contracts::SourceDigest;
use aps_memory::diagnosis::DiagnosisProcess;

pub(in crate::import::memory) struct DiagnosisProbe {
    executor: AndroidExecutor,
    executable: PathBuf,
    target: HeapCaptureTarget,
    identity: ProcessIdentity,
}

impl DiagnosisProbe {
    pub(in crate::import::memory) fn open(
        target: HeapCaptureTarget,
        root: &Path,
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        validate_target(&target, root)?;
        let location = AdbLocator::new().locate(None).map_err(|e| e.to_string())?;
        Self::open_with_location(target, location, cancel)
    }

    /// Bind a read-only observation to the executable used for target discovery.
    /// This does not allocate a heap-capture workspace or create device files.
    pub(in crate::import::memory) fn open_at(
        target: HeapCaptureTarget,
        executable: PathBuf,
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        Self::open_with_location(
            target,
            aps_adb::AdbLocation {
                executable,
                source: aps_adb::AdbLocationSource::ExplicitExecutable,
            },
            cancel,
        )
    }

    fn open_with_location(
        target: HeapCaptureTarget,
        location: aps_adb::AdbLocation,
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        validate_process_target(&target)?;
        let executable = location.executable.clone();
        let executor = AndroidExecutor {
            client: AdbClient::new(location).with_timeout(COMMAND_TIMEOUT),
        };
        let identity = read_identity(&executor, &executable, &target, cancel)?;
        let targets = executor.target_snapshot(&target.serial, cancel)?;
        verify_descriptor(&target, &targets)?;
        verify_identity(&executor, &executable, &target, &identity, cancel)?;
        Ok(Self {
            executor,
            executable,
            target,
            identity,
        })
    }

    pub(in crate::import::memory) fn executor(&self) -> &AndroidExecutor {
        &self.executor
    }

    pub(in crate::import::memory) fn executable(&self) -> &Path {
        &self.executable
    }

    pub(in crate::import::memory) fn target(&self) -> &HeapCaptureTarget {
        &self.target
    }

    pub(in crate::import::memory) fn verify(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        self.check(cancel)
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

    pub(super) fn capture(
        &self,
        root: &Path,
        expected: (&str, u64),
        cancel: &CancellationToken,
    ) -> Result<CapturedHeap, String> {
        if expected != (self.identity.boot_id.as_str(), self.identity.start_ticks) {
            return Err("The diagnostic process restarted before heap capture.".into());
        }
        let before = self.apk_digests(cancel).ok();
        let mut captured = capture_with_identity(
            &self.executor,
            &self.executable,
            &self.target,
            root,
            cancel,
            false,
            None,
            Some(&self.identity),
        )?;
        let after = self.apk_digests(cancel).ok();
        if before.is_some() && after.is_some() && before != after {
            return Err("Installed APKs changed across the heap capture.".into());
        }
        self.check(cancel)?;
        if before == after {
            captured.apk_digests = before;
        }
        Ok(captured)
    }

    fn check(&self, cancel: &CancellationToken) -> Result<(), String> {
        verify_identity(
            &self.executor,
            &self.executable,
            &self.target,
            &self.identity,
            cancel,
        )
    }

    /// An identity failure ends this observation segment; ordinary meminfo
    /// failures may be recorded as gaps when its surrounding identity is valid.
    pub(in crate::import::memory) fn sample(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Result<super::super::super::live_compare::DiagnosisMeminfo, String>, String> {
        self.observe(cancel, || {
            super::super::super::live_compare::diagnosis_meminfo(
                &self.executable,
                &self.target,
                cancel,
            )
        })
    }

    /// Only publish a value (or a recoverable read gap) when both surrounding
    /// identity checks match this probe. The outer error terminates the segment.
    pub(in crate::import::memory) fn observe<T>(
        &self,
        cancel: &CancellationToken,
        read: impl FnOnce() -> Result<T, String>,
    ) -> Result<Result<T, String>, String> {
        observe_with_identity(
            &self.executor,
            &self.executable,
            &self.target,
            &self.identity,
            cancel,
            read,
        )
    }

    /// Hash the APKs installed on the device, not a user-selected host APK.
    /// Any unreadable split or inventory change makes the whole binding unknown.
    pub(in crate::import::memory) fn apk_digests(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, String> {
        let mut hashes = self
            .observed_apks(cancel)?
            .into_iter()
            .map(|(_, hash)| hash.to_hex())
            .collect::<Vec<_>>();
        hashes.sort_unstable();
        Ok(hashes)
    }

    pub(super) fn observed_apks(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<(String, SourceDigest)>, String> {
        self.check(cancel)?;
        let inventory = self.apk_inventory(cancel)?;
        let mut hashes = Vec::with_capacity(inventory.len());
        let mut unique = std::collections::BTreeSet::new();
        for path in &inventory {
            let req = request(&self.executable, &self.target.serial, COMMAND_TIMEOUT).args([
                "shell",
                "sha256sum",
                path,
            ]);
            let output = run_checked(&self.executor, &req, cancel, "Hash installed APK")?;
            let line = std::str::from_utf8(&output.stdout)
                .map_err(|_| "Installed APK digest output is not UTF-8")?;
            let (digest, reported) = line
                .trim_end()
                .split_once("  ")
                .ok_or("Installed APK digest output is invalid")?;
            if reported != path {
                return Err("Installed APK digest response refers to a different path".into());
            }
            let digest = SourceDigest::from_hex(digest)?;
            if !unique.insert(digest) {
                return Err("Installed APK inventory has ambiguous duplicate digests".into());
            }
            hashes.push((path.clone(), digest));
        }
        if self.apk_inventory(cancel)? != inventory {
            return Err("Installed APK inventory changed during observation".into());
        }
        self.check(cancel)?;
        Ok(hashes)
    }

    fn apk_inventory(&self, cancel: &CancellationToken) -> Result<Vec<String>, String> {
        let req = request(&self.executable, &self.target.serial, COMMAND_TIMEOUT).args([
            "shell",
            "pm",
            "path",
            &self.target.package_name,
        ]);
        let output = run_checked(&self.executor, &req, cancel, "Read installed APK paths")?;
        parse_inventory(
            std::str::from_utf8(&output.stdout).map_err(|_| "Installed APK paths are not UTF-8")?,
        )
    }
}

fn observe_with_identity<T>(
    executor: &impl HeapExecutor,
    executable: &Path,
    target: &HeapCaptureTarget,
    identity: &ProcessIdentity,
    cancel: &CancellationToken,
    read: impl FnOnce() -> Result<T, String>,
) -> Result<Result<T, String>, String> {
    verify_identity(executor, executable, target, identity, cancel)?;
    let result = read();
    verify_identity(executor, executable, target, identity, cancel)?;
    Ok(result)
}

fn parse_inventory(text: &str) -> Result<Vec<String>, String> {
    let mut paths = Vec::new();
    for line in text.lines() {
        let path = line
            .strip_prefix("package:")
            .ok_or("Unexpected installed APK path output")?;
        // ADB's shell joins argv: only pass strict, observed, absolute paths.
        if !path.starts_with('/')
            || !path.ends_with(".apk")
            || path.len() > 1024
            || path[1..]
                .split('/')
                .any(|part| part.is_empty() || matches!(part, "." | ".."))
            || !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/_.-+=~@".contains(&b))
        {
            return Err("Installed APK path is not safe to bind".into());
        }
        paths.push(path.to_owned());
        if paths.len() > 64 {
            return Err("Too many installed APK splits to verify".into());
        }
    }
    paths.sort_unstable();
    if paths.is_empty() || paths.windows(2).any(|p| p[0] == p[1]) {
        return Err("Installed APK inventory is empty or ambiguous".into());
    }
    Ok(paths)
}

#[::core::prelude::v1::test]
fn only_literal_unique_apk_paths_from_package_manager_can_be_hashed() {
    assert_eq!(
        parse_inventory(
            "package:/data/app/~~token==/pkg/base.apk\npackage:/data/app/pkg/split.apk\n"
        )
        .unwrap()
        .len(),
        2
    );
    for input in [
        "",
        "package:/bad;command.apk",
        "package:/data/../base.apk",
        "package:/a.apk\npackage:/a.apk",
        "package:/a.apk\ntruncated",
    ] {
        assert!(parse_inventory(input).is_err(), "{input}");
    }
}

#[cfg(test)]
mod observation_tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        collections::VecDeque,
        process::ExitStatus,
    };

    const BOOT: &str = "01234567-89ab-cdef-0123-456789abcdef";
    const OTHER_BOOT: &str = "01234567-89ab-cdef-0123-456789abcdee";
    const EXECUTABLE: &str = "/discovered/adb";

    #[derive(Clone, Copy)]
    enum IdentityRead {
        Valid(&'static str, u64),
        Denied,
        Timeout,
    }

    struct FakeExecutor(RefCell<VecDeque<IdentityRead>>);

    impl FakeExecutor {
        fn new(reads: impl IntoIterator<Item = IdentityRead>) -> Self {
            Self(RefCell::new(reads.into_iter().collect()))
        }
    }

    impl HeapExecutor for FakeExecutor {
        fn devices(&self, _: &CancellationToken) -> Result<Vec<AdbDevice>, String> {
            panic!("An observation must not rediscover devices")
        }

        fn target_snapshot(
            &self,
            _: &str,
            _: &CancellationToken,
        ) -> Result<TargetSnapshot, String> {
            panic!("An established observation must not rebind its process")
        }

        fn run(
            &self,
            command: &ProcessRequest,
            _: &CancellationToken,
        ) -> Result<ProcessOutput, ProcessError> {
            assert_eq!(command.program, Path::new(EXECUTABLE));
            assert!(
                command
                    .arguments
                    .iter()
                    .map(|arg| arg.to_str().unwrap())
                    .eq([
                        "-s",
                        "device-A",
                        "shell",
                        "cat",
                        BOOT_ID_PATH,
                        "/proc/123/stat",
                        BOOT_ID_PATH,
                    ])
            );
            assert_eq!(command.stdout_limit, OUTPUT_LIMIT);
            assert_eq!(command.stderr_limit, OUTPUT_LIMIT);
            let stdout = match self.0.borrow_mut().pop_front().expect("identity read") {
                IdentityRead::Valid(boot, ticks) => format!(
                    "{boot}\n123 (same process) S {} {ticks} 0 0\n{boot}\n",
                    ["0"; 18].join(" ")
                ),
                IdentityRead::Denied => "Permission denied\n".into(),
                IdentityRead::Timeout => return Err(ProcessError::Timeout),
            };
            #[cfg(unix)]
            let status = {
                use std::os::unix::process::ExitStatusExt;
                ExitStatus::from_raw(0)
            };
            #[cfg(windows)]
            let status = {
                use std::os::windows::process::ExitStatusExt;
                ExitStatus::from_raw(0)
            };
            Ok(ProcessOutput {
                status,
                stdout: stdout.into_bytes(),
                stderr: Vec::new(),
            })
        }
    }

    fn observe<T>(
        executor: &FakeExecutor,
        read: impl FnOnce() -> Result<T, String>,
    ) -> Result<Result<T, String>, String> {
        observe_with_identity(
            executor,
            Path::new(EXECUTABLE),
            &HeapCaptureTarget {
                serial: "device-A".into(),
                pid: 123,
                process_name: "com.example.app".into(),
                package_name: "com.example.app".into(),
            },
            &ProcessIdentity {
                boot_id: BOOT.into(),
                start_ticks: 456,
            },
            &CancellationToken::new(),
            read,
        )
    }

    #[test]
    fn verified_observation_keeps_values_and_read_timeouts_in_separate_results() {
        let executor = FakeExecutor::new([IdentityRead::Valid(BOOT, 456); 6]);
        assert_eq!(observe(&executor, || Ok(42)), Ok(Ok(42)));
        assert_eq!(
            observe::<u64>(&executor, || Err("meminfo timed out".into())),
            Ok(Err("meminfo timed out".into()))
        );
        assert_eq!(observe(&executor, || Ok(43)), Ok(Ok(43)));
        assert!(executor.0.borrow().is_empty());
    }

    #[test]
    fn same_name_and_pid_with_new_start_ticks_ends_the_observation() {
        for before in [true, false] {
            let changed = IdentityRead::Valid(BOOT, 789);
            let unchanged = IdentityRead::Valid(BOOT, 456);
            let executor = FakeExecutor::new(if before {
                [changed, unchanged]
            } else {
                [unchanged, changed]
            });
            let read = Cell::new(false);
            let result = observe(&executor, || {
                read.set(true);
                Ok(100)
            });
            assert!(result.unwrap_err().contains("PID was reused"));
            assert_eq!(read.get(), !before);
        }
    }

    #[test]
    fn reboot_even_with_same_pid_and_ticks_ends_the_observation() {
        for before in [true, false] {
            let changed = IdentityRead::Valid(OTHER_BOOT, 456);
            let unchanged = IdentityRead::Valid(BOOT, 456);
            let executor = FakeExecutor::new(if before {
                [changed, unchanged]
            } else {
                [unchanged, changed]
            });
            let read = Cell::new(false);
            let result = observe(&executor, || {
                read.set(true);
                Ok(100)
            });
            assert!(result.unwrap_err().contains("Device rebooted"));
            assert_eq!(read.get(), !before);
        }
    }

    #[test]
    fn unreadable_identity_before_or_after_never_publishes_a_value() {
        for unreadable in [IdentityRead::Denied, IdentityRead::Timeout] {
            for before in [true, false] {
                let unchanged = IdentityRead::Valid(BOOT, 456);
                let executor = FakeExecutor::new(if before {
                    [unreadable, unchanged]
                } else {
                    [unchanged, unreadable]
                });
                let read = Cell::new(false);
                let result = observe(&executor, || {
                    read.set(true);
                    Ok(100)
                });
                assert!(result.is_err());
                assert_eq!(read.get(), !before);
            }
        }
    }

    #[test]
    fn failed_post_identity_dominates_a_recoverable_read_error() {
        let executor = FakeExecutor::new([
            IdentityRead::Valid(BOOT, 456),
            IdentityRead::Valid(BOOT, 789),
        ]);
        let result = observe::<u64>(&executor, || Err("meminfo timed out".into()));
        assert!(result.unwrap_err().contains("PID was reused"));
    }
}
