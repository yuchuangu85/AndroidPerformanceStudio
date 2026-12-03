//! Real Trace Processor integration on a synthetic legacy heapprofd packet.
use aps_perfetto::heap_profile::{HeapProfileKind, HeapProfileWindow, HeapStackCompleteness};
use aps_perfetto::memory_retest::RetestMetric;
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

fn trace(add_rate_deltas: bool, buffer_overrun: bool) -> Vec<u8> {
    trace_with_sites(add_rate_deltas, buffer_overrun, 0)
}
fn trace_with_sites(add_rate_deltas: bool, buffer_overrun: bool, extra_sites: u64) -> Vec<u8> {
    let mut trace = Vec::new();
    msg(&mut trace, 1, |packet| {
        msg(packet, 6, |snapshot| {
            for id in [6, 4] {
                msg(snapshot, 1, |clock| {
                    int(clock, 1, id);
                    int(clock, 2, 0);
                });
            }
        });
    });
    msg(&mut trace, 1, |packet| {
        int(packet, 10, 1);
        int(packet, 41, 1);
        int(packet, 8, 500);
        msg(packet, 37, |profile| {
            for (i, x) in [
                &b"fixture.dex"[..],
                &b"libfixture.so"[..],
                &b"int test.Profile.make()"[..],
                &b"int test.Profile.other()"[..],
                &b"test.Profile.leaf"[..],
                &b"alloc_leaf"[..],
                &b"\x01\x23\x45\x67"[..],
            ]
            .into_iter()
            .enumerate()
            {
                msg(profile, 1, |string| {
                    int(string, 1, i as u64 + 1);
                    bytes(string, 2, x);
                });
            }
            for id in 1..=2 {
                msg(profile, 4, |mapping| {
                    int(mapping, 1, id);
                    int(mapping, 4, 0x1000);
                    int(mapping, 5, 0x3000);
                    int(mapping, 7, id);
                    int(mapping, 2, 7);
                    if id == 2 {
                        int(mapping, 8, 0x80);
                    }
                });
            }
            for (id, name, mapping) in [(1, 3, 1), (2, 4, 1), (3, 5, 1), (4, 6, 2)] {
                msg(profile, 2, |frame| {
                    int(frame, 1, id);
                    int(frame, 2, name);
                    int(frame, 3, mapping);
                    int(frame, 4, 0x100 + id * 16);
                });
            }
            for (id, parent, leaf) in [(1, 1, 3), (2, 2, 3), (3, 1, 4), (4, 2, 4)] {
                msg(profile, 3, |callstack| {
                    int(callstack, 1, id);
                    int(callstack, 2, parent);
                    int(callstack, 2, leaf);
                });
            }
            for id in 10..10 + extra_sites {
                msg(profile, 2, |frame| {
                    int(frame, 1, id);
                    int(frame, 2, 3);
                    int(frame, 3, 1);
                    int(frame, 4, 0x1000 + id * 16);
                });
                msg(profile, 3, |stack| {
                    int(stack, 1, id);
                    int(stack, 2, id);
                });
            }
            let mut samples = vec![
                ("com.android.art", 100, 1, 1, 100, 0),
                ("com.android.art", 100, 2, 1, 200, 0),
                ("com.android.art", 200, 1, 2, 300, 0),
                ("libc.malloc", 100, 3, 1, 80, 0),
            ];
            if add_rate_deltas {
                samples.extend([
                    ("custom", 50, 0, 0, 0, 0),
                    ("custom", 100, 4, 1, 60, 0),
                    ("custom", 110, 0, 0, 0, 0),
                    ("unsampled", 50, 0, 0, 0, 0),
                    ("unsampled", 110, 0, 0, 0, 0),
                    ("com.android.art", 200, 2, 2, 220, 0),
                    ("libc.malloc", 300, 3, 2, 180, 80),
                ]);
            } else {
                samples.push(("custom", 100, 3, 1, 60, 0));
            }
            for id in 10..10 + extra_sites {
                samples.push(("com.android.art", 400, id, 1, 16, 0));
            }
            for (heap, ts, id, count, sized, freed) in samples {
                msg(profile, 5, |dump| {
                    int(dump, 1, 53);
                    bytes(dump, 11, heap.as_bytes());
                    int(dump, 9, ts);
                    if buffer_overrun && ts == 300 {
                        int(dump, 7, 1);
                    }
                    if id == 0 {
                        return;
                    }
                    msg(dump, 2, |row| {
                        int(row, 1, id);
                        int(row, 2, sized);
                        int(row, 5, count);
                        if freed > 0 {
                            int(row, 3, freed);
                            int(row, 6, 1);
                        }
                    });
                });
            }
        });
    });
    trace
}

