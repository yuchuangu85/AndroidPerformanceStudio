use aps_perfetto::{PerfettoError, TraceProcessor, TraceSession};
use aps_platform::CancellationToken;
use std::path::Path;

fn open(fixture: &str) -> Option<TraceSession> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let cancel = CancellationToken::new();
    let tool = match TraceProcessor::from_repository(&root, &cancel) {
        Ok(tool) => tool,
        Err(PerfettoError::ToolMissing | PerfettoError::UnsupportedHost)
            if std::env::var_os("APS_REQUIRE_TRACE_PROCESSOR").is_none() =>
        {
            eprintln!("Pinned Trace Processor unavailable; skipping real SQL");
            return None;
        }
        Err(error) => panic!("{error}"),
    };
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(fixture);
    Some(TraceSession::open(tool, &path, &cancel).unwrap())
}

#[test]
fn explicit_layer_owner_bounds_reuse_and_shared_buffer_observations() {
    let Some(trace) = open("graphics-memory.pftrace") else {
        return;
    };
    let cancel = CancellationToken::new();
    let report = trace.graphics_memory(10030, 100, 114, &cancel).unwrap();
    assert_eq!(report.source_digest, trace.source_digest());
    assert!(report.coverage.layer_snapshots_in_trace);
    assert!(report.coverage.transactions_in_trace);
    assert!(!report.coverage.detected_loss);
    assert_eq!(report.coverage.unattributed_epochs, 1);
    let bounds: Vec<_> = report
        .layers
        .iter()
        .map(|l| (l.layer_id, l.epoch, l.create_ns, l.destroy_ns))
        .collect();
    assert_eq!(
        bounds,
        [
            (1, 1, Some(100), Some(106)),
            (1, 2, Some(107), Some(112)),
            (4, 1, Some(108), None)
        ]
    );
    assert_eq!(report.distinct_submitted_buffer_ids, 3);
    assert_eq!(report.buffer_submissions.len(), 4);
    assert_eq!(report.buffer_submissions[0].buffer_id, 0xF00000000000D00D);
    assert!(report.buffer_submissions[0].seen_on_other_layer);
    assert!(report.buffer_submissions[1].seen_on_other_layer);
    assert!(!report.buffer_submissions[2].seen_on_other_layer);
    let submitter = trace.graphics_memory(10051, 100, 114, &cancel).unwrap();
    assert!(submitter.layers.is_empty());
    let narrow = trace.graphics_memory(10030, 103, 106, &cancel).unwrap();
    assert_eq!(narrow.layers.len(), 1);
    assert_eq!(narrow.layers[0].create_ns, None);
    assert_eq!(narrow.layers[0].destroy_ns, None);
    assert!(narrow.buffer_submissions.is_empty());
    assert_eq!(
        trace.graphics_memory(10030, 99, 114, &cancel),
        Err(PerfettoError::InvalidPage)
    );
}

#[test]
fn loss_and_ambiguous_source_do_not_link_layer_or_buffer_lifetimes() {
    let cancel = CancellationToken::new();
    let Some(loss) = open("graphics-memory-loss.pftrace") else {
        return;
    };
    let result = loss.graphics_memory(10030, 100, 115, &cancel).unwrap();
    assert!(result.coverage.detected_loss);
    assert!(!result.layers.is_empty());
    assert!(result.layers.iter().all(|layer| {
        layer.epoch == 0
            && layer.create_ns.is_none()
            && layer.destroy_ns.is_none()
            && layer.first_seen_ns == layer.last_seen_ns
    }));
    assert!(result.buffer_submissions.is_empty());
    let ambiguous = open("graphics-memory-ambiguous.pftrace").unwrap();
    let result = ambiguous.graphics_memory(10030, 100, 115, &cancel).unwrap();
    assert!(result.coverage.ambiguous_source);
    assert!(result.layers.is_empty());
    assert!(result.buffer_submissions.is_empty());
    let empty = open("memory-impact.pftrace").unwrap();
    let result = empty.graphics_memory(10030, 90, 456, &cancel).unwrap();
    assert!(!result.coverage.layer_snapshots_in_trace);
    assert!(!result.coverage.transactions_in_trace);
    assert!(result.layers.is_empty());
}

