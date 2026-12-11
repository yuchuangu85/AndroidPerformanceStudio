use super::*;

// ---------------------------------------------------------------------------
// Blocking ADB transport: fixed argument vectors, bounded output.
// ---------------------------------------------------------------------------

pub(super) struct AdbRunner {
    pub(super) executable: PathBuf,
    pub(super) serial: String,
    pub(super) cancel: CancellationToken,
    pub(super) remote: RemoteCapturePaths,
}

#[derive(Clone, Debug)]
pub(super) struct RemoteCapturePaths {
    pub(super) config: String,
    pub(super) trace: String,
    pub(super) pid: String,
    pub(super) log: String,
    pub(super) exit_status: String,
}

impl RemoteCapturePaths {
    pub(super) fn new() -> Self {
        let id = unique_id("aps");
        Self {
            config: format!("/data/local/tmp/{id}.pbtxt"),
            trace: format!("/data/misc/perfetto-traces/{id}.pftrace"),
            pid: format!("/data/local/tmp/{id}.pid"),
            log: format!("/data/local/tmp/{id}.log"),
            exit_status: format!("/data/local/tmp/{id}.exit"),
        }
    }

    pub(super) fn start_command(&self) -> String {
        // One supervisor for every template. Run Perfetto as the last pipeline
        // process, replacing its subshell so $! remains the actual client PID.
        // Pipe the config and diagnostics across the Perfetto SELinux boundary.
        format!(
            r#"umask 077
if [ -e {trace} ] || [ -L {trace} ]; then
    echo "refusing to overwrite existing trace: {trace}" >&2
    exit 125
fi
nohup sh -c '
trap "" HUP
(
cat "$1" | (
    pid_file=$3
    attempts=0
    while [ ! -f "$pid_file.accepted" ] && [ ! -f "$pid_file.abort" ] && [ "$attempts" -lt 100 ]; do
        sleep 0.05
        attempts=$((attempts + 1))
    done
    [ -f "$pid_file.accepted" ] && [ ! -f "$pid_file.abort" ] || exit 125
    if [ -e "$2" ] || [ -L "$2" ]; then
        echo "refusing to overwrite existing trace: $2" >&2
        exit 125
    fi
    exec perfetto --txt -c - -o "$2"
) &
pid=$!
if ! printf "%s\n" "$pid" >"$3"; then : >"$3.abort"; fi
wait "$pid"
result=$?
printf "%s\n" "$result" >"$5.tmp"
) 2>&1 | tail -c 8192 >"$4"
logger_status=$?
if [ "$logger_status" -eq 0 ]; then
    mv "$5.tmp" "$5"
else
    printf "logger_failed:%s\n" "$logger_status" >"$5"
fi
' aps-perfetto {config} {trace} {pid} {log} {exit_status} </dev/null >>{log} 2>&1 &
attempts=0
while [ "$attempts" -lt 50 ]; do
    if [ -f {pid} ] && [ -s {pid} ]; then break; fi
    sleep 0.05
    attempts=$((attempts + 1))
done
if [ -f {pid} ] && [ -s {pid} ]; then
    : >{pid}.accepted && cat {pid}
else
    : >{pid}.abort
    exit 1
fi"#,
            config = self.config,
            trace = self.trace,
            log = self.log,
            pid = self.pid,
            exit_status = self.exit_status,
        )
    }
}

/// One started capture; enough to stop, pull and describe the trace.
#[derive(Clone, Debug)]
pub(super) struct ActiveCapture {
    pub(super) executable: PathBuf,
    pub(super) serial: String,
    pub(super) pid: u32,
    pub(super) config: CaptureConfig,
    pub(super) started_unix_ms: u64,
    pub(super) device_model: String,
    pub(super) android_sdk: u32,
    pub(super) capability_query_failed: bool,
    pub(super) automatic_delay: Option<Duration>,
    pub(super) remote: RemoteCapturePaths,
    pub(super) stop_confirmed: Arc<AtomicBool>,
    pub(super) stop_signal_sent: Arc<AtomicBool>,
    pub(super) manual_stop_requested: Arc<AtomicBool>,
}

