//! Real stdio MCP calls; no device access and no mutable source-selection tool.
use aps_memory::{
    diagnosis::DiagnosisProcess,
    live_recording::{
        self, ApplicationInfo, MetricKey, MetricSection, MetricUnit, MetricValue, RecordedSample,
        RecordingMetadata, RecordingState, RecordingTarget, RecordingWriter,
    },
};
use aps_platform::TempWorkspace;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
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
            scenario: "private scene".into(),
            created_unix_ms: 1,
            sample_interval_ms: 1000,
            targets: vec![RecordingTarget {
                serial: process.serial.clone(),
                device_name: "private handset".into(),
                pid: 42,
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
            raw: Some("private raw meminfo".into()),
            error: None,
            segment_ended: false,
        })
        .unwrap();
    writer.finish(RecordingState::Completed, 30).unwrap();
}

struct Mcp {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}
impl Mcp {
    fn open(root: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_aps-mcp"))
            .args(["--live-root", root.to_str().unwrap(), "--run", "recording"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            input,
            output,
        }
    }
    fn request(&mut self, method: &str, params: Value) -> Value {
        writeln!(
            self.input,
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
        )
        .unwrap();
        self.input.flush().unwrap();
        let mut line = String::new();
        assert_ne!(self.output.read_line(&mut line).unwrap(), 0);
        serde_json::from_str(&line).unwrap()
    }
    fn call(&mut self, name: &str, args: Value) -> Value {
        self.request("tools/call", json!({"name":name,"arguments":args}))
    }
}
impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn live_stdio_is_frozen_empty_args_only_and_matches_the_shared_projection() {
    let temp = TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let root = std::fs::canonicalize(temp.path())
        .unwrap()
        .join("recordings");
    fixture(&root);
    let expected =
        live_recording::evidence(&live_recording::load(&root, "recording").unwrap()).unwrap();
    let mut server = Mcp::open(&root);
    assert_eq!(
        server.request("initialize", json!({}))["result"]["protocolVersion"],
        "2024-11-05"
    );
    let tools = server.request("tools/list", json!({}));
    let names = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(names, ["memory_live_summary", "memory_live_verify"]);
    for name in ["memory_live_summary", "memory_live_verify"] {
        let response = server.call(name, json!({}));
        assert_eq!(response["result"]["structuredContent"], expected);
        for secret in [
            "secret-live-device",
            "private.application",
            "private scene",
            "private raw meminfo",
            "private handset",
            "private-version-9.9.9",
            root.to_str().unwrap(),
        ] {
            assert!(!response.to_string().contains(secret), "leaked {secret}");
        }
        for args in [
            json!({"run":"another"}),
            json!({"root":"/other"}),
            json!(null),
            json!([]),
        ] {
            assert_eq!(server.call(name, args)["error"]["code"], -32602);
        }
    }
    assert_eq!(
        server.request("tools/call", json!({"name":"memory_live_summary"}))["result"]["structuredContent"],
        expected,
        "omitted arguments are the same empty selection-free call"
    );
    assert_eq!(
        server.call("memory_diagnosis_summary", json!({}))["error"]["code"],
        -32001
    );
    std::fs::remove_dir_all(root.join("recording")).unwrap();
    assert_eq!(
        server.call("memory_live_summary", json!({}))["result"]["structuredContent"],
        expected
    );
}

#[test]
fn live_stdio_refuses_tampered_chunks_before_serving() {
    let temp = TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let root = std::fs::canonicalize(temp.path())
        .unwrap()
        .join("recordings");
    fixture(&root);
    let chunk = std::fs::read_dir(root.join("recording"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("chunk-")
        })
        .unwrap();
    let mut bytes = std::fs::read(&chunk).unwrap();
    bytes[0] ^= 1;
    std::fs::write(chunk, bytes).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_aps-mcp"))
        .args(["--live-root", root.to_str().unwrap(), "--run", "recording"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success() && output.stdout.is_empty());
}

#[test]
fn live_stdio_startup_refuses_mixed_unknown_or_duplicate_source_flags() {
    for flags in [
        vec![
            "--live-root",
            "/unread",
            "--run",
            "r",
            "--diagnosis-root",
            "/other",
        ],
        vec![
            "--live-root",
            "/unread",
            "--run",
            "r",
            "--hprof",
            "other.hprof",
        ],
        vec!["--live-root", "/unread", "--run", "r", "--unknown", "x"],
        vec!["--live-root", "/unread", "--run", "r", "--run", "s"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_aps-mcp"))
            .args(&flags)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            !output.status.success() && output.stdout.is_empty(),
            "{flags:?}"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("usage:"),
            "must reject selection flags before opening any source"
        );
    }
}
