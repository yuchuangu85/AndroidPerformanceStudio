//! Host-only startup selection. JSON-RPC tool arguments cannot change these paths.
use std::ffi::OsString;
use std::path::PathBuf;

const USAGE: &str = "usage: aps-mcp --hprof <B> --worker <aps-memory-worker> [--baseline-hprof <A>]
       aps-mcp --diagnosis-root <DIR> --run <ID>
       aps-mcp --diagnosis-root <DIR> --before <ID>... --after <ID>...
       aps-mcp --live-root <DIR> --run <ID>
       aps-mcp --shark-report <FILE>";

pub(super) enum Mode {
    Hprof(Options),
    Diagnosis {
        root: PathBuf,
        run: String,
    },
    LiveRecording {
        root: PathBuf,
        run: String,
    },
    Comparison {
        root: PathBuf,
        before: Vec<String>,
        after: Vec<String>,
    },
    Shark(PathBuf),
}

pub(super) struct Options {
    pub(super) hprof: PathBuf,
    pub(super) worker: PathBuf,
    pub(super) baseline: Option<PathBuf>,
}

pub(super) fn args() -> Result<Mode, String> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let mode = parse_mode(&arguments)?;
    let Mode::Hprof(options) = &mode else {
        return Ok(mode);
    };
    if !options.hprof.is_file()
        || !options.worker.is_file()
        || options
            .baseline
            .as_ref()
            .is_some_and(|path| !path.is_file())
    {
        return Err("MCP inputs must be regular files".into());
    }
    Ok(mode)
}

fn parse_mode(arguments: &[OsString]) -> Result<Mode, String> {
    let (pairs, remainder) = arguments.as_chunks::<2>();
    if !remainder.is_empty() {
        return Err(USAGE.into());
    }
    if pairs.iter().all(|[flag, _]| {
        matches!(
            flag.to_str(),
            Some("--hprof" | "--worker" | "--baseline-hprof")
        )
    }) {
        return parse_args(arguments).map(Mode::Hprof);
    }
    if let [[flag, file]] = pairs
        && flag == "--shark-report"
    {
        return Ok(Mode::Shark(PathBuf::from(file)));
    }
    if pairs.iter().any(|[flag, _]| flag == "--live-root") {
        let (mut root, mut run) = (None, None);
        for [flag, value] in pairs {
            if value.is_empty() || value.to_str().is_some_and(|v| v.starts_with("--")) {
                return Err(USAGE.into());
            }
            match flag.to_str() {
                Some("--live-root") if root.is_none() => root = Some(PathBuf::from(value)),
                Some("--run") if run.is_none() => {
                    run = Some(value.to_str().ok_or(USAGE)?.to_owned());
                }
                _ => return Err(USAGE.into()),
            }
        }
        return Ok(Mode::LiveRecording {
            root: root.ok_or(USAGE)?,
            run: run.ok_or(USAGE)?,
        });
    }
    let (mut root, mut run) = (None, None);
    let (mut before, mut after) = (Vec::new(), Vec::new());
    let id = |value: &OsString| value.to_str().map(str::to_owned).ok_or(USAGE);
    for [flag, value] in pairs {
        match flag.to_str() {
            Some("--diagnosis-root") if root.is_none() => root = Some(PathBuf::from(value)),
            Some("--run") if run.is_none() => run = Some(id(value)?),
            Some("--before") if before.len() < 32 => before.push(id(value)?),
            Some("--after") if after.len() < 32 => after.push(id(value)?),
            _ => return Err(USAGE.into()),
        }
    }
    let root = root.ok_or(USAGE)?;
    match (run, before.is_empty(), after.is_empty()) {
        (Some(run), true, true) => Ok(Mode::Diagnosis { root, run }),
        (None, false, false) => Ok(Mode::Comparison {
            root,
            before,
            after,
        }),
        _ => Err(USAGE.into()),
    }
}