pub(super) fn capture_start_result(output: &ProcessOutput) -> Result<u32, String> {
    let pid = parse_perfetto_pid(&String::from_utf8_lossy(&output.stdout));
    if output.status.success() {
        return pid.ok_or_else(|| {
            "Perfetto started without returning a background process id".to_owned()
        });
    }
    let error = perfetto_start_error(output);
    Err(match pid {
        Some(pid) => {
            format!("{error}. Startup returned background PID {pid}; readiness was not accepted")
        }
        None => error,
    })
}

impl AdbRunner {
    pub(super) fn new(executable: PathBuf, serial: String, cancel: CancellationToken) -> Self {
        Self {
            executable,
            serial,
            cancel,
            remote: RemoteCapturePaths::new(),
        }
    }

    pub(super) fn location(serial: String, cancel: CancellationToken) -> Result<Self, String> {
        let location = AdbLocator::new()
            .locate(None)
            .map_err(|error| error.to_string())?;
        Ok(Self::new(location.executable, serial, cancel))
    }

    pub(super) fn base_arguments(&self) -> Vec<OsString> {
        vec!["-s".into(), self.serial.clone().into()]
    }

    pub(super) fn with_arguments(&self, arguments: &[&str]) -> Vec<OsString> {
        let mut all = self.base_arguments();
        all.extend(arguments.iter().map(OsString::from));
        all
    }

    pub(super) fn run(
        &self,
        arguments: Vec<OsString>,
        timeout: Duration,
        stdout_limit: usize,
    ) -> Result<ProcessOutput, String> {
        validate_serial(&self.serial).map_err(|error| error.to_string())?;
        let mut request = ProcessRequest::new(&self.executable);
        request.arguments = arguments;
        request.timeout = timeout;
        request.stdout_limit = stdout_limit.min(MAX_OUTPUT_LIMIT);
        request.stderr_limit = SHELL_OUTPUT_LIMIT;
        ProcessRunner
            .run(&request, &self.cancel)
            .map_err(sanitized_process_error)
    }

    pub(super) fn shell(&self, command: &str, timeout: Duration) -> Result<ProcessOutput, String> {
        self.run(self.shell_arguments(command), timeout, SHELL_OUTPUT_LIMIT)
    }

    /// adb joins everything after `shell` into one device-shell command line, so
    /// `sh -c` with a separate command argument would run only its first token.
    pub(super) fn shell_arguments(&self, command: &str) -> Vec<OsString> {
        vec![
            "-s".into(),
            self.serial.clone().into(),
            "shell".into(),
            command.into(),
        ]
    }

    pub(super) fn push_config(&self, local: &Path) -> Result<(), String> {
        let mut arguments = self.base_arguments();
        arguments.push("push".into());
        arguments.push(local.as_os_str().to_owned());
        arguments.push(self.remote.config.clone().into());
        let output = self.run(arguments, ADB_DEVICE_PUSH_TIMEOUT, SHELL_OUTPUT_LIMIT)?;
        if !output.status.success() {
            return Err("Unable to push the capture config to the device".to_owned());
        }
        Ok(())
    }

    pub(super) fn start_capture(&self) -> Result<u32, String> {
        self.shell(&self.remote.start_command(), ADB_START_TIMEOUT)
            .and_then(|output| capture_start_result(&output))
            .map_err(|error| self.capture_failure(&error))
    }

    pub(super) fn device_info(&self) -> (String, u32) {
        match self.shell(DEVICE_INFO_COMMAND, ADB_SHORT_TIMEOUT) {
            Ok(output) if output.status.success() => {
                let values = parse_shell_values(&output.stdout);
                (
                    values
                        .first()
                        .cloned()
                        .filter(|model| !model.is_empty())
                        .unwrap_or_else(|| "unknown".to_owned()),
                    values
                        .get(1)
                        .and_then(|value| value.parse().ok())
                        .unwrap_or(0),
                )
            }
            _ => ("unknown".to_owned(), 0),
        }
    }

