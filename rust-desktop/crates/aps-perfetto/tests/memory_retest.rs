//! Pinned Trace Processor fixture: real Android FrameTimeline packets and
//! ftrace atrace markers, with foreign-target and incomplete samples.
use aps_perfetto::memory_retest::{RetestFrames, RetestGc, RetestMetric};
use aps_perfetto::{PerfettoError, TraceProcessor, TraceSession};
use aps_platform::{CancellationToken, TempWorkspace};
use std::path::Path;

fn varint(out: &mut Vec<u8>, mut n: u64) {
    while n >= 128 {
        out.push((n as u8 & 127) | 128);
        n >>= 7;
    }
    out.push(n as u8);
}

fn int(out: &mut Vec<u8>, id: u64, n: u64) {
    varint(out, id << 3);
    varint(out, n);
}

fn bytes(out: &mut Vec<u8>, id: u64, value: &[u8]) {
    varint(out, (id << 3) | 2);
    varint(out, value.len() as u64);
    out.extend(value);
}

fn msg(out: &mut Vec<u8>, id: u64, fields: impl FnOnce(&mut Vec<u8>)) {
    let mut value = Vec::new();
    fields(&mut value);
    bytes(out, id, &value);
}

fn print(bundle: &mut Vec<u8>, ts: u64, thread: u64, label: &str) {
    msg(bundle, 2, |event| {
        int(event, 1, ts);
        int(event, 2, thread);
        msg(event, 3, |print| bytes(print, 2, label.as_bytes()));
    });
}

fn frame(
    trace: &mut Vec<u8>,
    id: u64,
    pid: u64,
    start: u64,
    dur: Option<u64>,
    layer: &str,
    dropped: bool,
) {
    msg(trace, 1, |packet| {
        int(packet, 8, start);
        msg(packet, 76, |event| {
            msg(event, 4, |frame| {
                int(frame, 1, id);
                int(frame, 2, id + 80);
                int(frame, 3, id + 100);
                int(frame, 4, pid);
                bytes(frame, 5, layer.as_bytes());
                int(frame, 6, if dropped { 4 } else { 1 });
                int(frame, 9, 1);
            });
        });
    });
    if let Some(dur) = dur {
        msg(trace, 1, |packet| {
            int(packet, 8, start + dur);
            msg(packet, 76, |event| msg(event, 5, |end| int(end, 1, id)));
        });
    }
}

fn trace(add_open_frame: bool, ftrace_loss: bool) -> Vec<u8> {
    let mut trace = Vec::new();
    msg(&mut trace, 1, |packet| {
        msg(packet, 2, |tree| {
            for (pid, name) in [(30, "example.retest"), (40, "other.app")] {
                msg(tree, 1, |proc| {
                    int(proc, 1, pid);
                    bytes(proc, 3, name.as_bytes());
                });
            }
            msg(tree, 2, |thread| {
                int(thread, 1, 31);
                int(thread, 3, 30);
            });
        });
    });
    msg(&mut trace, 1, |packet| {
        msg(packet, 1, |bundle| {
            int(bundle, 1, 0);
            if ftrace_loss {
                int(bundle, 3, 1);
            }
            print(bundle, 50, 30, "I|30|start");
            print(bundle, 105, 30, "B|30|Background concurrent copying GC");
            print(bundle, 108, 31, "B|30|Other concurrent copying GC");
            print(bundle, 110, 40, "B|40|Foreign concurrent copying GC");
            print(bundle, 117, 30, "E|30");
            print(bundle, 121, 31, "E|30");
            print(bundle, 125, 40, "E|40");
            print(bundle, 130, 30, "B|30|Choreographer#doFrame");
            print(bundle, 190, 30, "E|30");
            print(bundle, 500, 30, "I|30|end");
        });
    });
    frame(&mut trace, 1, 30, 130, Some(5), "main#7", false);
    frame(&mut trace, 2, 30, 143, Some(12), "main#7", false);
    frame(&mut trace, 3, 30, 159, Some(17), "main#7", false);
    frame(&mut trace, 4, 30, 188, Some(22), "main#7", false); // crosses end
    frame(&mut trace, 5, 30, 181, Some(3), "second#8", false);
    frame(&mut trace, 6, 30, 186, Some(3), "second#8", true);
    frame(&mut trace, 7, 40, 150, Some(40), "other", false);
    if add_open_frame {
        frame(&mut trace, 8, 30, 191, None, "main#7", false);
    }
    trace
}

fn tool(cancel: &CancellationToken) -> Option<TraceProcessor> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    match TraceProcessor::from_repository(&root, cancel) {
        Ok(tool) => Some(tool),
        Err(PerfettoError::ToolMissing | PerfettoError::UnsupportedHost)
            if std::env::var_os("APS_REQUIRE_TRACE_PROCESSOR").is_none() =>
        {
            eprintln!("Pinned Trace Processor unavailable; skipping real SQL");
            None
        }
        Err(error) => panic!("{error}"),
    }
}

