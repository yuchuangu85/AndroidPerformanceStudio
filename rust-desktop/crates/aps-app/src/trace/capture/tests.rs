use super::config_tests::custom;
use super::*;

const CAPTURE_SOURCE: &str = concat!(
    include_str!("types.rs"),
    "
",
    include_str!("textproto.rs"),
    "
",
    include_str!("adb_runner.rs"),
    "
",
    include_str!("session.rs"),
    "
#[cfg(test)]
mod tests",
);

#[::core::prelude::v1::test]
fn preparing_exposes_stop_and_keeps_the_launch_tracked_until_it_returns() {
    for stop_requested in [false, true] {
        let mut capture = Capture::new(None);
        capture.state = CaptureState::Preparing {
            stop_requested: false,
        };
        assert!(capture.state.in_progress());
        assert!(capture.state.shows_stop_button());
        assert!(!capture.state.stop_requested());
        if stop_requested {
            assert!(capture.state.request_startup_stop());
            assert!(capture.state.request_startup_stop());
            assert!(capture.state.stop_requested());
        }
        assert!(!capture.cancel.is_cancelled());
        let remote = RemoteCapturePaths::new();
        let expected_path = remote.trace.clone();
        let requested = capture.accept_started_capture(ActiveCapture {
            executable: PathBuf::from("adb"),
            serial: "serial".to_owned(),
            pid: 1234,
            config: CaptureConfig::new(CaptureTemplate::FullCapture),
            started_unix_ms: 42,
            device_model: "fixture".to_owned(),
            android_sdk: 37,
            capability_query_failed: false,
            automatic_delay: None,
            remote,
            stop_confirmed: Arc::new(AtomicBool::new(false)),
            stop_signal_sent: Arc::new(AtomicBool::new(false)),
            manual_stop_requested: Arc::new(AtomicBool::new(false)),
        });
        assert_eq!(requested, stop_requested);
        assert_eq!(capture.active.as_ref().unwrap().pid, 1234);
        assert_eq!(capture.active.as_ref().unwrap().remote.trace, expected_path);
        assert_eq!(
            capture.state,
            CaptureState::Recording {
                started_unix_ms: 42
            }
        );
        assert!(!capture.cancel.is_cancelled());
    }
    for mut state in [
        CaptureState::Idle,
        CaptureState::Pulling,
        CaptureState::Completed {
            trace_path: PathBuf::from("trace"),
            size_bytes: 1,
        },
        CaptureState::Failed("failure".to_owned()),
    ] {
        assert!(!state.request_startup_stop());
        assert!(!state.shows_stop_button());
        assert!(!state.stop_requested());
    }
    let mut recording = CaptureState::Recording {
        started_unix_ms: 42,
    };
    assert!(recording.shows_stop_button());
    assert!(!recording.request_startup_stop());
}

#[::core::prelude::v1::test]
fn queued_startup_stop_is_completed_before_scheduling_any_auto_stop() {
    let source = CAPTURE_SOURCE;
    let implementation = source.split("#[cfg(test)]\nmod tests").next().unwrap();
    let accepted = implementation
        .split("let stop_requested = this.capture.accept_started_capture(active);")
        .nth(1)
        .unwrap();
    assert!(accepted.starts_with("\n                        if stop_requested {\n                            this.capture.begin_completion(true, cx);\n                        } else {\n                            this.capture.observe_supervised_completion(generation, cx);"));
    let stop = implementation
        .split("pub(in crate::trace) fn stop(")
        .nth(1)
        .unwrap()
        .split("/// Cancels")
        .next()
        .unwrap();
    assert!(stop.contains("self.state.request_startup_stop()"));
    assert!(!stop.contains("cancel.cancel()"));
    assert!(!stop.contains("active = None"));
}

fn owned_stop_fixture(executable: PathBuf) -> ActiveCapture {
    ActiveCapture {
        executable,
        serial: "serial".to_owned(),
        pid: 1234,
        config: custom(
            "buffers { size_kb: 1024 } duration_ms: 1000 data_sources { config { name: \"linux.ftrace\" } }",
        ),
        started_unix_ms: 42,
        device_model: "fixture".to_owned(),
        android_sdk: 37,
        capability_query_failed: false,
        automatic_delay: None,
        remote: RemoteCapturePaths::new(),
        stop_confirmed: Arc::new(AtomicBool::new(false)),
        stop_signal_sent: Arc::new(AtomicBool::new(false)),
        manual_stop_requested: Arc::new(AtomicBool::new(false)),
    }
}

#[cfg(unix)]
#[::core::prelude::v1::test]
fn manual_stop_allows_flush_longer_than_five_seconds_without_a_second_signal() {
    use std::os::unix::fs::PermissionsExt;
    let root = TransferTestDirectory::new();
    let executable = root.0.join("fake adb");
    std::fs::write(
        &executable,
        r#"#!/bin/sh
set -eu
root=$(dirname "$0")
printf '%s\n' "$*" >> "$root/calls.log"
if [ "$3" = shell ] && [ "$#" -eq 4 ]; then
  case "$4" in
    *'kill -TERM 1234'*) printf 'TERM\n' >> "$root/signals.log" ;;
    *'/proc/1234'*)
      count=0
      if [ -f "$root/polls" ]; then count=$(cat "$root/polls"); fi
      count=$((count + 1)); printf '%s\n' "$count" > "$root/polls"
      if [ "$count" -le 23 ]; then printf 'running\n'; else printf 'stopped\n'; fi ;;
    *'echo pending'*) printf '0\n' ;;
    *) exit 90 ;;
  esac
