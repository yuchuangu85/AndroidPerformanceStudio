//! Pinned Trace Processor integration evidence. Repository tests can skip
//! without local artifacts; release CI supplies its signed bundle explicitly.

use aps_perfetto::{
    MAX_DIAGNOSTIC_ROWS, PINNED_VERSION, TraceProcessor, TraceSession, TraceSessionMode,
    diagnostic_preset, diagnostic_queries, evaluate_finding,
};
use aps_platform::CancellationToken;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "macos")]
#[test]
fn signed_packaged_tool_opens_a_trace_and_rejects_modified_bytes() {
    let Some(resources) = std::env::var_os("APS_TEST_PACKAGED_PERFETTO_RESOURCES") else {
        eprintln!("skipping: no packaged resources supplied");
        return;
    };
    let resources = PathBuf::from(resources);
    let cancel = CancellationToken::new();
    let tool = TraceProcessor::from_packaged_resources(&resources, &cancel)
        .expect("verify the bundled, signed Trace Processor");
    let binary = resources.join("perfetto-tools/trace_processor_shell");
    assert!(
        matches!(
            TraceProcessor::from_verified_path(&binary, &cancel),
            Err(aps_perfetto::PerfettoError::ToolChecksumMismatch)
        ),
        "a signed package must not change the upstream pin for explicit paths"
    );

    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/frame-probes.pftrace");
    let session =
        TraceSession::open(tool, &fixture, &cancel).expect("open the trace with the signed tool");
    let page = session
        .query(aps_perfetto::QueryPreset::Slices, 0, 1, &cancel)
        .expect("query slices from the packaged tool");
    assert_eq!(page.rows.len(), 1);
    drop(session);

    let temp = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let tool_dir = temp.path().join("perfetto-tools");
    fs::create_dir(&tool_dir).unwrap();
    let mut bytes = fs::read(binary).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(tool_dir.join("trace_processor_shell"), bytes).unwrap();
    assert!(matches!(
        TraceProcessor::from_packaged_resources(temp.path(), &cancel),
        Err(aps_perfetto::PerfettoError::ToolChecksumMismatch)
    ));
}

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn tool_path() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "trace_processor_shell.exe"
    } else {
        "trace_processor_shell"
    };
    let path = repository_root().join("build/perfetto-tools").join(name);
    path.is_file().then_some(path)
}

fn fixture_path() -> Option<PathBuf> {
    let path = repository_root()
        .join("rust-desktop/crates/aps-perfetto/tests/fixtures/synthetic-empty.pftrace");
    path.is_file().then_some(path)
}

fn open_session() -> Option<(TraceProcessor, TraceSession, PathBuf)> {
    let tool_path = tool_path()?;
    let fixture = fixture_path()?;
    let cancel = CancellationToken::new();
    let tool = match TraceProcessor::from_repository(&repository_root(), &cancel) {
        Ok(tool) => tool,
        Err(error) => {
            eprintln!("skipping: pinned tool did not verify here: {error}");
            return None;
        }
    };
    match TraceSession::open(tool.clone(), &fixture, &cancel) {
        Ok(session) => Some((tool, session, tool_path)),
        Err(error) => panic!("pinned tool present but open failed: {error}"),
    }
}