#[test]
fn process_scoped_actual_frames_and_concurrent_gc_are_separate_metrics() {
    let cancel = CancellationToken::new();
    let Some(tool) = tool(&cancel) else {
        return;
    };
    let temp = TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let path = temp.path().join("memory-retest.pftrace");
    std::fs::write(&path, trace(false, false)).unwrap();
    let session = TraceSession::open(tool, &path, &cancel).unwrap();
    let targets = session.memory_impact_targets(&cancel).unwrap();
    let target = targets.targets.iter().find(|t| t.pid == 30).unwrap();
    let report = session
        .memory_retest(target.upid, 100, 200, &cancel)
        .unwrap();
    let timeline = session
        .memory_impact(target.upid, 100, 200, &cancel)
        .unwrap();
    let frames = timeline
        .signals
        .iter()
        .find(|s| s.kind == aps_perfetto::memory_impact::ImpactKind::ActualFrame)
        .unwrap();
    assert!(!frames.events.is_empty());
    assert!(
        frames
            .events
            .iter()
            .all(|e| e.start_ns >= 100 && e.end_ns <= 200 && e.end_ns > e.start_ns)
    );
    assert!(
        frames
            .events
            .iter()
            .all(|e| e.label.as_deref() != Some("foreign"))
    );
    assert_eq!(report.source_digest, session.source_digest());
    assert_eq!(report.process_name.as_deref(), Some("example.retest"));
    assert_eq!(report.pid, 30);
    assert_eq!(report.allocations, RetestMetric::Unavailable);
    assert_eq!(
        report.gc,
        RetestMetric::Observed(RetestGc {
            events: 2,
            covered_ns: 16
        })
    );
    assert_eq!(
        report.frames,
        RetestMetric::Observed(vec![
            RetestFrames {
                layer_name: "main#7".into(),
                frames: 3,
                dropped_frames: 0,
                p95_duration_ns: 17
            },
            RetestFrames {
                layer_name: "second#8".into(),
                frames: 1,
                dropped_frames: 1,
                p95_duration_ns: 3
            },
        ])
    );
    let clipped = session
        .memory_retest(target.upid, 110, 119, &cancel)
        .unwrap();
    assert_eq!(
        clipped.gc,
        RetestMetric::Observed(RetestGc {
            events: 2,
            covered_ns: 9
        })
    );
    assert_eq!(clipped.frames, RetestMetric::Unavailable);
    let empty = session
        .memory_retest(target.upid, 215, 225, &cancel)
        .unwrap();
    assert_eq!(
        empty.gc,
        RetestMetric::Observed(RetestGc {
            events: 0,
            covered_ns: 0
        })
    );
    assert_eq!(
        session.memory_retest(target.upid, 0, 200, &cancel),
        Err(PerfettoError::InvalidPage)
    );
    assert_eq!(
        session.memory_retest(target.upid + 1000, 100, 200, &cancel),
        Err(PerfettoError::InvalidPage)
    );
}

#[test]
fn incomplete_frames_are_not_substituted_with_sched_or_gc_data() {
    let cancel = CancellationToken::new();
    let Some(tool) = tool(&cancel) else {
        return;
    };
    let temp = TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let path = temp.path().join("open-frame.pftrace");
    std::fs::write(&path, trace(true, false)).unwrap();
    let session = TraceSession::open(tool, &path, &cancel).unwrap();
    let targets = session.memory_impact_targets(&cancel).unwrap();
    let target = targets.targets.iter().find(|t| t.pid == 30).unwrap();
    let result = session
        .memory_retest(target.upid, 100, 200, &cancel)
        .unwrap();
    assert_eq!(result.frames, RetestMetric::Incomplete);
    let impact = session
        .memory_impact(target.upid, 100, 200, &cancel)
        .unwrap();
    assert_eq!(
        impact
            .signals
            .iter()
            .find(|s| s.kind == aps_perfetto::memory_impact::ImpactKind::ActualFrame)
            .unwrap()
            .coverage,
        aps_perfetto::memory_impact::ImpactCoverage::Incomplete
    );
    assert!(matches!(result.gc, RetestMetric::Observed(_)));
}

#[test]
fn ftrace_loss_blocks_gc_without_erasing_frame_timeline() {
    let cancel = CancellationToken::new();
    let Some(tool) = tool(&cancel) else {
        return;
    };
    let temp = TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let path = temp.path().join("lost-gc.pftrace");
    std::fs::write(&path, trace(false, true)).unwrap();
    let session = TraceSession::open(tool, &path, &cancel).unwrap();
    let targets = session.memory_impact_targets(&cancel).unwrap();
    let target = targets.targets.iter().find(|t| t.pid == 30).unwrap();
    let result = session
        .memory_retest(target.upid, 100, 200, &cancel)
        .unwrap();
    assert_eq!(result.gc, RetestMetric::Incomplete);
    assert!(matches!(result.frames, RetestMetric::Observed(_)));
}