elif [ "$3" = shell ] && [ "$4" = stat ]; then printf '4\n'
elif [ "$3" = pull ]; then printf data > "$5"
elif [ "$3" = shell ] && [ "$4" = rm ]; then exit 0
else exit 91
fi
"#,
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let active = owned_stop_fixture(executable);
    let retained = active.clone();
    let started = std::time::Instant::now();
    let output = complete_capture_blocking(
        active,
        true,
        root.0.clone(),
        CancellationToken::new(),
        Language::English,
    )
    .unwrap();
    assert!(started.elapsed() > Duration::from_secs(5));
    assert_eq!(
        std::fs::read_to_string(root.0.join("signals.log")).unwrap(),
        "TERM\n"
    );
    assert!(
        !std::fs::read_to_string(root.0.join("calls.log"))
            .unwrap()
            .contains("-KILL")
    );
    assert!(retained.stop_confirmed.load(Ordering::Acquire));
    assert!(retained.manual_stop_requested.load(Ordering::Acquire));
    assert_eq!(output.trace_size_bytes, 4);
    assert!(
        output
            .integrity
            .messages
            .iter()
            .any(|message| message.contains("stopped manually"))
    );
}

#[cfg(unix)]
#[::core::prelude::v1::test]
fn uncertain_stops_keep_the_handle_and_retries_never_send_another_signal() {
    use std::os::unix::fs::PermissionsExt;
    for failure in ["timeout", "probe", "delivery"] {
        let root = TransferTestDirectory::new();
        let executable = root.0.join("fake adb");
        std::fs::write(
            &executable,
            format!(
                r#"#!/bin/sh
set -eu
root=$(dirname "$0")
printf '%s\n' "$*" >> "$root/calls.log"
case "$4" in
  *'kill -TERM 1234'*)
    printf 'TERM\n' >> "$root/signals.log"
    if [ '{failure}' = delivery ]; then exit 1; fi ;;
  *'/proc/1234'*)
    if [ '{failure}' = probe ]; then exit 1; fi
    printf 'running\n' ;;
  *) exit 90 ;;
esac
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut capture = Capture::new(None);
        let active = owned_stop_fixture(executable.clone());
        let cloned = active.clone();
        let mut adb = AdbRunner::new(executable, "serial".to_owned(), CancellationToken::new());
        adb.remote = active.remote.clone();
        let error = confirm_capture_stopped(&adb, &active, true, Duration::ZERO).unwrap_err();
        capture.accept_started_capture(active);
        capture.apply_completion_failure(error.clone());
        assert!(capture.active.is_some());
        assert!(matches!(capture.state, CaptureState::Recording { .. }));
        assert!(capture.runtime_notice.as_ref().unwrap().contains(&error));
        assert!(!capture.clear_recovered_observation_warning());
        assert!(capture.runtime_notice.as_ref().unwrap().contains(&error));
        assert!(cloned.stop_signal_sent.load(Ordering::Acquire));
        assert!(!cloned.stop_confirmed.load(Ordering::Acquire));
        assert!(confirm_capture_stopped(&adb, &cloned, true, Duration::ZERO).is_err());
        assert_eq!(
            std::fs::read_to_string(root.0.join("signals.log")).unwrap(),
            "TERM\n"
        );
        let calls = std::fs::read_to_string(root.0.join("calls.log")).unwrap();
        assert!(!calls.contains("-KILL"));
        assert!(!calls.contains(" pull "));
        assert!(!calls.contains(" rm "));
        // Once exit is confirmed, a real capture error remains fatal and
        // cannot be turned into a retry or successful capture.
        cloned.stop_confirmed.store(true, Ordering::Release);
        capture.apply_completion_failure("exit code 143".to_owned());
        assert!(capture.active.is_none());
        assert_eq!(
            capture.state,
            CaptureState::Failed("exit code 143".to_owned())
        );
    }
}

#[::core::prelude::v1::test]
fn recovered_observation_only_clears_transient_warnings_without_a_pending_stop() {
    let mut capture = Capture::new(None);
    capture.accept_started_capture(owned_stop_fixture(PathBuf::from("adb")));
    capture.runtime_notice = Some("transient ADB probe failure".to_owned());
    assert!(capture.clear_recovered_observation_warning());
    assert!(capture.runtime_notice.is_none());
}

fn startup_output(code: i32, stdout: &str, stderr: &str) -> ProcessOutput {
    #[cfg(unix)]
    let status = {
        use std::os::unix::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(code << 8)
    };
    #[cfg(windows)]
    let status = {
        use std::os::windows::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(code as u32)
    };
    ProcessOutput {
        status,
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

#[::core::prelude::v1::test]
fn supervisor_launch_requires_success_and_a_valid_pid() {
    assert_eq!(
        capture_start_result(&startup_output(0, "1234\n", "")).unwrap(),
        1234
    );
    for output in [
        startup_output(2, "", "Timeout waiting for all data sources to start"),
        startup_output(2, "0\n", "Timeout waiting for all data sources to start"),
        startup_output(1, "1234\n", "Timeout waiting for all data sources to start"),
        startup_output(2, "1234\n", "Failed to open the output file"),
        startup_output(1, "1234\n", "invalid config"),
    ] {
        assert!(capture_start_result(&output).is_err());
    }
}

#[::core::prelude::v1::test]
fn unconfirmed_startup_cannot_be_reported_as_integrity_passed() {
    let root = TransferTestDirectory::new();
    let mut report = super::super::capture_report::inspect(
        &root.0.join("missing.pftrace"),
        &[],
        None,
        &CancellationToken::new(),
    );
    report.status = super::super::capture_report::IntegrityStatus::Verified;
    report.messages = vec!["Available checks passed.".to_owned()];
    mark_startup_unconfirmed(&mut report);
    assert_eq!(
        report.status,
        super::super::capture_report::IntegrityStatus::Unverified
    );
    assert_eq!(report.messages, vec![STARTUP_UNCONFIRMED.to_owned()]);
    report.status = super::super::capture_report::IntegrityStatus::Issues;
    mark_startup_unconfirmed(&mut report);
    assert_eq!(
        report.status,
        super::super::capture_report::IntegrityStatus::Issues
    );
}

#[cfg(unix)]
#[::core::prelude::v1::test]
fn every_template_uses_supervised_launch_and_pulls_only_after_successful_exit() {
    use std::os::unix::fs::PermissionsExt;
    for template in CaptureTemplate::ALL {
        let root = TransferTestDirectory::new();
        let executable = root.0.join("fake adb");
        std::fs::write(
            &executable,
            r#"#!/bin/sh
set -eu
root=$(dirname "$0")
if [ "$3" = 'shell' ] && [ "$#" -eq 4 ]; then
  case "$4" in
    umask*)
      case "$4" in *'--background'*) exit 92 ;; esac
      printf '1234\n' ;;
    *'echo pending'*) touch "$root/exit-confirmed"; printf '0\n' ;;
    *'/proc/1234'*) exit 93 ;;
    *) exit 90 ;;
  esac
