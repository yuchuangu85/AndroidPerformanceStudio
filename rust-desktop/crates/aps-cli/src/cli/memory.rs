//! Memory diagnosis receipts, offline reports, and explicitly requested read-only history.
use aps_memory::diagnosis::{DiagnosisSession, automation};
use aps_platform::CancellationToken;
use std::path::PathBuf;

const USAGE: &str = "  aps memory summary|verify|usage-summary --root DIR --run ID [--out FILE]
  aps memory live-summary|live-verify --root DIR --run ID [--out FILE]
  aps memory compare|usage-compare --root DIR --before ID --after ID [--before ID ...] [--after ID ...] [--out FILE]
  aps memory shark-summary --report FILE [--out FILE]
  aps memory history-verify --report FILE [--out FILE]
  aps memory play-history --package PACKAGE --start YYYY-MM-DD --end YYYY-MM-DD
                 --metric lmk|anon-rss-swap|bitmap [--dimension NAME ...] [--out FILE]";

pub(super) fn run(mut args: impl Iterator<Item = String>) -> Result<i32, String> {
    let usage = || format!("E_USAGE:\n{USAGE}");
    let mode = args.next().ok_or_else(usage)?;
    if matches!(mode.as_str(), "--help" | "-h") {
        println!("{USAGE}");
        return Ok(0);
    }
    if mode == "play-history" {
        return super::play_memory::run(args);
    }
    let (mut root, mut run, mut report, mut out) = (None, None, None, None);
    let (mut before, mut after) = (Vec::new(), Vec::new());
    while let Some(flag) = args.next() {
        let value = args
            .next()
            .filter(|v| !v.is_empty() && !v.starts_with("--"))
            .ok_or_else(usage)?;
        let slot = match (mode.as_str(), flag.as_str()) {
            (
                "summary" | "verify" | "compare" | "usage-summary" | "usage-compare"
                | "live-summary" | "live-verify",
                "--root",
            ) => &mut root,
            ("summary" | "verify" | "usage-summary" | "live-summary" | "live-verify", "--run") => {
                &mut run
            }
            ("compare" | "usage-compare", "--before") if before.len() < 32 => {
                before.push(value);
                continue;
            }
            ("compare" | "usage-compare", "--after") if after.len() < 32 => {
                after.push(value);
                continue;
            }
            ("shark-summary" | "history-verify", "--report") => &mut report,
            (_, "--out") => &mut out,
            _ => return Err(usage()),
        };
        if slot.replace(value).is_some() {
            return Err(usage());
        }
    }
    let output = out.as_ref().map(PathBuf::from);
    if let Some(path) = output.as_deref() {
        super::output::available_destination(path)?;
    }
    let payload = match mode.as_str() {
        "live-summary" | "live-verify" => {
            let root = PathBuf::from(root.ok_or_else(usage)?);
            let recording = aps_memory::live_recording::load(&root, &run.ok_or_else(usage)?)?;
            // Both commands verify every committed chunk before projecting the
            // same bounded evidence. Neither resumes a recording or reads ADB.
            aps_memory::live_recording::evidence(&recording)
        }
        "summary" | "verify" | "usage-summary" => {
            let root = PathBuf::from(root.ok_or_else(usage)?);
            let receipt = DiagnosisSession::load(&root, &run.ok_or_else(usage)?)?;
            match mode.as_str() {
                "summary" => automation::summary(&receipt),
                "usage-summary" => automation::usage_summary(&receipt),
                _ => automation::verify(&root, &receipt, &CancellationToken::new()),
            }
        }
        "compare" | "usage-compare" if !before.is_empty() && !after.is_empty() => {
            let root = PathBuf::from(root.ok_or_else(usage)?);
            let report = automation::recompare(&root, &before, &after)?;
            if mode == "usage-compare" {
                automation::usage_comparison(&report)
            } else {
                automation::comparison(&report)
            }
        }
        "shark-summary" => {
            let report = aps_memory::shark::load_report(&PathBuf::from(report.ok_or_else(usage)?))
                .map_err(|e| e.to_string())?;
            automation::shark_summary(&report)
        }
        "history-verify" => {
            use aps_memory::history::{EXIT_FORMAT, HistoryData, PLAY_FORMAT, load_history};
            let report = load_history(&PathBuf::from(report.ok_or_else(usage)?))?;
            let (format, rows) = match report.data {
                HistoryData::Play(play) => (PLAY_FORMAT, play.rows.len()),
                HistoryData::Exits(exits) => (EXIT_FORMAT, exits.records.len()),
            };
            Ok(serde_json::json!({
                "format": format, "sourceDigest": report.source_digest, "verifiedRows": rows,
                "verification": "schema and file content digest only; producer claims not authenticated"
            }))
        }
        _ => return Err(usage()),
    }?;
    super::write_json(&payload, output.as_deref())?;
    Ok(0)
}