fn pinned_repository() -> Option<std::path::PathBuf> {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let binary = if cfg!(windows) {
        "trace_processor_shell.exe"
    } else {
        "trace_processor_shell"
    };
    if !repository
        .join("build/perfetto-tools")
        .join(binary)
        .is_file()
    {
        assert!(
            std::env::var_os("APS_REQUIRE_TRACE_PROCESSOR").is_none(),
            "Pinned Trace Processor is required for this run"
        );
        eprintln!("Pinned Trace Processor unavailable; test not exercised");
        return None;
    }
    Some(repository)
}

#[test]
fn allocation_analysis_uses_full_scope_and_keeps_shared_leaf_paths_separate() {
    let Some(repository) = pinned_repository() else {
        return;
    };
    let cancel = CancellationToken::new();
    let root = TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let path = root.path().join("analysis.pftrace");
    std::fs::write(&path, trace(false, false)).unwrap();
    if let Some(destination) = std::env::var_os("APS_ALLOCATION_TEST_TRACE") {
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(destination)
            .and_then(|mut file| std::io::Write::write_all(&mut file, &trace(false, false)))
            .unwrap();
    }
    let session = TraceSession::open(
        TraceProcessor::from_repository(&repository, &cancel).unwrap(),
        &path,
        &cancel,
    )
    .unwrap();
    let a = session
        .heap_allocation_analysis(HeapProfileKind::Art, Some(53), None, None, &cancel)
        .unwrap();
    assert_eq!(a.metrics.allocated_bytes, 500);
    assert_eq!(a.metrics.allocated_count, 3);
    assert!(!a.tree_incomplete, "{a:?}");
    assert!(!a.detected_loss);
    assert_eq!(
        a.nodes
            .iter()
            .filter(|n| n.depth == 0)
            .map(|n| n.bytes)
            .sum::<u64>(),
        500
    );
    let leaves: Vec<_> = a.nodes.iter().filter(|n| n.self_bytes > 0).collect();
    assert_eq!(leaves.len(), 2);
    assert_ne!(leaves[0].parent, leaves[1].parent);
    assert_eq!(a.snapshots.len(), 2);
    assert_eq!(
        a.snapshots
            .iter()
            .map(|s| s.metrics.allocated_bytes)
            .sum::<u64>(),
        500
    );
    let subset = session
        .heap_allocation_analysis(
            HeapProfileKind::Art,
            Some(53),
            None,
            Some(HeapProfileWindow {
                start_ns: 200,
                end_ns: 201,
            }),
            &cancel,
        )
        .unwrap();
    assert_eq!(subset.metrics.allocated_bytes, 200);
    assert_eq!(subset.snapshots.len(), 1);
    let native = session
        .heap_allocation_analysis(HeapProfileKind::Native, Some(53), None, None, &cancel)
        .unwrap();
    assert_eq!(
        native.nodes.iter().filter(|n| n.depth == 0).count(),
        2,
        "different heaps must stay separate"
    );
    cancel.cancel();
    assert_eq!(
        session
            .heap_allocation_analysis(HeapProfileKind::Art, None, None, None, &cancel)
            .unwrap_err(),
        PerfettoError::Cancelled
    );
}

