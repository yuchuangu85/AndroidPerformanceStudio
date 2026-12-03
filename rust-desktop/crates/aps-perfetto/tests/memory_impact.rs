use aps_perfetto::memory_impact::{ImpactCoverage, ImpactKind, ImpactSignal};
use aps_perfetto::{PerfettoError, TraceProcessor, TraceSession};
use aps_platform::CancellationToken;
use std::path::Path;

#[test]
fn one_trace_window_keeps_process_and_machine_evidence_distinct() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let cancel = CancellationToken::new();
    let processor = match TraceProcessor::from_repository(&root, &cancel) {
        Ok(processor) => processor,
        Err(PerfettoError::ToolMissing | PerfettoError::UnsupportedHost)
            if std::env::var_os("APS_REQUIRE_TRACE_PROCESSOR").is_none() =>
        {
            eprintln!("Pinned Trace Processor unavailable; skipping real SQL");
            return;
        }
        Err(error) => panic!("{error}"),
    };
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/memory-impact.pftrace");
    let session = TraceSession::open(processor, &path, &cancel).unwrap();
    let targets = session.memory_impact_targets(&cancel).unwrap();
    assert_eq!(targets.start_ns, 90);
    let target = |name: &str| {
        targets
            .targets
            .iter()
            .find(|t| t.name.as_deref() == Some(name))
            .unwrap()
    };
    let app = target("com.example.impact");
    let reused = target("reused30");
    let other = target("other.impact");
    assert_eq!(app.pid, reused.pid);
    assert_ne!(app.upid, reused.upid);
    let by_pid = session
        .memory_impact_targets_for_pid(Some(app.pid), &cancel)
        .unwrap();
    assert!(!by_pid.truncated);
    assert!(by_pid.targets.iter().all(|row| row.pid == app.pid));
    assert!(by_pid.targets.iter().any(|row| row.upid == app.upid));
    assert!(by_pid.targets.iter().any(|row| row.upid == reused.upid));

    let report = session.memory_impact(app.upid, 105, 128, &cancel).unwrap();
    let lane = |kind| report.signals.iter().find(|s| s.kind == kind).unwrap();
    let spans = |signal: &ImpactSignal| {
        signal
            .events
            .iter()
            .map(|e| (e.start_ns, e.end_ns))
            .collect::<Vec<_>>()
    };
    assert_eq!(spans(lane(ImpactKind::GarbageCollection)), vec![(105, 109)]);
    assert_eq!(spans(lane(ImpactKind::ProcessReclaim)), vec![(105, 108)]);
    assert_eq!(spans(lane(ImpactKind::SystemReclaim)), vec![(111, 111)]);
    assert_eq!(spans(lane(ImpactKind::SystemIo)), vec![(112, 112)]);
    assert_eq!(spans(lane(ImpactKind::PageFault)), vec![(110, 110)]);
    assert_eq!(spans(lane(ImpactKind::Runnable)), vec![(105, 120)]);
    assert_eq!(spans(lane(ImpactKind::LockWait)), vec![(121, 124)]);
    assert_eq!(spans(lane(ImpactKind::IoWait)), vec![(126, 128)]);
    assert_eq!(spans(lane(ImpactKind::MainRunning)), vec![(120, 126)]);
    assert_eq!(
        lane(ImpactKind::ActualFrame).coverage,
        ImpactCoverage::Unavailable
    );
    let runnable = &lane(ImpactKind::Runnable).events[0];
    assert!(runnable.overlaps(&lane(ImpactKind::GarbageCollection).events[0]));
    assert!(runnable.overlaps(&lane(ImpactKind::PageFault).events[0]));
    assert!(!runnable.overlaps(&lane(ImpactKind::LockWait).events[0]));
    assert!(!runnable.overlaps(&lane(ImpactKind::IoWait).events[0]));
    let alternative = session.memory_impact(app.upid, 125, 128, &cancel).unwrap();
    let coverage = |kind| {
        alternative
            .signals
            .iter()
            .find(|s| s.kind == kind)
            .unwrap()
            .coverage
    };
    assert_eq!(
        coverage(ImpactKind::GarbageCollection),
        ImpactCoverage::NoEventsInWindow
    );
    assert_eq!(coverage(ImpactKind::IoWait), ImpactCoverage::Observed);
    let other = session
        .memory_impact(other.upid, 105, 128, &cancel)
        .unwrap();
    assert_eq!(other.signals[0].events[0].start_ns, 113);
    assert_eq!(other.signals[1].coverage, ImpactCoverage::Unavailable);
    assert_eq!(other.signals[4].coverage, ImpactCoverage::Unavailable);
    // Background observations are machine context even for this other app.
    assert_eq!(spans(&other.signals[2]), vec![(111, 111)]);

    let reused_report = session
        .memory_impact(reused.upid, 171, 301, &cancel)
        .unwrap();
    assert_eq!(spans(&reused_report.signals[0]), vec![(176, 180)]);
    assert_eq!(reused_report.signals[3].coverage, ImpactCoverage::Truncated);
    assert_eq!(reused_report.signals[3].events.len(), 100);
    assert_eq!(
        session.memory_impact(app.upid, 171, 301, &cancel),
        Err(PerfettoError::InvalidPage)
    );
    assert_eq!(
        session.memory_impact(app.upid, 89, 125, &cancel),
        Err(PerfettoError::InvalidPage)
    );
    assert_eq!(
        session.memory_impact(app.upid, 126, 125, &cancel),
        Err(PerfettoError::InvalidPage)
    );
    assert_eq!(
        session.memory_impact(app.upid, i64::MIN, i64::MAX, &cancel),
        Err(PerfettoError::InvalidPage)
    );
    cancel.cancel();
    assert_eq!(
        session.memory_impact(app.upid, 105, 125, &cancel),
        Err(PerfettoError::Cancelled)
    );
}