    pub(super) fn kill(&self, signal: &str, pid: u32) -> Result<(), String> {
        let command = format!("if [ ! -d /proc/{pid} ]; then exit 0; fi; kill {signal} {pid}");
        let output = self.shell(&command, ADB_SHORT_TIMEOUT)?;
        if output.status.success() {
            Ok(())
        } else {
            Err(format!(
                "Unable to deliver {signal} to the owned Perfetto process {pid}"
            ))
        }
    }

    pub(super) fn remote_process_stopped(&self, pid: u32) -> Result<bool, String> {
        let command = format!(
            "if [ -d /proc/{pid} ]; then echo running; elif [ -d /proc/self ]; then echo stopped; else exit 1; fi"
        );
        let output = self
            .shell(&command, ADB_SHORT_TIMEOUT)
            .map_err(|error| format!("Unable to confirm Perfetto stopped: {error}"))?;
        confirmed_remote_stop(&output)
    }

    /// Only explicit absence confirms stop. ADB errors never authorize transfer.
    pub(super) fn wait_for_remote_stop(&self, pid: u32) -> Result<bool, String> {
        for _ in 0..REMOTE_STOP_POLL_ATTEMPTS {
            if self.cancel.is_cancelled() {
                return Err("Capture cancelled".to_owned());
            }
            if self.remote_process_stopped(pid)? {
                return Ok(true);
            }
            std::thread::sleep(REMOTE_STOP_POLL_DELAY);
        }
        Ok(false)
    }