#[test]
fn allocation_analysis_marks_loss_and_refuses_a_partial_tree() {
    let Some(repository) = pinned_repository() else {
        return;
    };
    let cancel = CancellationToken::new();
    let root = TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let path = root.path().join("loss.pftrace");
    std::fs::write(&path, trace(true, true)).unwrap();
    let session = TraceSession::open(
        TraceProcessor::from_repository(&repository, &cancel).unwrap(),
        &path,
        &cancel,
    )
    .unwrap();
    let report = session
        .heap_allocation_analysis(HeapProfileKind::Native, Some(53), None, None, &cancel)
        .unwrap();
    assert!(report.detected_loss);
    assert!(report.metrics.allocated_bytes > 0);
    assert!(
        session
            .heap_allocation_analysis(HeapProfileKind::Art, None, Some(0), None, &cancel)
            .is_err()
    );
    assert!(
        session
            .heap_allocation_analysis(
                HeapProfileKind::Art,
                None,
                None,
                Some(HeapProfileWindow {
                    start_ns: 20,
                    end_ns: 10
                }),
                &cancel
            )
            .is_err()
    );
    let budget = root.path().join("budget.pftrace");
    let recorded = trace_with_sites(false, false, 4100);
    std::fs::write(&budget, recorded).unwrap();
    let session = TraceSession::open(
        TraceProcessor::from_repository(&repository, &cancel).unwrap(),
        &budget,
        &cancel,
    )
    .unwrap();
    let limited = session
        .heap_allocation_analysis(HeapProfileKind::Art, None, None, None, &cancel)
        .unwrap();
    assert!(limited.tree_incomplete, "{limited:?}");
    assert!(limited.nodes.is_empty());
    assert!(limited.metrics.allocated_bytes > 0);
}

