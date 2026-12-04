//! Real CLI transport tests using synthetic offline recording evidence only.
use aps_memory::{
    diagnosis::DiagnosisProcess,
    live_recording::{
        self, ApplicationInfo, MetricKey, MetricSection, MetricUnit, MetricValue, RecordedSample,
        RecordingMetadata, RecordingState, RecordingTarget, RecordingWriter,
    },
};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    path::Path,
    process::{Command, Output},
};

fn fixture(root: &Path) {
    let process = DiagnosisProcess {
        serial: "secret-live-device".into(),
        pid: 42,
        process_name: "private.application".into(),
        package_name: "private.application".into(),
        boot_id: "12345678-1234-1234-1234-123456789abc".into(),
        start_ticks: 100,
    };
    let mut writer = RecordingWriter::create(
        root,
        RecordingMetadata {
            id: "recording".into(),
            scenario: "private live scenario".into(),
            created_unix_ms: 1,
            sample_interval_ms: 1000,
            targets: vec![RecordingTarget {
                serial: process.serial.clone(),
                device_name: "private handset".into(),
                pid: process.pid,
                process_name: process.process_name.clone(),
                package_name: process.package_name.clone(),
                app_info: Some(ApplicationInfo {
                    observed_unix_ms: 1_700_000_000_000,
                    version_name: Some("private-version-9.9.9".into()),
                    ..Default::default()
                }),
            }],
        },
    )
    .unwrap();
    writer
        .append(RecordedSample {
            target_index: 0,
            process: Some(process),
            start_ms: 10,
            end_ms: 20,
            metrics: vec![MetricValue {
                key: MetricKey {
                    section: MetricSection::Summary,
                    category: "Total".into(),
                    measure: "PSS".into(),
                    unit: MetricUnit::Kib,
                },
                value: 0,
            }],
            accounting: BTreeSet::new(),
            raw: Some("private live raw meminfo".into()),
            error: None,
            segment_ended: false,
        })
        .unwrap();
    writer.finish(RecordingState::Completed, 30).unwrap();
}

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aps"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn live_commands_share_verified_evidence_and_do_not_overwrite_or_disclose_sources() {
    let temp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(temp.path())
        .unwrap()
        .join("recordings");
    fixture(&root);
    let expected =
        live_recording::evidence(&live_recording::load(&root, "recording").unwrap()).unwrap();
    for mode in ["live-summary", "live-verify"] {
        let args = [
            "memory",
            mode,
            "--root",
            root.to_str().unwrap(),
            "--run",
            "recording",
        ];
        let output = cli(&args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(payload, expected);
        let text = payload.to_string();
        for secret in [
            "secret-live-device",
            "private.application",
            "private live scenario",
            "private live raw meminfo",
            "private handset",
            "private-version-9.9.9",
            root.to_str().unwrap(),
        ] {
            assert!(!text.contains(secret), "leaked {secret}");
        }
        let output_path = temp.path().join(format!("{mode}.json"));
        let args = [&args[..], &["--out", output_path.to_str().unwrap()]].concat();
        let written = cli(&args);
        assert!(written.status.success() && written.stdout.is_empty());
        let original = std::fs::read(&output_path).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&original).unwrap(),
            expected
        );
        assert!(!cli(&args).status.success());
        assert_eq!(std::fs::read(output_path).unwrap(), original);
    }
    for extra in [
        vec!["--before", "recording"],
        vec!["--report", "other.json"],
        vec!["--run", "other"],
        vec!["--unknown", "value"],
    ] {
        let invalid = cli(&[
            &[
                "memory",
                "live-summary",
                "--root",
                root.to_str().unwrap(),
                "--run",
                "recording",
            ][..],
            &extra,
        ]
        .concat());
        assert!(!invalid.status.success());
        assert!(invalid.stdout.is_empty());
    }
    for run in ["../recording", "missing"] {
        let invalid = cli(&[
            "memory",
            "live-verify",
            "--root",
            root.to_str().unwrap(),
            "--run",
            run,
        ]);
        assert!(!invalid.status.success() && invalid.stdout.is_empty());
    }
}

#[test]
fn live_verification_refuses_mutated_recording_chunks() {
    let temp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(temp.path())
        .unwrap()
        .join("recordings");
    fixture(&root);
    let directory = root.join("recording");
    let chunk = std::fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("chunk-")
        })
        .expect("committed chunk");
    let mut bytes = std::fs::read(&chunk).unwrap();
    bytes[0] ^= 1;
    std::fs::write(chunk, bytes).unwrap();
    for mode in ["live-summary", "live-verify"] {
        let output = cli(&[
            "memory",
            mode,
            "--root",
            root.to_str().unwrap(),
            "--run",
            "recording",
        ]);
        assert!(!output.status.success() && output.stdout.is_empty());
    }
}