#[test]
fn app_breadcrumbs_join_only_the_same_trace_owner_token_and_complete_window() {
    use aps_perfetto::graphics_memory::fixture::{
        FixtureLayerEvidence, GraphicsFixtureOperation::*,
    };
    let Some(trace) = open("graphics-memory-fixture-app.pftrace") else {
        return;
    };
    let cancel = CancellationToken::new();
    let resources = trace.graphics_memory(10030, 100, 159, &cancel).unwrap();
    let report = trace.graphics_fixture_events(&resources, &cancel).unwrap();
    assert_eq!(
        report
            .events
            .iter()
            .map(|e| e.operation)
            .collect::<Vec<_>>(),
        [
            Decode,
            SurfaceCreate,
            TextureUpload,
            SurfaceSubmit,
            SurfaceDestroy
        ]
    );
    assert_eq!(report.layer_links.len(), 1, "{report:?}, {resources:?}");
    let link = &report.layer_links[0];
    assert_eq!(link.layer_id, 99);
    assert_eq!(link.evidence, FixtureLayerEvidence::Epoch(1));
    assert_eq!(resources.buffer_submissions[0].layer_id, link.layer_id);
    assert_eq!(link.upid, report.events[0].upid);

    let wrong_owner = trace.graphics_memory(10031, 100, 159, &cancel).unwrap();
    let report = trace
        .graphics_fixture_events(&wrong_owner, &cancel)
        .unwrap();
    assert!(report.events.is_empty() && report.layer_links.is_empty());

    let partial = trace.graphics_memory(10030, 100, 146, &cancel).unwrap();
    let report = trace.graphics_fixture_events(&partial, &cancel).unwrap();
    assert_eq!(report.events.len(), 4);
    assert!(report.layer_links.is_empty());

    let foreign = open("graphics-memory.pftrace").unwrap();
    assert_eq!(
        foreign.graphics_fixture_events(&resources, &cancel),
        Err(PerfettoError::SourceChanged)
    );
}

#[test]
fn exact_snapshot_can_link_without_inventing_lifecycle_or_buffer_bytes() {
    use aps_perfetto::graphics_memory::fixture::FixtureLayerEvidence;
    let Some(trace) = open("graphics-memory-fixture-snapshots.pftrace") else {
        return;
    };
    let cancel = CancellationToken::new();
    let resources = trace.graphics_memory(10030, 100, 159, &cancel).unwrap();
    assert!(!resources.coverage.transactions_in_trace);
    assert!(resources.buffer_submissions.is_empty());
    let result = trace.graphics_fixture_events(&resources, &cancel).unwrap();
    assert_eq!(result.layer_links.len(), 1);
    assert_eq!(result.layer_links[0].layer_id, 99);
    assert_eq!(
        result.layer_links[0].evidence,
        FixtureLayerEvidence::SnapshotAt(117)
    );
    let trace = open("graphics-memory-fixture-conflict.pftrace").unwrap();
    let resources = trace.graphics_memory(10030, 100, 159, &cancel).unwrap();
    assert!(resources.coverage.ambiguous_source);
    let result = trace.graphics_fixture_events(&resources, &cancel).unwrap();
    assert_eq!(result.events.len(), 5);
    assert!(result.layer_links.is_empty());
}

#[test]
#[ignore = "requires a private authorized fixture trace and its observed owner UID"]
fn device_fixture_records_operations_and_tagged_resource() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let cancel = CancellationToken::new();
    let tool = TraceProcessor::from_repository(&root, &cancel).unwrap();
    let path = std::env::var_os("APS_GRAPHICS_FIXTURE_TRACE").unwrap();
    let uid = std::env::var("APS_GRAPHICS_FIXTURE_UID")
        .unwrap()
        .parse()
        .unwrap();
    let trace = TraceSession::open(tool, Path::new(&path), &cancel).unwrap();
    let (start, end) = trace.graphics_memory_bounds(&cancel).unwrap().unwrap();
    let resources = trace.graphics_memory(uid, start, end, &cancel).unwrap();
    let report = trace.graphics_fixture_events(&resources, &cancel).unwrap();
    assert_eq!(report.events.len(), 5);
    assert_eq!(report.layer_links.len(), 1, "{:?}", resources.coverage);
    eprintln!(
        "Operations: {} · resource evidence: {:?}",
        report.events.len(),
        report.layer_links[0].evidence
    );
}