#[test]
fn pinned_tool_runs_the_whole_catalog_against_the_synthetic_empty_trace() {
    let Some((_tool, session, _tool_path)) = open_session() else {
        eprintln!("skipping: pinned tool or fixture absent");
        return;
    };
    let cancel = CancellationToken::new();
    let mode = session.mode();
    assert!(
        matches!(
            mode,
            TraceSessionMode::Warm | TraceSessionMode::OneShotFallback
        ),
        "unexpected session mode {mode:?}"
    );
    let warm_name = session.warm_session_name();
    eprintln!(
        "pinned tool {} session mode {:?} session name {:?}",
        PINNED_VERSION, mode, warm_name
    );
    if mode == TraceSessionMode::Warm {
        assert!(session.is_warm());
        assert!(warm_name.is_some());
    }

    for query in diagnostic_queries() {
        let result = session
            .diagnostic(query, &cancel)
            .unwrap_or_else(|error| panic!("{} failed: {error}", query.id));
        assert_eq!(result.query_id, query.id);
        assert_eq!(result.schema_version, PINNED_VERSION);
        let declared: Vec<&str> = query.columns.to_vec();
        let actual: Vec<&str> = result.columns.iter().map(String::as_str).collect();
        assert_eq!(actual, declared, "{} columns", query.id);
        assert!(result.rows.len() <= MAX_DIAGNOSTIC_ROWS, "{}", query.id);
        for row in &result.rows {
            assert_eq!(row.len(), result.columns.len(), "{} row width", query.id);
        }
        // The Compose schema test expects every diagnostic to execute.
        let finding = evaluate_finding(query, &result);
        assert!(finding.is_some(), "{} finding", query.id);
    }

    // The core preset resolves and runs end to end.
    let core = diagnostic_preset(Some("core"));
    assert_eq!(core.queries().count(), 8);
    for query in core.queries() {
        session
            .diagnostic(query, &cancel)
            .unwrap_or_else(|error| panic!("core {} failed: {error}", query.id));
    }

    // Slice search is safely escaped and bounded on a real trace.
    let hits = session
        .search_slices("it's main", 200, &cancel)
        .expect("search");
    assert!(hits.len() <= 200);
    let bounded = session
        .search_slices_bounded("main", 1, &cancel)
        .expect("bounded search");
    assert!(bounded.hits.len() <= 1);
    assert!(!bounded.term.is_empty());

    drop(session);
    // Drop must have stopped the owned daemon: a second kill finds no session.
    if let Some(name) = warm_name {
        let status = Command::new(_tool_path)
            .env_clear()
            .args(["server", "kill", name.as_str()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("kill invocation");
        assert!(!status.success(), "warm server survived TraceSession Drop");
    }
}

#[test]
fn pinned_diagnostics_distinguish_processes_from_packages_without_duplicating_rows() {
    let Some((tool, _, tool_path)) = open_session() else {
        eprintln!("skipping: pinned tool or fixture absent");
        return;
    };
    let temp = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let trace = temp.path().join("diagnostic-package.pftrace");
    let text =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/diagnostic-package.textproto");
    let conversion = Command::new(tool_path)
        .args(["util", "text_to_binary"])
        .arg(text)
        .arg(&trace)
        .output()
        .unwrap();
    assert!(conversion.status.success(), "{:?}", conversion.stderr);
    let cancel = CancellationToken::new();
    let session = TraceSession::open(tool, &trace, &cancel).unwrap();
    for id in ["frame_jank", "input_latency"] {
        let query = aps_perfetto::diagnostic_query(id).unwrap();
        let result = session.diagnostic(query, &cancel).unwrap();
        assert_eq!(
            result.columns.last().map(String::as_str),
            Some("package_name")
        );
        assert_eq!(result.rows.len(), 3, "{id}");
        for (process, package) in [
            ("com.example.render:worker", Some("com.example.render")),
            ("shared:worker", None),
            ("unknown:worker", None),
        ] {
            let row = result
                .rows
                .iter()
                .find(|row| row[0].as_deref() == Some(process))
                .unwrap();
            assert_eq!(row[1].as_deref(), Some("1"), "{id}: {process}");
            assert_eq!(row.last().unwrap().as_deref(), package, "{id}: {process}");
        }
    }
}

#[test]
fn pinned_tool_fails_closed_on_an_invalid_trace() {
    if tool_path().is_none() {
        eprintln!("skipping: pinned tool absent");
        return;
    }
    let cancel = CancellationToken::new();
    let tool = match TraceProcessor::from_repository(&repository_root(), &cancel) {
        Ok(tool) => tool,
        Err(error) => {
            eprintln!("skipping: pinned tool did not verify here: {error}");
            return;
        }
    };
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let bad = std::env::temp_dir().join(format!(
        "aps-perfetto-invalid-{}-{unique}.pftrace",
        std::process::id()
    ));
    fs::write(&bad, b"this is not a perfetto trace").expect("write invalid fixture");
    let opened = TraceSession::open(tool, &bad, &cancel);
    let _ = fs::remove_file(&bad);
    match opened {
        Ok(session) => {
            // Hosts without warm support verify through one-shot, which also
            // rejects the bytes; a successful open would be a real regression.
            drop(session);
            panic!("invalid trace was accepted");
        }
        Err(error) => {
            assert_eq!(error, aps_perfetto::PerfettoError::InvalidTrace);
        }
    }
}