elif [ "$3" = 'shell' ] && [ "$4" = 'stat' ]; then
  test -f "$root/exit-confirmed"
  printf '4\n'
elif [ "$3" = 'pull' ]; then
  test -f "$root/exit-confirmed"
  printf 'data' > "$5"
elif [ "$3" = 'shell' ] && [ "$4" = 'rm' ]; then
  exit 0
else
  exit 91
fi
"#,
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let adb = AdbRunner::new(
            executable.clone(),
            "serial".to_owned(),
            CancellationToken::new(),
        );
        let pid = adb.start_capture().unwrap_or_else(|error| {
            panic!("{template:?}: {error}");
        });
        let mut config = CaptureConfig::new(template);
        config.duration_seconds = 1;
        config.enabled_probes = Some([Probe::CpuScheduling].into_iter().collect());
        let output = complete_capture_blocking(
            ActiveCapture {
                executable,
                serial: "serial".to_owned(),
                pid,
                config,
                started_unix_ms: 0,
                device_model: "fixture".to_owned(),
                android_sdk: 34,
                capability_query_failed: false,
                automatic_delay: Some(Duration::ZERO),
                remote: adb.remote.clone(),
                stop_confirmed: Arc::new(AtomicBool::new(true)),
                stop_signal_sent: Arc::new(AtomicBool::new(false)),
                manual_stop_requested: Arc::new(AtomicBool::new(false)),
            },
            true,
            root.0.clone(),
            CancellationToken::new(),
            Language::English,
        )
        .unwrap();
        assert_eq!(output.trace_size_bytes, 4);
        assert_eq!(
            output.integrity.status,
            Language::English.text(TextKey::TraceCaptureIntegrityUnverified)
        );
        assert!(
            output
                .integrity
                .messages
                .iter()
                .any(|message| message == STARTUP_UNCONFIRMED)
        );
    }
}

#[::core::prelude::v1::test]
fn custom_exit_status_requires_an_explicit_bounded_code() {
    assert_eq!(parse_custom_exit_status(b"0\n"), Ok(Some(0)));
    assert_eq!(parse_custom_exit_status(b"137\r\n"), Ok(Some(137)));
    assert_eq!(parse_custom_exit_status(b"255\n"), Ok(Some(255)));
    assert_eq!(parse_custom_exit_status(b"pending\n"), Ok(None));
    assert_eq!(parse_custom_exit_status(b""), Ok(None));
    assert!(
        parse_custom_exit_status(b"logger_failed:1\n")
            .unwrap_err()
            .contains("diagnostic logger failed")
    );
    for invalid in [b"-1".as_slice(), b"256", b"0\n1", b"abc", b"\xff"] {
        assert!(parse_custom_exit_status(invalid).is_err());
    }
    assert_eq!(
        diagnostic_text(b"failed\r\nreason\0\n", 100),
        "failed | reason"
    );
    let verbose = format!("{}\nterminal error", "warning\n".repeat(500));
    assert!(diagnostic_text(verbose.as_bytes(), 2048).ends_with("terminal error"));
    assert!(diagnostic_text(verbose.as_bytes(), 2048).contains("[truncated]"));
}

#[::core::prelude::v1::test]
fn diagnostic_preview_keeps_the_initial_error_and_terminal_context() {
    let error = "perfetto: unrecognized option '--no-clobber'";
    let verbose = format!(
        "{error}\n{}terminal error",
        "usage documentation\n".repeat(500)
    );
    let preview = diagnostic_text(verbose.as_bytes(), 2048);
    assert!(preview.contains(error), "{preview}");
    assert!(preview.ends_with("terminal error"));
    assert!(preview.contains("[truncated]"));
    assert!(preview.chars().count() <= 2048 + " [truncated] ".len());

    let unicode = format!("初始错误{}最终错误", "诊断".repeat(100));
    let preview = diagnostic_text(unicode.as_bytes(), 64);
    assert!(preview.starts_with("初始错误"));
    assert!(preview.ends_with("最终错误"));
    assert_eq!(preview.chars().count(), 64 + " [truncated] ".len());
}

