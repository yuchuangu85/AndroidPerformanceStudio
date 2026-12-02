use std::{path::Path, process::Command};

fn verify(path: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_aps"))
        .args(["memory", "history-verify", "--report"])
        .arg(path)
        .output()
        .unwrap()
}

#[test]
fn both_history_sources_share_the_desktop_validator_without_echoing_raw_rows() {
    let fixtures =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tools/memory-history-fixtures");
    for (file, format) in [
        ("play-lmk.json", "aps-memory-play-history"),
        ("exit-history.json", "aps-memory-exit-history"),
    ] {
        let path = fixtures.join(file);
        let expected = aps_memory::history::load_history(&path).unwrap();
        let result = verify(&path);
        assert!(result.status.success());
        let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["format"], format);
        assert_eq!(report["sourceDigest"], expected.source_digest);
        assert_eq!(report["verifiedRows"], 2);
        assert!(report.get("records").is_none() && report.get("rows").is_none());
        assert!(!String::from_utf8_lossy(&result.stdout).contains("com.example.app"));
    }
}

#[test]
fn history_verify_refuses_unrecognized_raw_logs_without_output() {
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("raw.log");
    std::fs::write(&src, br#"{"privateLog":"no-echo"}"#).unwrap();
    let result = verify(&src);
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&result.stderr).contains("no-echo"));
}
