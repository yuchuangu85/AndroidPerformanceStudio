use crate::{
    AdbDevice, AdbError, AdbLocation, AndroidPackage, AndroidPackageDetails, AndroidProcess,
    DeviceProperties, DeviceSnapshot, TargetSnapshot, package::validate_package_name,
    parse_devices, parse_package_details, parse_packages, parse_processes, parse_properties,
    validate_serial,
};
use aps_platform::{CancellationToken, ProcessRequest, ProcessRunner};
use std::time::Duration;

#[derive(Clone)]
pub struct AdbClient {
    location: AdbLocation,
    timeout: Duration,
}

impl AdbClient {
    pub fn new(location: AdbLocation) -> Self {
        Self {
            location,
            timeout: Duration::from_secs(30),
        }
    }

    pub fn location(&self) -> &AdbLocation {
        &self.location
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn list_devices(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<Vec<AdbDevice>, AdbError> {
        let output = self.run(&["devices", "-l"], 1024 * 1024, cancellation)?;
        parse_devices(&output)
    }

    pub fn device_properties(
        &self,
        serial: &str,
        cancellation: &CancellationToken,
    ) -> Result<DeviceProperties, AdbError> {
        let output = self.getprop_output(serial, cancellation)?;
        parse_properties(&output)
    }

    /// Raw `getprop` evidence for callers that inspect hardware properties the
    /// identity projection above intentionally drops. The caller owns parsing and
    /// bounding; no device fact is inferred from this text here.
    pub fn getprop_output(
        &self,
        serial: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, AdbError> {
        validate_serial(serial)?;
        self.run(
            &["-s", serial, "shell", "getprop"],
            1024 * 1024,
            cancellation,
        )
    }

    pub fn surfaceflinger_dump(
        &self,
        serial: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, AdbError> {
        validate_serial(serial)?;
        self.run(
            &["-s", serial, "shell", "dumpsys", "SurfaceFlinger"],
            8 * 1024 * 1024,
            cancellation,
        )
    }

    pub fn list_packages(
        &self,
        serial: &str,
        cancellation: &CancellationToken,
    ) -> Result<Vec<AndroidPackage>, AdbError> {
        validate_serial(serial)?;
        let output = self.run(
            &["-s", serial, "shell", "cmd", "package", "list", "packages"],
            4 * 1024 * 1024,
            cancellation,
        )?;
        parse_packages(&output)
    }

    /// Read-only installed-package observation, not process or APK-build identity.
    pub fn package_details(
        &self,
        serial: &str,
        package_name: &str,
        cancellation: &CancellationToken,
    ) -> Result<AndroidPackageDetails, AdbError> {
        validate_serial(serial)?;
        validate_package_name(package_name)?;
        let output = self.run(
            &["-s", serial, "shell", "dumpsys", "package", package_name],
            4 * 1024 * 1024,
            cancellation,
        )?;
        parse_package_details(&output, package_name)
    }

    pub fn list_processes(
        &self,
        serial: &str,
        cancellation: &CancellationToken,
    ) -> Result<Vec<AndroidProcess>, AdbError> {
        validate_serial(serial)?;
        let output = self.run(
            &[
                "-s",
                serial,
                "shell",
                "ps",
                "-A",
                "-o",
                "PID,PPID,USER,NAME",
            ],
            4 * 1024 * 1024,
            cancellation,
        )?;
        parse_processes(&output)
    }

    /// Two sequential read-only observations, not an atomic platform snapshot or
    /// a proven process-instance identity. Cancellation is shared by both commands.
    pub fn device_snapshot(
        &self,
        serial: &str,
        cancellation: &CancellationToken,
    ) -> Result<DeviceSnapshot, AdbError> {
        validate_serial(serial)?;
        let properties = self.device_properties(serial, cancellation)?;
        let processes = self.list_processes(serial, cancellation)?;
        Ok(DeviceSnapshot {
            serial: serial.into(),
            properties,
            processes,
        })
    }

    /// Two sequential read-only observations of the target's installed packages
    /// and running processes. Not an atomic snapshot; cancellation is shared.
    pub fn target_snapshot(
        &self,
        serial: &str,
        cancellation: &CancellationToken,
    ) -> Result<TargetSnapshot, AdbError> {
        validate_serial(serial)?;
        let packages = self.list_packages(serial, cancellation)?;
        let processes = self.list_processes(serial, cancellation)?;
        Ok(TargetSnapshot {
            packages,
            processes,
        })
    }

    fn run(
        &self,
        arguments: &[&str],
        stdout_limit: usize,
        cancellation: &CancellationToken,
    ) -> Result<String, AdbError> {
        let mut request = ProcessRequest::new(&self.location.executable).args(arguments);
        request.timeout = self.timeout;
        request.stdout_limit = stdout_limit;
        request.stderr_limit = 256 * 1024;
        let output = ProcessRunner.run(&request, cancellation)?;
        if !output.status.success() {
            // stderr can include target data; callers receive a sanitized code only.
            return Err(AdbError::CommandFailed(output.status.code()));
        }
        String::from_utf8(output.stdout).map_err(|_| AdbError::MalformedOutput("expected UTF-8"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AdbLocationSource;

    #[cfg(unix)]
    #[test]
    fn package_details_executes_bounded_read_only_command_and_honors_cancel() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "aps-package-adb-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let _cleanup = Cleanup(path.clone());
        std::fs::write(&path, r#"#!/bin/sh
[ "$#" -eq 6 ] && [ "$1" = '-s' ] && [ "$2" = 'emulator-5554' ] && [ "$3" = 'shell' ] && [ "$4" = 'dumpsys' ] && [ "$5" = 'package' ] || exit 91
if [ "$6" = 'com.example.app' ]; then
  printf 'Packages:\n  Package [com.example.app] (1):\n    versionCode=42 minSdk=26 targetSdk=35\n'
elif [ "$6" = 'oversized' ]; then
  dd if=/dev/zero bs=1048576 count=5 2>/dev/null
else
  exit 92
fi
"#).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let client = AdbClient::new(AdbLocation {
            executable: path,
            source: AdbLocationSource::ExplicitExecutable,
        });
        let cancel = CancellationToken::new();
        assert_eq!(
            client
                .package_details("emulator-5554", "com.example.app", &cancel)
                .unwrap()
                .version_code,
            Some(42)
        );
        assert!(matches!(
            client.package_details("emulator-5554", "oversized", &cancel),
            Err(AdbError::Process(aps_platform::ProcessError::OutputLimit(
                _
            )))
        ));
        cancel.cancel();
        assert!(matches!(
            client.package_details("emulator-5554", "com.example.app", &cancel),
            Err(AdbError::Process(aps_platform::ProcessError::Cancelled))
        ));
    }

    #[test]
    fn package_details_rejects_arguments_before_launch() {
        let client = AdbClient::new(AdbLocation {
            executable: "/nonexistent/adb-package-test".into(),
            source: AdbLocationSource::ExplicitExecutable,
        });
        let cancel = CancellationToken::new();
        for name in ["", "-x", "com.app;id", "com.app\n", "$(id)", "a b"] {
            assert!(matches!(
                client.package_details("emulator-5554", name, &cancel),
                Err(AdbError::InvalidPackageName)
            ));
        }
        assert!(matches!(
            client.package_details("-s", "com.example.app", &cancel),
            Err(AdbError::InvalidSerial)
        ));
        assert!(matches!(
            client.package_details(&"a".repeat(1025), "com.example.app", &cancel),
            Err(AdbError::InvalidSerial)
        ));
        assert!(matches!(
            client.package_details("emulator-5554", &"a".repeat(257), &cancel),
            Err(AdbError::InvalidPackageName)
        ));
    }
}