#[cfg(unix)]
#[::core::prelude::v1::test]
fn capture_failure_keeps_diagnostics_and_never_accepts_nonzero_output() {
    use std::os::unix::fs::PermissionsExt;
    for (template, status, size, expected) in [
        (CaptureTemplate::FullCapture, "7", "4", "exit code 7"),
        (CaptureTemplate::SystemOverview, "143", "4", "exit code 143"),
        (CaptureTemplate::Custom, "0", "0", "captured trace is empty"),
        (
            CaptureTemplate::AppPerformance,
            "invalid",
            "4",
            "exit status is invalid",
        ),
    ] {
        let root = TransferTestDirectory::new();
        let executable = root.0.join("fake adb");
        std::fs::write(
            &executable,
            format!(
                r#"#!/bin/sh
set -eu
printf '%s\n' "$*" >> "$(dirname "$0")/calls.log"
if [ "$3" = shell ] && [ "$#" -eq 4 ]; then
  case "$4" in
    *'echo pending'*) printf '%s\n' '{status}' ;;
    'tail -c 8192 '*) printf 'Disconnected from the traced service\n' ;;
    *) exit 90 ;;
  esac
elif [ "$3" = shell ] && [ "$4" = stat ]; then
  printf '%s\n' '{size}'
else
  exit 91
fi
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let remote = RemoteCapturePaths::new();
        let expected_log = remote.log.clone();
        let expected_trace = remote.trace.clone();
        let result = complete_capture_blocking(
            ActiveCapture {
                executable,
                serial: "serial".to_owned(),
                pid: 1234,
                config: CaptureConfig::new(template),
                started_unix_ms: 0,
                device_model: "fixture".to_owned(),
                android_sdk: 34,
                capability_query_failed: false,
                automatic_delay: None,
                remote,
                stop_confirmed: Arc::new(AtomicBool::new(true)),
                stop_signal_sent: Arc::new(AtomicBool::new(false)),
                manual_stop_requested: Arc::new(AtomicBool::new(false)),
            },
            false,
            root.0.clone(),
            CancellationToken::new(),
            Language::English,
        );
        let error = result.unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert!(
            error.contains("Disconnected from the traced service"),
            "{error}"
        );
        assert!(error.contains(&expected_log));
        assert!(error.contains(&expected_trace));
        assert!(error.contains("Device cleanup was skipped"));
        let calls = std::fs::read_to_string(root.0.join("calls.log")).unwrap();
        assert!(!calls.contains(" pull "));
        assert!(!calls.contains(" rm "));
    }
}