    pub(super) fn wait_for_graceful_stop(
        &self,
        pid: u32,
        timeout: Duration,
    ) -> Result<bool, String> {
        let started = std::time::Instant::now();
        loop {
            if self.cancel.is_cancelled() {
                return Err("Capture cancelled".to_owned());
            }
            if self.remote_process_stopped(pid)? {
                return Ok(true);
            }
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Ok(false);
            }
            std::thread::sleep(REMOTE_STOP_POLL_DELAY.min(remaining));
        }
    }

    pub(super) fn transfer_trace(&self, destination: &Path) -> Result<u64, String> {
        let expected = self.remote_trace_size()?;
        let mut arguments = self.base_arguments();
        arguments.push("pull".into());
        arguments.push(self.remote.trace.clone().into());
        arguments.push(destination.as_os_str().to_owned());
        // Only pull diagnostics count against ProcessOutput's allocation limit;
        // the trace itself is streamed to disk by ADB.
        receive_trace_file(destination, expected, &self.cancel, || {
            let output = self
                .run(arguments, ADB_TRANSFER_TIMEOUT, SHELL_OUTPUT_LIMIT)
                .map_err(|error| format!("Trace file transfer failed: {error}"))?;
            if !output.status.success() {
                return Err("Unable to pull the captured trace from the device".to_owned());
            }
            let after = self.remote_trace_size()?;
            if after != expected {
                let local = std::fs::symlink_metadata(destination)
                    .map(|metadata| metadata.len().to_string())
                    .unwrap_or_else(|_| "unavailable".to_owned());
                return Err(format!(
                    "Device trace changed during transfer: before={expected} bytes, after={after} bytes, local={local} bytes; no capture was accepted"
                ));
            }
            Ok(())
        })
    }

    pub(super) fn remote_trace_size(&self) -> Result<u64, String> {
        let remote = self.run(
            self.with_arguments(&["shell", "stat", "-c", "%s", &self.remote.trace]),
            ADB_SHORT_TIMEOUT,
            SHELL_OUTPUT_LIMIT,
        )?;
        if !remote.status.success() {
            return Err("Unable to inspect the captured trace on the device".to_owned());
        }
        parse_trace_transfer_size(&remote.stdout)
    }

    pub(super) fn confirm_supervised_exit(&self) -> Result<(), String> {
        let command = format!(
            "if [ -f {} ]; then cat {}; else echo pending; fi",
            self.remote.exit_status, self.remote.exit_status,
        );
        // /proc disappears just before the supervisor's wait returns. Allow
        // that short handoff, but never infer success from a missing status.
        for _ in 0..REMOTE_STOP_POLL_ATTEMPTS {
            let output = self.shell(&command, ADB_SHORT_TIMEOUT)?;
            if !output.status.success() {
                return Err("Unable to read the Perfetto exit status".to_owned());
            }
            match parse_custom_exit_status(&output.stdout)? {
                Some(0) => return Ok(()),
                Some(code) => {
                    return Err(format!("Perfetto capture failed (exit code {code})"));
                }
                None => std::thread::sleep(REMOTE_STOP_POLL_DELAY),
            }
        }
        Err("The Perfetto process exited without a confirmed exit status".to_owned())
    }

    pub(super) fn capture_failure(&self, error: &str) -> String {
        let mut message = error.to_owned();
        let command = format!("tail -c 8192 {}", self.remote.log);
        match self.shell(&command, ADB_SHORT_TIMEOUT) {
            Ok(output) if output.status.success() => {
                let detail = diagnostic_text(&output.stdout, 2048);
                if !detail.is_empty() {
                    message.push_str(&format!(". Perfetto diagnostics: {detail}"));
                } else {
                    message.push_str(". Perfetto produced no diagnostic output");
                }
            }
            _ => message.push_str(". Perfetto diagnostics could not be read"),
        }
        message.push_str(&format!(
            ". Retained device config {}, PID {}, log {}, exit status {}",
            self.remote.config, self.remote.pid, self.remote.log, self.remote.exit_status,
        ));
        message.push_str(&format!(
            ". Device cleanup was skipped; the recovery path is {} on device {}",
            self.remote.trace, self.serial,
        ));
        message
    }

    pub(super) fn cleanup_device_files(&self) {
        let abort_path = format!("{}.abort", self.remote.pid);
        let accepted_path = format!("{}.accepted", self.remote.pid);
        let pending_exit_path = format!("{}.tmp", self.remote.exit_status);
        let _ = self.run(
            self.with_arguments(&[
                "shell",
                "rm",
                "-f",
                &self.remote.config,
                &self.remote.trace,
                &self.remote.pid,
                &self.remote.log,
                &self.remote.exit_status,
                &abort_path,
                &accepted_path,
                &pending_exit_path,
            ]),
            ADB_SHORT_TIMEOUT,
            SHELL_OUTPUT_LIMIT,
        );
    }
}

pub(super) fn parse_custom_exit_status(output: &[u8]) -> Result<Option<u8>, String> {
    let text = std::str::from_utf8(output)
        .map_err(|_| "The Perfetto exit status is invalid".to_owned())?
        .trim();
    if text == "pending" || text.is_empty() {
        return Ok(None);
    }
    if let Some(code) = text.strip_prefix("logger_failed:")
        && code.parse::<u8>().is_ok_and(|code| code != 0)
    {
        return Err(format!(
            "The Perfetto diagnostic logger failed (exit code {code}); the client exit status is retained in the .exit.tmp artifact"
        ));
    }
    if text.bytes().all(|byte| byte.is_ascii_digit())
        && let Ok(code) = text.parse()
    {
        return Ok(Some(code));
    }
    Err("The Perfetto exit status is invalid".to_owned())
}

pub(super) fn diagnostic_text(output: &[u8], limit: usize) -> String {
    let text = String::from_utf8_lossy(output)
        .lines()
        .map(|line| {
            line.chars()
                .filter(|character| !character.is_control())
                .collect::<String>()
        })
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
    let length = text.chars().count();
    if length > limit {
        // CLI argument errors precede usage; runtime failures often come last.
        let tail_length = limit / 2;
        format!(
            "{} [truncated] {}",
            text.chars().take(limit - tail_length).collect::<String>(),
            text.chars().skip(length - tail_length).collect::<String>()
        )
    } else {
        text
    }
}

