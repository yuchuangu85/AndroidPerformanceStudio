use aps_memory::diagnosis::{DiagnosisProcess, DiagnosisSession, automation};
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aps"))
        .args(args)
        .output()
        .unwrap()
}

fn json(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn receipt_summary_verify_and_selection_are_read_only() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("archive");
    let receipt = DiagnosisSession::new(
        "run".into(),
        "private scenario".into(),
        DiagnosisProcess {
            serial: "example-device".into(),
            pid: 7,
            package_name: "example.app".into(),
            process_name: "example.app".into(),
            boot_id: "boot-id".into(),
            start_ticks: 10,
        },
        2000,
        2,
    )
    .unwrap();
    receipt.save(&root).unwrap();
    let path = root.join("run-run.json");
    let original = std::fs::read(&path).unwrap();
    let args = ["--root", root.to_str().unwrap(), "--run", "run"];
    let run = |sub| cli(&[&["memory", sub][..], &args].concat());
    let summary = json(run("summary"));
    let loaded = DiagnosisSession::load(&root, "run").unwrap();
    assert_eq!(summary, automation::summary(&loaded).unwrap());
    assert_eq!(summary["observed"]["state"], "interrupted");
    assert!(!summary.to_string().contains("private scenario"));
    let usage = json(run("usage-summary"));
    assert_eq!(usage, automation::usage_summary(&loaded).unwrap());
    assert_eq!(usage["schema"], "aps-memory-classified-pss-v1");
    let java = &usage["observed"]["categories"][0];
    assert!(java["baseline"].is_null());
    assert_eq!(java.get("finding"), Some(&Value::Null));
    assert!(!usage.to_string().contains("private scenario"));
    let verify = json(run("verify"));
    assert_eq!(
        verify["observed"]["summaryEvidenceId"],
        summary["evidenceId"]
    );
    assert_eq!(verify["observed"]["checkedHeapDigests"], 0);
    assert_eq!(original, std::fs::read(path).unwrap());
    for (root, id) in [(args[1], "../run"), (".", "run"), (args[1], "missing")] {
        let invalid = cli(&["memory", "summary", "--root", root, "--run", id]);
        assert!(!invalid.status.success());
        assert!(invalid.stdout.is_empty());
    }
    assert!(
        !cli(&[
            "memory", "compare", "--root", args[1], "--before", "run", "--after", "run"
        ])
        .status
        .success()
    );
}

#[test]
fn verify_rejects_an_archived_heap_whose_bytes_changed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("archive");
    let mut run = DiagnosisSession::new(
        "with-heap".into(),
        "scene".into(),
        DiagnosisProcess {
            serial: "example-device".into(),
            pid: 7,
            package_name: "example.app".into(),
            process_name: "example.app".into(),
            boot_id: "boot-id".into(),
            start_ticks: 10,
        },
        2000,
        2,
    )
    .unwrap();
    // Synthetic HPROF header; verification is a byte check, not parser proof.
    let source = temp.path().join("input.hprof");
    let hprof = b"JAVA PROFILE 1.0.3\0\0\0\0\x04\0\0\0\0\0\0\0\x01";
    std::fs::write(&source, hprof).unwrap();
    let digest = aps_contracts::SourceDigest::hash_reader(hprof.as_slice(), 4096).unwrap();
    let archived = run
        .retain_heap(&root, &source, &digest.to_hex(), 1, 2, None, false)
        .unwrap();
    let args = [
        "memory",
        "verify",
        "--root",
        root.to_str().unwrap(),
        "--run",
        "with-heap",
    ];
    assert_eq!(json(cli(&args))["observed"]["checkedHeapDigests"], 1);
    std::fs::write(archived, vec![0; hprof.len()]).unwrap();
    let refused = cli(&args);
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty());
}

#[test]
fn external_shark_summary_is_stable_and_refuses_to_overwrite() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tools/memory-shark-fixture/report-v1.json");
    let args = [
        "memory",
        "shark-summary",
        "--report",
        fixture.to_str().unwrap(),
    ];
    let expected =
        automation::shark_summary(&aps_memory::shark::load_report(&fixture).unwrap()).unwrap();
    assert_eq!(json(cli(&args)), expected);
    let output = tempfile::tempdir().unwrap();
    let path = output.path().join("summary.json");
    let args = [&args[..], &["--out", path.to_str().unwrap()]].concat();
    let first = cli(&args);
    assert!(first.status.success() && first.stdout.is_empty());
    let original = std::fs::read(&path).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&original).unwrap(),
        expected
    );
    assert!(!cli(&args).status.success());
    assert_eq!(std::fs::read(path).unwrap(), original);
}
