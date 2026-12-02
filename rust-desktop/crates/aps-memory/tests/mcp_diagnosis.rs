use aps_memory::diagnosis::{
    DiagnosisProcess, DiagnosisSample, DiagnosisSession, DiagnosisStage, DiagnosisState,
};
use aps_platform::TempWorkspace;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Mcp {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Mcp {
    fn open(flags: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_aps-mcp"))
            .args(flags)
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
        let request = json!({"jsonrpc":"2.0","id":42,"method":method,"params":params});
        writeln!(self.input, "{request}").unwrap();
        self.input.flush().unwrap();
        let mut response = String::new();
        assert_ne!(self.output.read_line(&mut response).unwrap(), 0);
        serde_json::from_str(&response).unwrap()
    }

    fn tools(&mut self) -> Vec<String> {
        self.request("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        self.request("tools/call", json!({"name":name, "arguments":args}))
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn run(path: &Path, id: &str, pid: u32, after_pss: u64) {
    let mut run = DiagnosisSession::new(
        id.into(),
        "private scene".into(),
        DiagnosisProcess {
            serial: "secret-device".into(),
            pid,
            process_name: "com.example".into(),
            package_name: "com.example".into(),
            boot_id: "boot-id".into(),
            start_ticks: 1,
        },
        2_000,
        1,
    )
    .unwrap();
    let sample = |at, pss| DiagnosisSample {
        start_ms: at,
        end_ms: at + 100,
        raw: Some("private meminfo".into()),
        pss_kib: Some(pss),
        rss_kib: None,
        swap_pss_kib: None,
        breakdown: Default::default(),
        error: None,
    };
    run.record_sample(sample(700, 100)).unwrap();
    run.mark_stage(DiagnosisStage::Reproduce, 1_000).unwrap();
    run.mark_stage(DiagnosisStage::Cooldown, 3_000).unwrap();
    run.record_sample(sample(4_900, after_pss)).unwrap();
    run.finish(DiagnosisState::Completed, 5_300).unwrap();
    run.save(path).unwrap();
}

#[test]
fn frozen_diagnosis_tools_cannot_select_sources_and_keep_payload_stable() {
    let temp = TempWorkspace::create(&std::env::temp_dir()).unwrap();
    run(temp.path(), "before", 42, 110);
    run(temp.path(), "after", 43, 101);
    let root = temp.path().to_str().unwrap();
    let mut server = Mcp::open(&["--diagnosis-root", root, "--run", "before"]);
    assert_eq!(
        server.tools(),
        ["memory_diagnosis_summary", "memory_diagnosis_verify"]
    );
    let summary = server.call("memory_diagnosis_summary", json!({}));
    let payload = &summary["result"]["structuredContent"];
    let evidence = payload["evidenceId"].as_str().unwrap();
    assert!(evidence.starts_with("memory-diagnosis:"));
    assert!(!summary.to_string().contains("private scene"));
    assert!(!summary.to_string().contains("secret-device"));
    assert!(!summary.to_string().contains("private meminfo"));
    let verify = server.call("memory_diagnosis_verify", json!({}));
    assert_eq!(
        verify["result"]["structuredContent"]["observed"]["summaryEvidenceId"],
        evidence
    );
    assert_eq!(
        server.call("memory_diagnosis_summary", json!({"run":"after"}))["error"]["code"],
        -32602
    );
    assert_eq!(
        server.call("memory_diagnosis_summary", json!(null))["error"]["code"],
        -32602
    );
    assert_eq!(
        server.call("memory_snapshot_summary", json!({}))["error"]["code"],
        -32001
    );
    let mut ab = Mcp::open(&[
        "--diagnosis-root",
        root,
        "--before",
        "before",
        "--after",
        "after",
    ]);
    assert_eq!(ab.tools(), ["memory_diagnosis_compare"]);
    let comparison = ab.call("memory_diagnosis_compare", json!({}));
    assert_eq!(
        comparison["result"]["structuredContent"]["observed"]["metrics"]["pssKiB"]["beforeMedian"],
        "10"
    );
    assert_eq!(
        comparison["result"]["structuredContent"]["observed"]["metrics"]["pssKiB"]["afterMedian"],
        "1"
    );
    std::fs::remove_file(temp.path().join("run-before.json")).unwrap();
    assert_eq!(summary, server.call("memory_diagnosis_summary", json!({})));
    assert_eq!(comparison, ab.call("memory_diagnosis_compare", json!({})));
}

#[test]
fn bounded_stdio_refuses_oversized_input_without_parsing_another_message() {
    let temp = TempWorkspace::create(&std::env::temp_dir()).unwrap();
    run(temp.path(), "run", 42, 100);
    let mut child = Command::new(env!("CARGO_BIN_EXE_aps-mcp"))
        .args([
            "--diagnosis-root",
            temp.path().to_str().unwrap(),
            "--run",
            "run",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child
        .stdin
        .take()
        .unwrap()
        .write_all(&vec![b' '; 1024 * 1024 + 1]);
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("bounded input budget"));
}

#[test]
fn external_shark_mode_stays_separate_and_omits_identifiers() {
    let temp = TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let report = temp.path().join("report.json");
    std::fs::write(
        &report,
        json!({
            "format": "aps-shark-report",
            "schemaVersion": 1,
            "producer": "Shark",
            "producerVersion": "2.14",
            "hprofSha256": "a".repeat(64),
            "coverage": {"findingsTotal": 1, "findingsIncluded": 1, "chainsTruncated": false},
            "findings": [{
                "signature":"example",
                "className":"private.Example",
                "objectId":"0xaaeeff",
                "chain":[]
            }]
        })
        .to_string(),
    )
    .unwrap();
    let mut server = Mcp::open(&["--shark-report", report.to_str().unwrap()]);
    assert_eq!(server.tools(), ["memory_shark_summary"]);
    let response = server.call("memory_shark_summary", json!({}));
    let payload = &response["result"]["structuredContent"];
    assert_eq!(payload["kind"], "externalShark");
    assert_eq!(payload["observed"]["declaresHprofDigest"], true);
    assert_eq!(payload["observed"]["findingsIncluded"], 1);
    assert!(!response.to_string().contains("private.Example"));
    assert!(!response.to_string().contains("0xaaeeff"));
    assert!(!response.to_string().contains(&"a".repeat(64)));
    std::fs::remove_file(report).unwrap();
    assert_eq!(response, server.call("memory_shark_summary", json!({})));
}