pub(super) fn confirmed_remote_stop(output: &ProcessOutput) -> Result<bool, String> {
    if output.status.success() {
        match output.stdout.as_slice() {
            b"stopped\n" | b"stopped\r\n" => return Ok(true),
            b"running\n" | b"running\r\n" => return Ok(false),
            _ => {}
        }
    }
    let stdout = String::from_utf8_lossy(&output.stdout)
        .chars()
        .take(160)
        .collect::<String>();
    let stderr = String::from_utf8_lossy(&output.stderr)
        .chars()
        .take(160)
        .collect::<String>();
    Err(format!(
        "Unable to confirm Perfetto stopped: exit={:?}, state={stdout:?}, diagnostic={stderr:?}",
        output.status.code(),
    ))
}

pub(super) fn parse_trace_transfer_size(output: &[u8]) -> Result<u64, String> {
    let text = std::str::from_utf8(output)
        .map_err(|_| "The device returned an invalid trace file size".to_owned())?
        .trim();
    let size = text
        .bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| text.parse::<u64>().ok())
        .flatten()
        .ok_or_else(|| "The device returned an invalid trace file size".to_owned())?;
    validate_trace_transfer_size(size)?;
    Ok(size)
}

pub(super) fn validate_trace_transfer_size(size: u64) -> Result<(), String> {
    if size == 0 {
        Err("The captured trace is empty".to_owned())
    } else if size > aps_perfetto::MAX_TRACE_BYTES {
        Err("The captured trace exceeds the supported 8 GiB trace file limit".to_owned())
    } else {
        Ok(())
    }
}