#[test]
fn pinned_processor_expands_shared_leaf_stacks_and_preserves_heap_and_timestamp_identity() {
    let Some(repository) = pinned_repository() else {
        return;
    };
    let cancel = CancellationToken::new();
    let root = TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let path = root.path().join("heap-profile.pftrace");
    let mut recorded = trace(false, false);
    msg(&mut recorded, 1, |packet| {
        msg(packet, 61, |module| {
            bytes(module, 1, b"/fixture.dex");
            bytes(module, 2, b"\x01\x23\x45\x67");
            msg(module, 3, |pc| {
                int(pc, 1, 0x130);
                msg(pc, 2, |line| {
                    bytes(line, 1, b"test.Profile.leaf");
                    bytes(line, 2, b"Profile.java");
                    int(line, 3, 37);
                });
            });
            msg(module, 3, |pc| {
                int(pc, 1, 0x110);
                for name in [b"int test.Profile.make()".as_slice(), b"test.Others.inline"] {
                    msg(pc, 2, |line| {
                        bytes(line, 1, name);
                        bytes(line, 2, b"Profile.java");
                        int(line, 3, 20);
                    });
                }
            });
        });
    });
    std::fs::write(&path, recorded).unwrap();
    let session = TraceSession::open(
        TraceProcessor::from_repository(&repository, &cancel).unwrap(),
        &path,
        &cancel,
    )
    .unwrap();
    let page = session
        .heap_profile(HeapProfileKind::Art, Some(53), 0, 20, &cancel)
        .unwrap();
    assert_eq!(page.rows.len(), 2, "{page:?}");
    assert_ne!(page.rows[0].callsite_id, page.rows[1].callsite_id);
    assert_eq!(page.rows[0].leaf_frame, page.rows[1].leaf_frame);
    let first = session.heap_callstack(&page, 0, &cancel).unwrap();
    let second = session.heap_callstack(&page, 1, &cancel).unwrap();
    assert_eq!(first.completeness, HeapStackCompleteness::Complete);
    assert_eq!(second.completeness, HeapStackCompleteness::Complete);
    assert_eq!(first.frames.len(), 2);
    assert_ne!(
        first.frames[0].managed_method,
        second.frames[0].managed_method
    );
    assert_eq!(
        first.frames[1].managed_method.as_deref(),
        Some("test.Profile.leaf")
    );
    assert_eq!(
        second.frames[1].managed_method,
        first.frames[1].managed_method
    );
    assert_eq!(
        first.frames[1]
            .managed_position
            .as_ref()
            .map(|hint| (hint.file.as_str(), hint.line)),
        Some(("Profile.java", 37)),
        "{first:?}",
    );
    assert!(first.frames[0].managed_position.is_none());
    assert!(second.frames[0].managed_position.is_none());
    assert_eq!(
        session.heap_callstack(&page, 2, &cancel),
        Err(PerfettoError::InvalidPage)
    );

    let bounds = session.heap_profile_window(&cancel).unwrap().unwrap();
    assert!(bounds.start_ns <= 100 && bounds.end_ns >= 200);
    let narrow = session
        .heap_profile_in_window(
            HeapProfileKind::Art,
            None,
            Some(page.rows[0].upid),
            Some(HeapProfileWindow {
                start_ns: 200,
                end_ns: 201,
            }),
            0,
            1,
            &cancel,
        )
        .unwrap();
    assert_eq!(narrow.rows.len(), 1);
    assert!(!narrow.has_more);
    assert_eq!(narrow.rows[0].sample_rows, 1);
    assert_eq!(narrow.rows[0].first_observation_ns, Some(200));
    assert_eq!(narrow.rows[0].last_observation_ns, Some(200));

    let wrong_instance = session
        .heap_profile_in_window(
            HeapProfileKind::Art,
            Some(53),
            Some(page.rows[0].upid + 1),
            None,
            0,
            1,
            &cancel,
        )
        .unwrap();
    assert!(wrong_instance.rows.is_empty());

    let native = session
        .heap_profile(HeapProfileKind::Native, Some(53), 0, 20, &cancel)
        .unwrap();
    assert_eq!(native.rows.len(), 2);
    assert_eq!(native.rows[0].callsite_id, native.rows[1].callsite_id);
    assert_ne!(native.rows[0].heap_name, native.rows[1].heap_name);
    let stack = session.heap_callstack(&native, 0, &cancel).unwrap();
    let frame = stack.frames.last().unwrap();
    assert_eq!(frame.name.as_deref(), Some("alloc_leaf"));
    assert!(frame.module.as_deref().unwrap().ends_with("libfixture.so"));
    assert_eq!(frame.build_id.as_deref(), Some("01234567"));
    assert_eq!(frame.relative_pc, Some(0x140));
    assert_eq!(frame.mapping_exact_offset, Some(128));
    assert_eq!(frame.managed_method, None);

    let mut forged = page.clone();
    forged.rows[0].callsite_id ^= 1;
    assert_eq!(
        session.heap_callstack(&forged, 0, &cancel),
        Err(PerfettoError::InvalidPage)
    );
    let another = root.path().join("different.pftrace");
    let mut different_trace = trace(false, false);
    msg(&mut different_trace, 1, |packet| int(packet, 8, 1_000));
    std::fs::write(&another, different_trace).unwrap();
    let foreign_session = TraceSession::open(
        TraceProcessor::from_repository(&repository, &cancel).unwrap(),
        &another,
        &cancel,
    )
    .unwrap();
    let mut rebadged = page.clone();
    rebadged.source_digest = foreign_session.source_digest();
    assert_eq!(
        foreign_session.heap_callstack(&rebadged, 0, &cancel),
        Err(PerfettoError::SourceChanged)
    );
    cancel.cancel();
    assert_eq!(
        session.heap_callstack(&page, 0, &cancel),
        Err(PerfettoError::Cancelled)
    );
}