#[cfg(unix)]
#[::core::prelude::v1::test]
fn custom_supervisor_survives_launcher_exit_and_records_the_actual_child() {
    use std::os::unix::fs::PermissionsExt;
    for logger_fails in [false, true] {
        let root = TransferTestDirectory::new();
        if logger_fails {
            let tail = root.0.join("tail");
            std::fs::write(&tail, "#!/bin/sh\ncat >/dev/null\nexit 9\n").unwrap();
            std::fs::set_permissions(&tail, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let executable = root.0.join("perfetto");
        std::fs::write(
            &executable,
            r#"#!/bin/sh
printf '%s\n' "$$" > "$APS_TEST_CHILD_PID"
IFS= read -r config
[ "$config" = 'config from stdin' ] || exit 91
sleep 0.3
printf 'child failed after the launcher exited\n' >&2
exit 7
"#,
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let remote = RemoteCapturePaths {
            config: root.0.join("config").to_string_lossy().into_owned(),
            trace: root.0.join("trace").to_string_lossy().into_owned(),
            pid: root.0.join("pid").to_string_lossy().into_owned(),
            log: root.0.join("log").to_string_lossy().into_owned(),
            exit_status: root.0.join("exit").to_string_lossy().into_owned(),
        };
        std::fs::write(&remote.config, "config from stdin\n").unwrap();
        let child_pid_path = root.0.join("actual-pid");
        let mut request = ProcessRequest::new("/bin/sh");
        request.arguments = vec!["-c".into(), remote.start_command().into()];
        request.environment.insert(
            "PATH".into(),
            format!("{}:/usr/bin:/bin", root.0.display()).into(),
        );
        request.environment.insert(
            "APS_TEST_CHILD_PID".into(),
            child_pid_path.as_os_str().to_owned(),
        );
        let output = ProcessRunner
            .run(&request, &CancellationToken::new())
            .unwrap();
        let started = capture_start_result(&output).unwrap();
        for _ in 0..100 {
            if std::fs::read(&remote.exit_status).is_ok_and(|text| !text.is_empty()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if logger_fails {
            assert_eq!(
                std::fs::read(&remote.exit_status).unwrap(),
                b"logger_failed:9\n"
            );
            assert_eq!(
                std::fs::read(format!("{}.tmp", remote.exit_status)).unwrap(),
                b"7\n"
            );
        } else {
            assert_eq!(std::fs::read(&remote.exit_status).unwrap(), b"7\n");
            assert_eq!(
                std::fs::read_to_string(&remote.log).unwrap(),
                "child failed after the launcher exited\n"
            );
        }
        assert_eq!(
            std::fs::read_to_string(child_pid_path)
                .unwrap()
                .trim()
                .parse::<u32>()
                .unwrap(),
            started
        );
    }
}

#[cfg(unix)]
#[::core::prelude::v1::test]
fn custom_supervisor_reaps_child_when_pid_publication_fails_or_is_late() {
    use std::os::unix::fs::PermissionsExt;
    for delayed in [false, true] {
        let root = TransferTestDirectory::new();
        let executable = root.0.join("perfetto");
        std::fs::write(&executable, "#!/bin/sh\nsleep 0.4\nexit 0\n").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        if delayed {
            let nohup = root.0.join("nohup");
            std::fs::write(&nohup, "#!/bin/sh\nsleep 0.2\nexec \"$@\"\n").unwrap();
            std::fs::set_permissions(&nohup, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let remote = RemoteCapturePaths {
            config: root.0.join("config").to_string_lossy().into_owned(),
            trace: root.0.join("trace").to_string_lossy().into_owned(),
            pid: root.0.join("pid").to_string_lossy().into_owned(),
            log: root.0.join("log").to_string_lossy().into_owned(),
            exit_status: root.0.join("exit").to_string_lossy().into_owned(),
        };
        std::fs::write(&remote.config, "test\n").unwrap();
        if !delayed {
            std::fs::create_dir(&remote.pid).unwrap();
        }
        let mut request = ProcessRequest::new("/bin/sh");
        request.arguments = vec![
            "-c".into(),
            remote
                .start_command()
                .replace("sleep 0.05", "sleep 0.001")
                .into(),
        ];
        request.environment.insert(
            "PATH".into(),
            format!("{}:/usr/bin:/bin", root.0.display()).into(),
        );
        let output = ProcessRunner
            .run(&request, &CancellationToken::new())
            .unwrap();
        assert!(capture_start_result(&output).is_err());
        for _ in 0..100 {
            if std::fs::read(&remote.exit_status)
                .is_ok_and(|text| parse_custom_exit_status(&text).is_ok_and(|code| code.is_some()))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let code = parse_custom_exit_status(&std::fs::read(&remote.exit_status).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(
            code, 125,
            "an unaccepted launch must exit before executing Perfetto"
        );
    }
}

#[cfg(unix)]
#[::core::prelude::v1::test]
fn custom_background_launch_without_a_pid_stays_failed() {
    use std::os::unix::fs::PermissionsExt;
    let root = TransferTestDirectory::new();
    let executable = root.0.join("fake adb");
    std::fs::write(
        &executable,
        r#"#!/bin/sh
set -eu
if [ "$3" = 'shell' ] && [ "$#" -eq 4 ]; then
  case "$4" in
    umask*) exit 0 ;;
    *'/proc/1234'*) printf 'stopped\n' ;;
    *) exit 90 ;;
  esac
else
  exit 1
fi
"#,
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let adb = AdbRunner::new(executable, "serial".to_owned(), CancellationToken::new());
    assert!(
        adb.start_capture()
            .unwrap_err()
            .contains("without returning a background process id")
    );
}

#[::core::prelude::v1::test]
fn automatic_completion_observes_exit_and_keeps_the_handle_on_probe_failure() {
    let source = CAPTURE_SOURCE;
    let implementation = source.split("#[cfg(test)]\nmod tests").next().unwrap();
    let observe = implementation
        .split("fn observe_supervised_completion(")
        .nth(1)
        .unwrap()
        .split("fn begin_completion(")
        .next()
        .unwrap();
    assert!(observe.contains("active.stop_confirmed.store(true, Ordering::Release)"));
    assert!(observe.contains("this.capture.begin_completion(false, cx)"));
    assert!(observe.contains("this.capture.runtime_notice"));
    assert!(!observe.contains(".kill("));
    assert!(!observe.contains("active = None"));
    assert!(!observe.contains("CaptureState::Failed"));
}

struct TransferTestDirectory(PathBuf);

impl TransferTestDirectory {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "aps-trace-transfer-{}-{}",
            std::process::id(),
            unique_id("test"),
        ));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for TransferTestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[::core::prelude::v1::test]
fn trace_file_sizes_use_the_trace_budget_not_the_process_output_budget() {
    for size in [
        1,
        MAX_OUTPUT_LIMIT as u64 + 1,
        aps_perfetto::MAX_TRACE_BYTES,
    ] {
        assert_eq!(
            parse_trace_transfer_size(format!("{size}\n").as_bytes()),
            Ok(size)
        );
    }
    assert!(
        parse_trace_transfer_size(b"0\n")
            .unwrap_err()
            .contains("empty")
    );
    assert!(
        parse_trace_transfer_size(format!("{}", aps_perfetto::MAX_TRACE_BYTES + 1).as_bytes())
            .unwrap_err()
            .contains("8 GiB"),
    );
    for text in ["", "-1", "+1", "12 bytes", "1\n2", "18446744073709551616"] {
        assert!(
            parse_trace_transfer_size(text.as_bytes()).is_err(),
            "{text:?}"
        );
    }
    assert!(parse_trace_transfer_size(&[0xff]).is_err());
}

#[::core::prelude::v1::test]
fn trace_transfer_accepts_a_file_larger_than_64_mib_without_buffering_it() {
    let root = TransferTestDirectory::new();
    let path = root.0.join("large trace.pftrace");
    let expected = MAX_OUTPUT_LIMIT as u64 + 1024;
    let bytes = receive_trace_file(&path, expected, &CancellationToken::new(), || {
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(expected)
            .unwrap();
        Ok(())
    })
    .unwrap();
    assert_eq!(bytes, expected);
    assert_eq!(std::fs::metadata(path).unwrap().len(), expected);
}

#[::core::prelude::v1::test]
fn trace_transfer_failures_remove_only_the_owned_partial_file() {
    let root = TransferTestDirectory::new();
    let path = root.0.join("partial.pftrace");
    for error in [
        "The ADB command timed out",
        "Capture cancelled",
        "transport disconnected",
    ] {
        let result = receive_trace_file(&path, 4, &CancellationToken::new(), || {
            std::fs::write(&path, b"xx").unwrap();
            Err(error.to_owned())
        });
        assert_eq!(result.unwrap_err(), error);
        assert!(!path.exists());
    }
    let cancel = CancellationToken::new();
    let result = receive_trace_file(&path, 4, &cancel, || {
        std::fs::write(&path, b"data").unwrap();
        cancel.cancel();
        Ok(())
    });
    assert_eq!(result.unwrap_err(), "Capture cancelled");
    assert!(!path.exists());
}

#[::core::prelude::v1::test]
fn trace_transfer_rejects_empty_truncated_and_oversized_local_files() {
    let root = TransferTestDirectory::new();
    let path = root.0.join("incomplete.pftrace");
    for bytes in [b"".as_slice(), b"abc".as_slice(), b"abcde".as_slice()] {
        let result = receive_trace_file(&path, 4, &CancellationToken::new(), || {
            std::fs::write(&path, bytes).unwrap();
            Ok(())
        });
        let error = result.unwrap_err();
        assert!(error.contains("incomplete"));
        assert!(error.contains("expected=4 bytes"));
        assert!(error.contains(&format!("actual={} bytes", bytes.len())));
        assert!(!path.exists());
    }
}

#[::core::prelude::v1::test]
fn trace_transfer_preserves_an_existing_destination_and_checks_cancel_before_io() {
    let root = TransferTestDirectory::new();
    let path = root.0.join("existing.pftrace");
    std::fs::write(&path, b"keep").unwrap();
    assert!(
        receive_trace_file(&path, 4, &CancellationToken::new(), || {
            panic!("must not pull over an existing destination");
        })
        .is_err(),
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"keep");
    let cancelled_path = root.0.join("cancelled.pftrace");
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert_eq!(
        receive_trace_file(&cancelled_path, 4, &cancel, || panic!("must not pull")).unwrap_err(),
        "Capture cancelled",
    );
    assert!(!cancelled_path.exists());
}

#[cfg(unix)]
#[::core::prelude::v1::test]
fn adb_pull_transfers_large_files_instead_of_returning_their_bytes_as_stdout() {
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::os::unix::fs::PermissionsExt;

    let root = TransferTestDirectory::new();
    let source = root.0.join("source trace.pftrace");
    let size = MAX_OUTPUT_LIMIT as u64 + 1024;
    let mut file = std::fs::File::create(&source).unwrap();
    file.set_len(size).unwrap();
    file.write_all(b"start").unwrap();
    file.seek(SeekFrom::End(-3)).unwrap();
    file.write_all(b"end").unwrap();
    drop(file);
    let remote = RemoteCapturePaths::new();
    let remote_path = &remote.trace;
    let executable = root.0.join("fake adb");
    let script = format!(
        r#"#!/bin/sh
set -eu
[ "$1" = '-s' ] && [ "$2" = 'serial' ] || exit 90
if [ "$3" = 'shell' ]; then
  [ "$#" -eq 7 ] && [ "$4" = 'stat' ] && [ "$5" = '-c' ] && [ "$6" = '%s' ] && [ "$7" = '{remote_path}' ] || exit 91
  printf '%s\n' '{size}'
elif [ "$3" = 'pull' ]; then
  [ "$#" -eq 5 ] && [ "$4" = '{remote_path}' ] || exit 92
  cp "$(dirname "$0")/source trace.pftrace" "$5"
  printf '1 file pulled\n'
else
  exit 93
fi
"#,
    );
    std::fs::write(&executable, script).unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut adb = AdbRunner::new(executable, "serial".to_owned(), CancellationToken::new());
    adb.remote = remote;
    let destination = root.0.join("pulled trace.pftrace");
    assert_eq!(adb.transfer_trace(&destination).unwrap(), size);
    let mut pulled = std::fs::File::open(destination).unwrap();
    let mut prefix = [0; 5];
    pulled.read_exact(&mut prefix).unwrap();
    assert_eq!(&prefix, b"start");
    pulled.seek(SeekFrom::End(-3)).unwrap();
    let mut suffix = [0; 3];
    pulled.read_exact(&mut suffix).unwrap();
    assert_eq!(&suffix, b"end");
}

#[cfg(unix)]
#[::core::prelude::v1::test]
fn failed_trace_pull_keeps_the_device_trace_for_recovery() {
    use std::os::unix::fs::PermissionsExt;

    let root = TransferTestDirectory::new();
    let executable = root.0.join("fake adb");
    std::fs::write(
        &executable,
        r#"#!/bin/sh
set -eu
printf '%s\n' "$*" >> "$(dirname "$0")/calls.log"
if [ "$3" = 'shell' ] && [ "$#" -eq 4 ]; then
  case "$4" in
    *'echo pending'*) printf '0\n' ;;
    *) printf 'stopped\n' ;;
  esac
elif [ "$3" = 'shell' ] && [ "$4" = 'stat' ]; then
  printf '4\n'
elif [ "$3" = 'pull' ]; then
  printf 'xx' > "$5"
  exit 1
else
  exit 93
fi
"#,
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let result = complete_capture_blocking(
        ActiveCapture {
            executable,
            serial: "serial".to_owned(),
            pid: 1234,
            config: CaptureConfig::new(CaptureTemplate::SystemOverview),
            started_unix_ms: 0,
            device_model: "fixture".to_owned(),
            android_sdk: 34,
            capability_query_failed: false,
            automatic_delay: None,
            remote: RemoteCapturePaths::new(),
            stop_confirmed: Arc::new(AtomicBool::new(false)),
            stop_signal_sent: Arc::new(AtomicBool::new(false)),
            manual_stop_requested: Arc::new(AtomicBool::new(false)),
        },
        false,
        root.0.clone(),
        CancellationToken::new(),
        Language::English,
    );
    let error = result.unwrap_err();
    assert!(error.contains("Unable to pull"));
    assert!(error.contains("Device cleanup was skipped"));
    assert!(error.contains("/data/misc/perfetto-traces/aps-"));
    let calls = std::fs::read_to_string(root.0.join("calls.log")).unwrap();
    assert!(calls.contains(" pull "));
    assert!(!calls.contains(" rm "));
    assert_eq!(
        std::fs::read_dir(root.0.join(CAPTURE_CONFIG_PATH_SEGMENT))
            .unwrap()
            .count(),
        0,
    );
}

#[::core::prelude::v1::test]
#[ignore = "requires an explicitly supplied device, ADB and recovery directory; never records or deletes the device trace"]
fn recover_existing_device_trace_through_the_production_transfer() {
    let executable = PathBuf::from(std::env::var_os("APS_TEST_ADB").expect("APS_TEST_ADB"));
    let serial = std::env::var("APS_TEST_TRACE_SERIAL").expect("APS_TEST_TRACE_SERIAL");
    let directory = PathBuf::from(
        std::env::var_os("APS_TEST_TRACE_RECOVERY_DIR").expect("APS_TEST_TRACE_RECOVERY_DIR"),
    );
    assert!(executable.is_absolute() && directory.is_absolute() && directory.is_dir());
    let destination = directory.join(format!("{}.pftrace", unique_id("recovered")));
    let mut adb = AdbRunner::new(executable, serial, CancellationToken::new());
    adb.remote.trace = DEVICE_TRACE_PATH.to_owned();
    let bytes = adb.transfer_trace(&destination).unwrap();
    println!(
        "Production transfer recovered {bytes} bytes to {}",
        destination.display()
    );
}

#[cfg(unix)]
#[::core::prelude::v1::test]
fn local_storage_failure_keeps_the_unique_remote_recovery_path() {
    use std::os::unix::fs::PermissionsExt;
    let root = TransferTestDirectory::new();
    let executable = root.0.join("fake adb");
    std::fs::write(
        &executable,
        r#"#!/bin/sh
case "$4" in
  *'echo pending'*) printf '0\n' ;;
  *) printf 'stopped\n' ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(root.0.join(CAPTURE_CONFIG_PATH_SEGMENT), b"existing file").unwrap();
    let remote = RemoteCapturePaths::new();
    let expected_path = remote.trace.clone();
    let result = complete_capture_blocking(
        ActiveCapture {
            executable,
            serial: "serial".to_owned(),
            pid: 1234,
            config: CaptureConfig::new(CaptureTemplate::SystemOverview),
            started_unix_ms: 0,
            device_model: "fixture".to_owned(),
            android_sdk: 34,
            capability_query_failed: false,
            automatic_delay: None,
            remote,
            stop_confirmed: Arc::new(AtomicBool::new(false)),
            stop_signal_sent: Arc::new(AtomicBool::new(false)),
            manual_stop_requested: Arc::new(AtomicBool::new(false)),
        },
        false,
        root.0.clone(),
        CancellationToken::new(),
        Language::English,
    );
    let error = result.unwrap_err();
    assert!(error.contains("artifact directory is unavailable"));
    assert!(error.contains(&expected_path));
    assert!(error.contains("device serial"));
    assert_eq!(
        std::fs::read(root.0.join(CAPTURE_CONFIG_PATH_SEGMENT)).unwrap(),
        b"existing file"
    );
}

#[::core::prelude::v1::test]
#[ignore = "requires explicit APS_TEST_CAPTURE_SMOKE=1 and device/ADB/directory; records only a one-second scheduling trace at unique paths"]
fn device_capture_completes_through_the_production_stop_and_transfer() {
    assert_eq!(std::env::var("APS_TEST_CAPTURE_SMOKE").as_deref(), Ok("1"));
    let serial = std::env::var("APS_TEST_TRACE_SERIAL").expect("APS_TEST_TRACE_SERIAL");
    let directory = PathBuf::from(
        std::env::var_os("APS_TEST_TRACE_RECOVERY_DIR").expect("APS_TEST_TRACE_RECOVERY_DIR"),
    );
    assert!(directory.is_absolute() && directory.is_dir());
    let mut config = CaptureConfig::new(CaptureTemplate::SystemOverview);
    config.duration_seconds = 1;
    config.buffer_size_kb = 1024;
    config.enabled_probes = Some([Probe::CpuScheduling].into_iter().collect());
    config.atrace_category_selection = Some(BTreeSet::new());
    let custom_capture = std::env::var("APS_TEST_CAPTURE_CUSTOM").as_deref() == Ok("1");
    let full_capture = std::env::var("APS_TEST_CAPTURE_FULL").as_deref() == Ok("1");
    assert!(!(custom_capture && full_capture));
    if full_capture {
        // Exercise FullCapture launch policy with bounded scheduling only,
        // not every supported/high-overhead producer on a user's device.
        config.template = CaptureTemplate::FullCapture;
    }
    let delayed_start_ms: u32 = std::env::var("APS_TEST_CAPTURE_DELAY_MS")
        .ok()
        .map(|value| value.parse().expect("numeric smoke start delay"))
        .unwrap_or(0);
    assert!(delayed_start_ms <= 7_000);
    if custom_capture {
        let mut text = "buffers { size_kb: 1024 } duration_ms: 1000 data_sources { config { name: \"linux.ftrace\" ftrace_config { ftrace_events: \"sched/sched_switch\" } } }".to_owned();
        if delayed_start_ms > 0 {
            text.push_str(&format!(" cmd_trace_start_delay {{ min_delay_ms: {delayed_start_ms} max_delay_ms: {delayed_start_ms} }}"));
        }
        config = custom(&text);
    }
    let cancel = CancellationToken::new();
    let launched_at = std::time::Instant::now();
    let active =
        capture_start_blocking(serial, config, directory.clone(), cancel.clone(), false).unwrap();
    let startup_elapsed = launched_at.elapsed();
    println!(
        "Owned smoke process={}, trace={}, startup_ms={}",
        active.pid,
        active.remote.trace,
        startup_elapsed.as_millis()
    );
    let manual_stop = std::env::var("APS_TEST_CAPTURE_MANUAL").as_deref() == Ok("1");
    if !manual_stop {
        let mut adb = AdbRunner::new(
            active.executable.clone(),
            active.serial.clone(),
            cancel.clone(),
        );
        adb.remote = active.remote.clone();
        for _ in 0..60 {
            if adb.remote_process_stopped(active.pid).unwrap() {
                active.stop_confirmed.store(true, Ordering::Release);
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        assert!(
            active.stop_confirmed.load(Ordering::Acquire),
            "bounded smoke trace must finish naturally"
        );
    }
    let output =
        complete_capture_blocking(active, manual_stop, directory, cancel, Language::English)
            .unwrap();
    assert!(output.trace_size_bytes > 0);
    assert!(launched_at.elapsed() >= Duration::from_millis(u64::from(delayed_start_ms)));
    assert_eq!(
        output.integrity.status,
        Language::English.text(TextKey::TraceCaptureIntegrityUnverified)
    );
    assert!(
        output
            .integrity
            .messages
            .iter()
            .any(|message| message == STARTUP_UNCONFIRMED)
    );
    assert_eq!(
        std::fs::metadata(&output.trace_path).unwrap().len(),
        output.trace_size_bytes
    );
    println!(
        "Production capture recovered {} bytes to {}",
        output.trace_size_bytes,
        output.trace_path.display()
    );
}

#[::core::prelude::v1::test]
#[ignore = "requires explicit APS_TEST_CAPTURE_SMOKE=1 and device/directory; submits an unknown schema field, never starts recording, retains diagnostics"]
fn device_custom_parse_failure_retains_the_actual_error_and_artifacts() {
    assert_eq!(std::env::var("APS_TEST_CAPTURE_SMOKE").as_deref(), Ok("1"));
    let serial = std::env::var("APS_TEST_TRACE_SERIAL").expect("APS_TEST_TRACE_SERIAL");
    let directory = PathBuf::from(
        std::env::var_os("APS_TEST_TRACE_RECOVERY_DIR").expect("APS_TEST_TRACE_RECOVERY_DIR"),
    );
    assert!(directory.is_absolute() && directory.is_dir());
    let config = custom(
        "buffers { size_kb: 1024 } duration_ms: 1000 data_sources { config { name: \"linux.ftrace\" ftrace_config { aps_invalid_field_for_diagnostic_smoke: true } } }",
    );
    let cancel = CancellationToken::new();
    let active =
        capture_start_blocking(serial, config, directory.clone(), cancel.clone(), false).unwrap();
    let mut adb = AdbRunner::new(
        active.executable.clone(),
        active.serial.clone(),
        cancel.clone(),
    );
    adb.remote = active.remote.clone();
    assert!(adb.wait_for_remote_stop(active.pid).unwrap());
    active.stop_confirmed.store(true, Ordering::Release);
    let error =
        complete_capture_blocking(active, false, directory, cancel, Language::English).unwrap_err();
    assert!(error.contains("exit code 1"), "{error}");
    assert!(
        error.contains("aps_invalid_field_for_diagnostic_smoke"),
        "{error}"
    );
    assert!(error.contains(&adb.remote.log), "{error}");
    assert!(error.contains("Device cleanup was skipped"));
    let retained = adb
        .shell(
            &format!(
                "test -s {} && test -s {} && test -s {}",
                adb.remote.config, adb.remote.log, adb.remote.exit_status
            ),
            ADB_SHORT_TIMEOUT,
        )
        .unwrap();
    assert!(retained.status.success());
    println!("Production failure retained diagnostics: {error}");
}

#[::core::prelude::v1::test]
fn stop_probe_requires_explicit_successful_absence_not_just_an_adb_exit() {
    #[cfg(unix)]
    fn exit_status(code: i32) -> std::process::ExitStatus {
        use std::os::unix::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(code << 8)
    }
    #[cfg(windows)]
    fn exit_status(code: i32) -> std::process::ExitStatus {
        use std::os::windows::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(code as u32)
    }
    for (text, code, expected) in [
        ("stopped\n", 0, Some(true)),
        ("running\n", 0, Some(false)),
        ("stopped\r\n", 0, Some(true)),
        ("stopped\n", 1, None),
        ("", 1, None),
        ("unknown\n", 0, None),
    ] {
        let output = ProcessOutput {
            status: exit_status(code),
            stdout: text.as_bytes().to_vec(),
            stderr: Vec::new(),
        };
        assert_eq!(confirmed_remote_stop(&output).ok(), expected);
    }
}

#[cfg(unix)]
#[::core::prelude::v1::test]
fn stop_probe_transport_failure_never_authorizes_a_pull() {
    use std::os::unix::fs::PermissionsExt;
    let root = TransferTestDirectory::new();
    let executable = root.0.join("fake adb");
    std::fs::write(
        &executable,
        "#!/bin/sh\nprintf 'device offline' >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let adb = AdbRunner::new(executable, "serial".to_owned(), CancellationToken::new());
    assert!(
        adb.wait_for_remote_stop(1234)
            .unwrap_err()
            .contains("Unable to confirm")
    );
    assert!(adb.kill("-TERM", 1234).is_err());
}

#[cfg(unix)]
#[::core::prelude::v1::test]
fn stop_probe_does_not_require_the_devices_signal_zero_permission() {
    use std::os::unix::fs::PermissionsExt;
    let root = TransferTestDirectory::new();
    let executable = root.0.join("fake adb");
    std::fs::write(
        &executable,
        r#"#!/bin/sh
set -eu
printf '%s\n' "$*" >> "$(dirname "$0")/calls.log"
case "$4" in
  *'kill -0'*) printf 'Permission denied\n' >&2; exit 1 ;;
  *'/proc/1234'*)
    if [ -e "$(dirname "$0")/polled" ]; then printf 'stopped\n'; else
      touch "$(dirname "$0")/polled"
      printf 'running\n'
    fi ;;
  *) exit 1 ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let adb = AdbRunner::new(executable, "serial".to_owned(), CancellationToken::new());
    assert!(adb.wait_for_remote_stop(1234).unwrap());
    let calls = std::fs::read_to_string(root.0.join("calls.log")).unwrap();
    assert_eq!(calls.lines().count(), 2);
    assert!(!calls.contains("kill -0"));
}

#[cfg(unix)]
#[::core::prelude::v1::test]
fn remote_trace_change_is_reported_with_sizes_and_rejected() {
    use std::os::unix::fs::PermissionsExt;
    let root = TransferTestDirectory::new();
    let executable = root.0.join("fake adb");
    std::fs::write(
        &executable,
        r#"#!/bin/sh
set -eu
if [ "$3" = 'shell' ]; then
  if [ -e "$(dirname "$0")/pulled" ]; then printf '5\n'; else printf '4\n'; fi
elif [ "$3" = 'pull' ]; then
  printf '12345' > "$5"
  touch "$(dirname "$0")/pulled"
else
  exit 1
fi
"#,
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let adb = AdbRunner::new(executable, "serial".to_owned(), CancellationToken::new());
    let destination = root.0.join("changed.pftrace");
    let error = adb.transfer_trace(&destination).unwrap_err();
    assert!(error.contains("before=4 bytes, after=5 bytes"));
    assert!(!destination.exists());
}