pub(super) fn receive_trace_file(
    destination: &Path,
    expected: u64,
    cancel: &CancellationToken,
    pull: impl FnOnce() -> Result<(), String>,
) -> Result<u64, String> {
    validate_trace_transfer_size(expected)?;
    if cancel.is_cancelled() {
        return Err("Capture cancelled".to_owned());
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    // Reserve a new private destination, but do not hold its handle across ADB
    // pull: ADB may replace the placeholder inode, including on Windows.
    drop(options.open(destination).map_err(|_| {
        "Cannot reserve a new local trace file; check disk space and directory permissions"
            .to_owned()
    })?);
    let result = (|| {
        pull()?;
        if cancel.is_cancelled() {
            return Err("Capture cancelled".to_owned());
        }
        let metadata = std::fs::symlink_metadata(destination)
            .map_err(|_| "Unable to inspect the pulled trace file".to_owned())?;
        if metadata.is_symlink() || !metadata.is_file() || metadata.len() != expected {
            return Err(format!(
                "The trace transfer is incomplete or the local file changed: expected={expected} bytes, actual={} bytes, regular={}, symlink={}",
                metadata.len(),
                metadata.is_file(),
                metadata.is_symlink(),
            ));
        }
        Ok(metadata.len())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(destination);
    }
    result
}

pub(super) fn perfetto_start_error(output: &ProcessOutput) -> String {
    let mut diagnostics = String::from_utf8_lossy(&output.stderr)
        .lines()
        .chain(String::from_utf8_lossy(&output.stdout).lines())
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| !line.chars().all(|character| character.is_ascii_digit()))
        .map(|line| {
            line.chars()
                .filter(|character| !character.is_control())
                .collect::<String>()
        })
        .collect::<Vec<_>>();
    diagnostics.dedup();
    let detail = diagnostics.join(" | ");
    let detail = if detail.is_empty() {
        "The device returned no diagnostic output".to_owned()
    } else {
        detail.chars().take(512).collect()
    };
    match output.status.code() {
        Some(code) => format!("Perfetto could not start the capture (exit code {code}): {detail}"),
        None => format!("Perfetto could not start the capture: {detail}"),
    }
}

pub(super) fn sanitized_process_error(error: ProcessError) -> String {
    match error {
        ProcessError::Cancelled => "Capture cancelled".to_owned(),
        ProcessError::Timeout => "The ADB command timed out".to_owned(),
        ProcessError::OutputLimit(_) => {
            "ADB command diagnostic output exceeded its limit".to_owned()
        }
        ProcessError::OutputNotClosed => {
            "The ADB command exited but did not close its output".to_owned()
        }
        _ => "The ADB command could not be executed".to_owned(),
    }
}

pub(super) fn capture_start_blocking(
    serial: String,
    config: CaptureConfig,
    data_dir: PathBuf,
    cancel: CancellationToken,
    capability_query_failed: bool,
) -> Result<ActiveCapture, String> {
    config.validate()?;
    let adb = AdbRunner::location(serial.clone(), cancel.clone())?;
    let config_text = build_config_text(&config);
    let captures_dir = data_dir.join(CAPTURE_CONFIG_PATH_SEGMENT);
    std::fs::create_dir_all(&captures_dir)
        .map_err(|_| "The capture artifact directory is unavailable".to_owned())?;
    let host_config = captures_dir.join(format!("{}.pbtxt", unique_id("config")));
    std::fs::write(&host_config, config_text)
        .map_err(|_| "Unable to stage the capture config locally".to_owned())?;
    let result: Result<ActiveCapture, String> = (|| {
        adb.push_config(&host_config)?;
        let started_unix_ms = unix_ms();
        let start_requested = std::time::Instant::now();
        let pid = adb.start_capture()?;
        let automatic_delay = automatic_completion_delay(&config)
            .map(|delay| delay.saturating_sub(start_requested.elapsed()));
        let (device_model, android_sdk) = adb.device_info();
        Ok(ActiveCapture {
            executable: adb.executable.clone(),
            serial,
            pid,
            config: config.clone(),
            started_unix_ms,
            device_model,
            android_sdk,
            capability_query_failed,
            automatic_delay,
            remote: adb.remote.clone(),
            stop_confirmed: Arc::new(AtomicBool::new(false)),
            stop_signal_sent: Arc::new(AtomicBool::new(false)),
            manual_stop_requested: Arc::new(AtomicBool::new(false)),
        })
    })();
    match result {
        Ok(active) => {
            let _ = std::fs::remove_file(&host_config);
            Ok(active)
        }
        Err(error) => Err(format!(
            "{error}. Startup artifacts were retained: device trace {}, device config {} on {}; local config {}",
            adb.remote.trace,
            adb.remote.config,
            adb.serial,
            host_config.display(),
        )),
    }
}

/// Send at most one graceful stop for this owned handle, including retries.
/// Perfetto resets its SIGTERM handler after the first signal (SA_RESETHAND);
/// sending it again can kill the client during final flush/readback.
pub(super) fn confirm_capture_stopped(
    adb: &AdbRunner,
    active: &ActiveCapture,
    request_remote_stop: bool,
    timeout: Duration,
) -> Result<(), String> {
    if request_remote_stop {
        active.manual_stop_requested.store(true, Ordering::Release);
    }
    if active.stop_confirmed.load(Ordering::Acquire) {
        return Ok(());
    }
    if !request_remote_stop {
        if adb.wait_for_remote_stop(active.pid)? {
            active.stop_confirmed.store(true, Ordering::Release);
            return Ok(());
        }
        return Err(
            "Capture is still running; automatic completion did not send a stop signal".to_owned(),
        );
    }
    // Mark before invoking ADB. On transport failure delivery is unknown, so
    // retries must observe this same session rather than risk a second signal.
    if !active.stop_signal_sent.swap(true, Ordering::AcqRel) {
        adb.kill("-TERM", active.pid)?;
    }
    if !adb.wait_for_graceful_stop(active.pid, timeout)? {
        return Err(format!(
            "Perfetto is still finalizing after {} seconds; no repeated stop signal or force kill was sent. The owned session remains tracked",
            timeout.as_secs()
        ));
    }
    active.stop_confirmed.store(true, Ordering::Release);
    Ok(())
}

pub(super) fn complete_capture_blocking(
    active: ActiveCapture,
    request_remote_stop: bool,
    data_dir: PathBuf,
    cancel: CancellationToken,
    language: Language,
) -> Result<CaptureOutput, String> {
    let mut adb = AdbRunner::new(active.executable.clone(), active.serial.clone(), cancel);
    adb.remote = active.remote.clone();
    let stopped = confirm_capture_stopped(
        &adb,
        &active,
        request_remote_stop,
        REMOTE_GRACEFUL_STOP_TIMEOUT,
    );
    stopped.map_err(|error| adb.capture_failure(&error))?;
    adb.confirm_supervised_exit()
        .map_err(|error| adb.capture_failure(&error))?;

    let captures_dir = data_dir.join(CAPTURE_CONFIG_PATH_SEGMENT);
    std::fs::create_dir_all(&captures_dir)
        .map_err(|_| adb.capture_failure("The capture artifact directory is unavailable"))?;
    let artifact_id = unique_id("artifact");
    let trace_path = captures_dir.join(format!("{artifact_id}.pftrace"));
    let trace_size_bytes = adb
        .transfer_trace(&trace_path)
        .map_err(|error| adb.capture_failure(&error))?;
    adb.cleanup_device_files();
    let finished_unix_ms = unix_ms();
    let duration_nanos = finished_unix_ms
        .saturating_sub(active.started_unix_ms)
        .saturating_mul(1_000_000);

    let manually_stopped = active.manual_stop_requested.load(Ordering::Acquire);
    let inspection =
        super::capture_config::preflight(&build_config_text(&active.config), None, None);
    let mut report = super::capture_report::inspect(
        &trace_path,
        &inspection.data_sources,
        if manually_stopped {
            None
        } else {
            inspection.duration_ms
        },
        &adb.cancel,
    );
    mark_startup_unconfirmed(&mut report);
    if manually_stopped {
        report.messages.push(
            "Capture was stopped manually; configured duration was not a completeness requirement"
                .to_owned(),
        );
    }
    match super::capture_report::write_report(&trace_path, &report) {
        Ok(path) => report.report_path = Some(path),
        Err(error) => {
            report.status = super::capture_report::IntegrityStatus::Unverified;
            report
                .messages
                .push(format!("Unable to persist integrity report: {error}"));
        }
    }
    let status_key = match report.status {
        super::capture_report::IntegrityStatus::Verified => TextKey::TraceCaptureIntegrityPassed,
        super::capture_report::IntegrityStatus::Issues => TextKey::TraceCaptureIntegrityIssues,
        super::capture_report::IntegrityStatus::Unverified => {
            TextKey::TraceCaptureIntegrityUnverified
        }
    };
    let integrity = CaptureIntegritySummary {
        status: language.text(status_key).to_owned(),
        messages: report.messages.clone(),
        report_path: report.report_path.clone(),
    };

    let mut warnings = Vec::new();
    let mut limitations = Vec::new();
    limitations.extend(report.messages.iter().take(24).cloned());
    if let Some(path) = &report.report_path {
        limitations.push(format!("Integrity report: {}", path.display()));
    }
    if active.device_model.trim().is_empty() || active.device_model == "unknown" {
        warnings.push("The target did not report a device model".to_owned());
    }
    if active.android_sdk == 0 {
        warnings.push("The target did not report an Android SDK level".to_owned());
    }
    if active.capability_query_failed {
        limitations.push(
            "Perfetto data-source availability was not verified; the trace uses the requested config"
                .to_owned(),
        );
    }
    if trace_size_bytes == 0 {
        limitations.push("The captured trace is empty".to_owned());
    }

    let display_name = if active.config.template == CaptureTemplate::Custom {
        language.text(active.config.template.label()).to_owned()
    } else {
        active
            .config
            .target_package
            .clone()
            .filter(|target| !target.trim().is_empty())
            .unwrap_or_else(|| language.text(active.config.template.label()).to_owned())
    };
    let mut summary = if active.config.template == CaptureTemplate::Custom {
        format!(
            "{} · {} ms · {} KiB · {} sources",
            language.text(active.config.template.label()),
            inspection
                .duration_ms
                .map(|duration| duration.to_string())
                .unwrap_or_else(|| "manual".to_owned()),
            inspection.total_buffer_kb,
            inspection.data_sources.len()
        )
    } else {
        format!(
            "{} · {} s · {} MB",
            language.text(active.config.template.label()),
            active.config.duration_seconds,
            active.config.buffer_size_kb / 1_024
        )
    };
    if let Some(target) = active.config.target_package.as_deref().filter(|target| {
        !target.trim().is_empty() && active.config.template != CaptureTemplate::Custom
    }) {
        summary.push_str(" · ");
        summary.push_str(target);
    }
    Ok(CaptureOutput {
        session_id: unique_id("session"),
        artifact_id,
        display_name,
        trace_path,
        duration_nanos,
        captured_unix_ms: active.started_unix_ms,
        device_model: active.device_model,
        android_sdk: active.android_sdk,
        trace_size_bytes,
        completeness_label: integrity.status.clone(),
        limitations,
        warnings,
        config_summary: Some(summary),
        integrity,
    })
}

pub(super) fn mark_startup_unconfirmed(report: &mut super::capture_report::IntegrityReport) {
    if report.status == super::capture_report::IntegrityStatus::Verified {
        report.status = super::capture_report::IntegrityStatus::Unverified;
        report
            .messages
            .retain(|message| message != "Available checks passed.");
    }
    report.messages.push(STARTUP_UNCONFIRMED.to_owned());
}

pub(super) fn detect_capabilities_blocking(
    serial: String,
    cancel: CancellationToken,
) -> DeviceCapabilities {
    let Ok(adb) = AdbRunner::location(serial, cancel) else {
        return DeviceCapabilities {
            query_error: Some("Android SDK platform-tools ADB was not found".to_owned()),
            ..DeviceCapabilities::default()
        };
    };
    let mut android_sdk = 0;
    let mut build_type = "unknown".to_owned();
    match adb.shell(DEVICE_BUILD_COMMAND, ADB_SHORT_TIMEOUT) {
        Ok(output) if output.status.success() => {
            (android_sdk, build_type) = parse_build_properties(&output.stdout);
        }
        _ => {
            return DeviceCapabilities {
                android_sdk,
                build_type,
                query_error: Some("Unable to read Android build properties".to_owned()),
                ..DeviceCapabilities::default()
            };
        }
    }
    let query = adb.run(
        adb.with_arguments(&PERFETTO_QUERY_ARGUMENTS),
        ADB_QUERY_TIMEOUT,
        SHELL_OUTPUT_LIMIT,
    );
    let mut capabilities = match query {
        Ok(output) if output.status.success() => DeviceCapabilities {
            android_sdk,
            build_type,
            data_source_names: parse_perfetto_data_source_names(&String::from_utf8_lossy(
                &output.stdout,
            )),
            query_error: None,
            ..DeviceCapabilities::default()
        },
        Ok(_) => DeviceCapabilities {
            android_sdk,
            build_type,
            query_error: Some("Perfetto is unavailable on this device".to_owned()),
            ..DeviceCapabilities::default()
        },
        Err(error) => DeviceCapabilities {
            android_sdk,
            build_type,
            query_error: Some(error),
            ..DeviceCapabilities::default()
        },
    };
    match adb.run(
        adb.with_arguments(&["shell", "atrace", "--list_categories"]),
        ADB_QUERY_TIMEOUT,
        SHELL_OUTPUT_LIMIT,
    ) {
        Ok(output) if output.status.success() => {
            capabilities.atrace_categories =
                parse_atrace_categories(&String::from_utf8_lossy(&output.stdout));
            if capabilities.atrace_categories.is_empty() {
                capabilities.category_query_error =
                    Some("The device returned no atrace categories".to_owned());
            }
        }
        Ok(_) => {
            capabilities.category_query_error = Some("Unable to query atrace categories".to_owned())
        }
        Err(error) => capabilities.category_query_error = Some(error),
    }
    capabilities
}