#[test]
fn allocation_rates_use_per_heap_observed_deltas_not_page_totals_or_window_width() {
    let Some(repository) = pinned_repository() else {
        return;
    };
    let cancel = CancellationToken::new();
    let root = TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let open = |name: &str, overrun| {
        let path = root.path().join(name);
        std::fs::write(&path, trace(true, overrun)).unwrap();
        TraceSession::open(
            TraceProcessor::from_repository(&repository, &cancel).unwrap(),
            &path,
            &cancel,
        )
        .unwrap()
    };
    let session = open("rates.pftrace", false);
    let page = session
        .heap_profile(HeapProfileKind::Art, Some(53), 0, 1, &cancel)
        .unwrap();
    assert!(page.has_more);
    let upid = page.rows[0].upid;
    let rates = |session: &TraceSession, upid, start_ns, end_ns| {
        session.heap_allocation_rates(upid, HeapProfileWindow { start_ns, end_ns }, &cancel)
    };

    let observed = rates(&session, upid, 0, 500).unwrap();
    assert!(
        !observed.detected_loss && !observed.truncated,
        "{observed:?}"
    );
    let [art, native, custom] = observed.rows.as_slice() else {
        panic!("Expected independent ART and Native heap rates: {observed:?}");
    };
    assert_eq!(
        (
            art.heap_name.as_str(),
            art.first_observation_ns,
            art.last_observation_ns
        ),
        ("com.android.art", 100, 200),
    );
    assert_eq!(art.allocated_bytes, 220);
    assert_eq!(art.bytes_per_second(), 2_200_000_000.0);
    assert_eq!(
        (
            native.heap_name.as_str(),
            native.first_observation_ns,
            native.last_observation_ns
        ),
        ("libc.malloc", 100, 300),
    );
    assert_eq!(native.allocated_bytes, 100);
    assert_eq!(native.bytes_per_second(), 500_000_000.0);
    // A single non-empty dump between two genuine empty dumps still has an
    // observed denominator. The first measured burst is not discarded.
    assert_eq!(
        (
            custom.heap_name.as_str(),
            custom.first_observation_ns,
            custom.last_observation_ns
        ),
        ("custom", 50, 110),
    );
    assert_eq!(custom.allocated_bytes, 60);
    assert_eq!(custom.bytes_per_second(), 1_000_000_000.0);
    let window = session.heap_profile_window(&cancel).unwrap().unwrap();
    let retest = session
        .memory_retest(upid, window.start_ns, window.end_ns, &cancel)
        .unwrap();
    let RetestMetric::Observed(same_rates) = retest.allocations else {
        panic!("Expected typed allocation evidence, not a substitute metric");
    };
    assert_eq!(
        same_rates,
        rates(&session, upid, window.start_ns, window.end_ns)
            .unwrap()
            .rows
    );
    assert_eq!(retest.gc, RetestMetric::Unavailable);
    assert_eq!(retest.frames, RetestMetric::Unavailable);
    // [start, end) omits edge samples, and an isolated observation cannot
    // be divided by an arbitrary window to manufacture a rate.
    assert!(rates(&session, upid, 100, 200).unwrap().rows.is_empty());
    assert!(rates(&session, upid, 101, 500).unwrap().rows.is_empty());
    assert!(rates(&session, upid + 1, 0, 500).unwrap().rows.is_empty());
    assert_eq!(
        rates(&session, upid, 200, 200),
        Err(PerfettoError::InvalidPage)
    );
    assert_eq!(
        rates(&session, upid, -1, 500),
        Err(PerfettoError::InvalidPage)
    );
    assert_eq!(
        rates(&session, 0, 100, 500),
        Err(PerfettoError::InvalidPage)
    );

    let lost = rates(&open("overrun.pftrace", true), upid, 0, 500).unwrap();
    assert!(lost.detected_loss);
    assert!(lost.rows.is_empty());
}
