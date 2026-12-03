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
        self.check(cancel)?;
        let result = super::super::super::live_compare::diagnosis_meminfo(
            &self.executable,
            &self.target,
            cancel,
        );
        self.check(cancel)?;
        Ok(result)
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
