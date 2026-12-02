//! Exercise the real terminal dispatch without contacting Play or supplying a token.
use std::process::{Command, Output};

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aps"))
        .args(["memory", "play-history"])
        .args(args)
        .env_remove("APS_PLAY_REPORTING_TOKEN")
        .output()
        .unwrap()
}

const SELECTION: &[&str] = &[
    "--package",
    "com.example.app",
    "--start",
    "2026-01-02",
    "--end",
    "2026-01-04",
    "--metric",
    "lmk",
];

#[test]
fn help_and_invalid_selections_do_not_require_credentials() {
    let help = cli(&["--help"]);
    assert!(help.status.success());
    let stdout = String::from_utf8(help.stdout).unwrap();
    assert!(stdout.contains("play-history") && stdout.contains("end exclusive"));

    let invalid = cli(&[SELECTION, &["--dimension", "unsupported"]].concat());
    assert!(!invalid.status.success());
    assert!(invalid.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&invalid.stderr).contains("Invalid or duplicate Play dimension")
    );
}

#[test]
fn credentials_are_required_without_publishing_or_overwriting_a_file() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("result.json");
    let destination = ["--out", output.to_str().unwrap()];
    let args = [SELECTION, &destination].concat();
    let missing = cli(&args);
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("E_PLAY_AUTH"));
    assert!(!output.exists());

    std::fs::write(&output, "preserve").unwrap();
    let clobber = cli(&args);
    assert!(!clobber.status.success());
    assert!(clobber.stdout.is_empty());
    assert!(String::from_utf8_lossy(&clobber.stderr).contains("E_OUTPUT"));
    assert_eq!(std::fs::read_to_string(output).unwrap(), "preserve");
}