fn parse_args(arguments: &[OsString]) -> Result<Options, String> {
    let (mut hprof, mut worker, mut baseline) = (None, None, None);
    let (pairs, remainder) = arguments.as_chunks::<2>();
    if !remainder.is_empty() {
        return Err(USAGE.into());
    }
    for [flag, value] in pairs {
        let slot = match flag.to_str() {
            Some("--hprof") => &mut hprof,
            Some("--worker") => &mut worker,
            Some("--baseline-hprof") => &mut baseline,
            _ => return Err(USAGE.into()),
        };
        if slot.replace(PathBuf::from(value)).is_some() {
            return Err(USAGE.into());
        }
    }
    Ok(Options {
        hprof: hprof.ok_or(USAGE)?,
        worker: worker.ok_or(USAGE)?,
        baseline,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(values: &[&str]) -> Result<Options, String> {
        parse_args(&values.iter().map(OsString::from).collect::<Vec<_>>())
    }

    #[test]
    fn cli_keeps_legacy_mode_and_binds_optional_baseline_independently_of_flag_order() {
        let single = options(&["--hprof", "B.hprof", "--worker", "worker"]).unwrap();
        assert_eq!(single.hprof, PathBuf::from("B.hprof"));
        assert_eq!(single.worker, PathBuf::from("worker"));
        assert!(single.baseline.is_none());
        let pair = options(&[
            "--worker",
            "worker",
            "--baseline-hprof",
            "A.hprof",
            "--hprof",
            "B.hprof",
        ])
        .unwrap();
        assert_eq!(pair.hprof, PathBuf::from("B.hprof"));
        assert_eq!(pair.baseline, Some(PathBuf::from("A.hprof")));
    }

    #[test]
    fn frozen_modes_are_mutually_exclusive_and_require_both_comparison_sides() {
        let mode =
            |values: &[&str]| parse_mode(&values.iter().map(OsString::from).collect::<Vec<_>>());
        assert!(matches!(
            mode(&["--before", "a1", "--diagnosis-root", "dir", "--after", "b", "--before", "a2"]),
            Ok(Mode::Comparison { before, after, .. }) if before == ["a1", "a2"] && after == ["b"]
        ));
        assert!(matches!(
            mode(&["--shark-report", "report.json"]),
            Ok(Mode::Shark(_))
        ));
        for args in [
            vec!["--diagnosis-root", "dir", "--before", "a"],
            vec!["--diagnosis-root", "dir", "--run", "r", "--run", "s"],
            vec![
                "--diagnosis-root",
                "dir",
                "--run",
                "r",
                "--before",
                "a",
                "--after",
                "b",
            ],
            vec![
                "--diagnosis-root",
                "dir",
                "--run",
                "r",
                "--worker",
                "worker",
            ],
            vec!["--shark-report", "report.json", "--hprof", "B.hprof"],
        ] {
            assert!(mode(&args).is_err());
        }
    }

    #[test]
    fn cli_rejects_missing_unknown_duplicate_and_unpaired_flags() {
        for arguments in [
            vec![],
            vec!["--hprof", "B.hprof"],
            vec!["--hprof", "B.hprof", "--worker"],
            vec![
                "--hprof",
                "B.hprof",
                "--worker",
                "worker",
                "--unknown",
                "A.hprof",
            ],
            vec![
                "--hprof",
                "B.hprof",
                "--worker",
                "worker",
                "--hprof",
                "other.hprof",
            ],
            vec![
                "--hprof", "B.hprof", "--worker", "worker", "--worker", "other",
            ],
            vec![
                "--hprof",
                "B.hprof",
                "--worker",
                "worker",
                "--baseline-hprof",
                "A.hprof",
                "--baseline-hprof",
                "other.hprof",
            ],
        ] {
            assert!(options(&arguments).is_err());
        }
    }

    #[test]
    fn live_recording_startup_binds_exactly_one_root_and_run() {
        let mode =
            |values: &[&str]| parse_mode(&values.iter().map(OsString::from).collect::<Vec<_>>());
        assert!(matches!(
            mode(&["--run", "recording", "--live-root", "/archive"]),
            Ok(Mode::LiveRecording { root, run }) if root == std::path::Path::new("/archive") && run == "recording"
        ));
        for values in [
            vec!["--live-root", "/archive"],
            vec![
                "--live-root",
                "/archive",
                "--run",
                "recording",
                "--run",
                "other",
            ],
            vec![
                "--live-root",
                "/archive",
                "--run",
                "recording",
                "--diagnosis-root",
                "/other",
            ],
            vec![
                "--live-root",
                "/archive",
                "--run",
                "recording",
                "--hprof",
                "heap.hprof",
            ],
            vec!["--live-root", "/archive", "--before", "a", "--after", "b"],
            vec!["--live-root", "", "--run", "recording"],
            vec!["--live-root", "/archive", "--run", "--worker"],
            vec![
                "--live-root",
                "/archive",
                "--run",
                "recording",
                "--unknown",
                "value",
            ],
        ] {
            assert!(mode(&values).is_err(), "{values:?}");
        }
    }
}
