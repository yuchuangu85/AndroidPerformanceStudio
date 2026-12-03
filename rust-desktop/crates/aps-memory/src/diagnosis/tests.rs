use super::*;

fn process(pid: u32, start_ticks: u64) -> DiagnosisProcess {
    DiagnosisProcess {
        serial: "emulator-5554".into(),
        pid,
        process_name: "dev.aps.example".into(),
        package_name: "dev.aps.example".into(),
        boot_id: "boot-identity".into(),
        start_ticks,
    }
}

fn draft(id: &str, pid: u32, start_ticks: u64) -> DiagnosisSession {
    DiagnosisSession::new(
        id.to_owned(),
        "Open and close Activity x5".into(),
        process(pid, start_ticks),
        2_000,
        1,
    )
    .unwrap()
}

fn sample(at: u64, pss: Option<u64>) -> DiagnosisSample {
    DiagnosisSample {
        start_ms: at,
        end_ms: at + 100,
        raw: Some(format!("meminfo at {at}")),
        pss_kib: pss,
        rss_kib: None,
        swap_pss_kib: None,
        breakdown: Default::default(),
        error: None,
    }
}

fn complete(
    id: &str,
    pid: u32,
    start_ticks: u64,
    before: Option<u64>,
    after: Option<u64>,
) -> DiagnosisSession {
    let mut run = draft(id, pid, start_ticks);
    run.record_sample(sample(700, before)).unwrap();
    run.mark_stage(DiagnosisStage::Reproduce, 1_000).unwrap();
    run.mark_stage(DiagnosisStage::Cooldown, 3_000).unwrap();
    run.record_sample(sample(4_900, after)).unwrap();
    run.finish(DiagnosisState::Completed, 5_300).unwrap();
    run
}

fn temp() -> aps_platform::TempWorkspace {
    aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap()
}

#[test]
fn durable_prefix_recovers_as_interrupted_without_mutating_disk_or_remarching_stages() {
    let dir = temp();
    let mut run = draft("first", 42, 1);
    run.save(dir.path()).unwrap();
    let stale = run.clone();
    run.record_sample(sample(700, Some(0))).unwrap();
    run.mark_stage(DiagnosisStage::Reproduce, 1_000).unwrap();
    run.save(dir.path()).unwrap();
    assert!(stale.save(dir.path()).is_err());
    let recovered = DiagnosisSession::load(dir.path(), "first").unwrap();
    assert_eq!(recovered.state, DiagnosisState::Interrupted);
    assert_eq!(recovered.stage(), DiagnosisStage::Reproduce);
    assert_eq!(recovered.samples[0].pss_kib, Some(0));
    assert_eq!(recovered.ended_ms, Some(1_000));
    assert_eq!(
        read_manifest(&manifest_path(dir.path(), "first").unwrap())
            .unwrap()
            .state,
        DiagnosisState::Recording
    );
    assert_eq!(DiagnosisSession::list(dir.path()).unwrap(), ["first"]);
    assert!(DiagnosisSession::load(dir.path(), "../first").is_err());
}

#[test]
fn refuses_non_append_updates_duplicate_keys_and_weak_identity() {
    let dir = temp();
    let mut first = draft("first", 42, 1);
    first.record_sample(sample(100, Some(9))).unwrap();
    first.save(dir.path()).unwrap();
    let mut replacement = first.clone();
    replacement.samples[0].pss_kib = Some(99);
    replacement
        .mark_stage(DiagnosisStage::Reproduce, 1_000)
        .unwrap();
    assert!(replacement.save(dir.path()).is_err());
    let manifest = manifest_path(dir.path(), "first").unwrap();
    let json = fs::read_to_string(&manifest).unwrap();
    fs::write(
        &manifest,
        json.replacen("\"id\":", "\"id\":\"first\",\"id\":", 1),
    )
    .unwrap();
    assert!(DiagnosisSession::load(dir.path(), "first").is_err());
    let mut weak = process(42, 1);
    weak.start_ticks = 0;
    assert!(DiagnosisSession::new("weak".into(), "scene".into(), weak, 2_000, 1).is_err());
}

#[test]
fn verifies_heap_on_durable_reopen_and_never_replaces_tampered_archive() {
    let dir = temp();
    let src = dir.path().join("incoming.hprof");
    let bytes = b"JAVA PROFILE 1.0.3\0example";
    fs::write(&src, bytes).unwrap();
    let digest = SourceDigest::hash_reader(bytes.as_slice(), 100)
        .unwrap()
        .to_hex();
    let mut first = draft("first", 42, 1);
    first.mark_stage(DiagnosisStage::Reproduce, 1_000).unwrap();
    assert!(
        first
            .retain_heap(dir.path(), &src, &digest, 999, 1_050, None, false)
            .is_err()
    );
    assert!(
        first
            .retain_heap(dir.path(), &src, &"f".repeat(64), 100, 200, None, false)
            .is_err()
    );
    assert!(first.heaps.is_empty());
    let archive = first
        .retain_heap(
            dir.path(),
            &src,
            &digest,
            100,
            200,
            Some(HeapObservation::default()),
            false,
        )
        .unwrap();
    let loaded = DiagnosisSession::load(dir.path(), "first").unwrap();
    assert_eq!(loaded.heaps[0].stage, DiagnosisStage::Baseline);
    assert_eq!(
        loaded.open_heap(dir.path(), &loaded.heaps[0]).unwrap(),
        archive
    );
    assert_eq!(fs::read(&src).unwrap(), bytes);
    fs::write(&archive, b"mutated archive").unwrap();
    assert!(loaded.open_heap(dir.path(), &loaded.heaps[0]).is_err());
    let mut second = draft("second", 42, 2);
    assert!(
        second
            .retain_heap(dir.path(), &src, &digest, 100, 200, None, false)
            .is_err()
    );
    assert_eq!(fs::read(&archive).unwrap(), b"mutated archive");
}

#[test]
fn observes_build_without_treating_metadata_as_source_proof() {
    let mut run = draft("provenance", 42, 2);
    let mut build = DiagnosisBuild {
        apk_sha256: vec!["a".repeat(64), "b".repeat(64)],
        version_code: None,
        source_snapshot_sha256: None,
        mapping_sha256: None,
    };
    run.set_build(build.clone()).unwrap();
    build.source_snapshot_sha256 = Some("c".repeat(64));
    run.set_build(build.clone()).unwrap();
    build.apk_sha256 = vec!["f".repeat(64)];
    assert!(run.set_build(build).is_err());
    assert_eq!(run.build.unwrap().apk_sha256.len(), 2);
}

#[test]
fn comparison_uses_independent_rounds_preserves_zero_and_compares_heap_separately() {
    let dir = temp();
    let run = |id, start_ticks, baseline_pss, cooldown_pss, leak_delta, byte| {
        let mut run = draft(id, 42, start_ticks);
        run.record_sample(sample(700, baseline_pss)).unwrap();
        let src = dir.path().join("incoming.hprof");
        fs::write(&src, format!("baseline {byte}")).unwrap();
        let digest = SourceDigest::hash_file(&src, 100).unwrap().to_hex();
        run.retain_heap(
            dir.path(),
            &src,
            &digest,
            100,
            200,
            Some(HeapObservation {
                destroyed_activity_count: Some(0),
                ..Default::default()
            }),
            false,
        )
        .unwrap();
        run.mark_stage(DiagnosisStage::Reproduce, 1_000).unwrap();
        run.mark_stage(DiagnosisStage::Cooldown, 3_000).unwrap();
        fs::write(&src, format!("cooldown {byte}")).unwrap();
        let digest = SourceDigest::hash_file(&src, 100).unwrap().to_hex();
        run.retain_heap(
            dir.path(),
            &src,
            &digest,
            4_300,
            4_350,
            Some(HeapObservation {
                destroyed_activity_count: Some(leak_delta),
                ..Default::default()
            }),
            false,
        )
        .unwrap();
        run.record_sample(sample(4_900, cooldown_pss)).unwrap();
        run.finish(DiagnosisState::Completed, 5_300).unwrap();
        run
    };
    let before = vec![
        run("before1", 1, Some(100), Some(120), 5, 1),
        run("before2", 2, None, Some(140), 7, 2),
    ];
    let after = vec![run("after1", 3, Some(110), Some(180), 0, 3)];
    let comparison = compare_runs(&before, &after).unwrap();
    assert_eq!(comparison.before_rounds, 2);
    assert!(!comparison.builds_observed);
    let pss = comparison.pss_kib.unwrap();
    assert_eq!((pss.before_median, pss.after_median), (20, 70));
    assert_eq!(pss.before_samples, 1);
    let activity = comparison.destroyed_activity_count.unwrap();
    assert_eq!((activity.before_median, activity.after_median), (6, 0));
    assert_eq!(activity.before_samples, 2);
    assert_eq!(comparison.retained_bytes, None);
    assert!(compare_runs(&before, &before).is_err());
}

#[test]
fn rejects_pid_reuse_receipts_and_does_not_backfill_gaps() {
    let first = complete("first", 42, 1, Some(50), Some(80));
    let wrong_instance = complete("second", 42, 1, Some(60), Some(55));
    assert!(compare_runs(std::slice::from_ref(&first), &[wrong_instance]).is_err());
    let mut second = draft("second", 42, 2);
    second.record_sample(sample(600, Some(50))).unwrap();
    second.mark_stage(DiagnosisStage::Reproduce, 1_000).unwrap();
    second.mark_stage(DiagnosisStage::Cooldown, 3_000).unwrap();
    second.record_sample(sample(4_000, Some(80))).unwrap();
    second
        .record_sample(DiagnosisSample {
            start_ms: 4_900,
            end_ms: 5_000,
            raw: None,
            pss_kib: None,
            rss_kib: None,
            swap_pss_kib: None,
            breakdown: Default::default(),
            error: Some("timeout".into()),
        })
        .unwrap();
    second.finish(DiagnosisState::Completed, 5_300).unwrap();
    assert_eq!(compare_runs(&[first], &[second]).unwrap().pss_kib, None);
}

#[test]
fn formal_retest_rejects_cross_device_scene_sampling_and_nonindependent_runs() {
    let before = complete("before", 42, 1, Some(100), Some(120));
    let after = complete("after", 42, 2, Some(100), Some(100));
    assert!(compare_runs(std::slice::from_ref(&before), std::slice::from_ref(&after)).is_ok());
    for mismatch in ["device", "scene", "sampling", "instance", "incomplete"] {
        let mut changed = after.clone();
        match mismatch {
            "device" => changed.process.serial = "other-device".into(),
            "scene" => changed.scenario = "different scene".into(),
            "sampling" => changed.sample_interval_ms = 1_000,
            "instance" => changed.process.start_ticks = before.process.start_ticks,
            "incomplete" => changed.state = DiagnosisState::Interrupted,
            _ => unreachable!(),
        }
        assert!(
            compare_runs(std::slice::from_ref(&before), &[changed]).is_err(),
            "{mismatch}"
        );
    }
    let missing = complete("missing", 42, 3, Some(100), None);
    assert_eq!(compare_runs(&[before], &[missing]).unwrap().pss_kib, None);
}

#[cfg(unix)]
#[test]
fn rejects_world_readable_store_and_manifest() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp();
    let public = dir.path().join("public");
    fs::create_dir(&public).unwrap();
    fs::set_permissions(&public, fs::Permissions::from_mode(0o755)).unwrap();
    let run = draft("private", 42, 1);
    assert!(run.save(&public).is_err());

    run.save(dir.path()).unwrap();
    let path = manifest_path(dir.path(), "private").unwrap();
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(DiagnosisSession::load(dir.path(), "private").is_err());
}

#[test]
fn holding_field_non_observation_counts_only_complete_cooldown_coverage() {
    let cooldown_run = |id, n, observed, complete, stage| {
        let mut run = complete_run_for_field_test(id, n);
        let sha256 = format!("{n:064x}");
        let (start_ms, end_ms) = if stage == DiagnosisStage::Cooldown {
            (3_400, 3_500)
        } else {
            (300, 400)
        };
        run.heaps.push(DiagnosisHeap {
            sha256,
            size_bytes: 16,
            start_ms,
            end_ms,
            stage,
            observation: Some(HeapObservation {
                holding_fields: if observed {
                    vec![HoldingFieldObservation {
                        declaring_class: "app.Registry".into(),
                        field_name: "listener".into(),
                        candidate_count: 2,
                    }]
                } else {
                    vec![]
                },
                holding_fields_complete: complete,
                ..Default::default()
            }),
            build_verified: false,
        });
        run
    };
    let before = [
        cooldown_run("a1", 1, true, false, DiagnosisStage::Cooldown),
        cooldown_run("a2", 2, true, true, DiagnosisStage::Cooldown),
        cooldown_run("a3", 3, true, true, DiagnosisStage::Baseline),
    ];
    let after = [
        cooldown_run("b1", 4, false, true, DiagnosisStage::Cooldown),
        cooldown_run("b2", 5, false, false, DiagnosisStage::Cooldown),
    ];
    let report = compare_runs(&before, &after).unwrap();
    assert_eq!(report.holding_fields.len(), 1);
    let row = &report.holding_fields[0];
    assert_eq!(row.declaring_class, "app.Registry");
    assert_eq!(row.field_name, "listener");
    assert_eq!((row.before_observed_runs, row.before_eligible_runs), (2, 2));
    assert_eq!((row.after_observed_runs, row.after_eligible_runs), (0, 1));
    assert!(!report.holding_fields_truncated);
}

fn complete_run_for_field_test(id: &str, n: u64) -> DiagnosisSession {
    complete(id, 42, n, None, None)
}

#[test]
fn holding_field_coverage_defaults_to_unknown_on_old_receipts() {
    let old = serde_json::json!({
        "object_count": 4,
        "shallow_bytes": 12,
        "retained_bytes": null,
        "leak_suspects": 0,
        "destroyed_activity_count": 0
    });
    let observed: HeapObservation = serde_json::from_value(old).unwrap();
    assert!(observed.holding_fields.is_empty());
    assert!(!observed.holding_fields_complete);
}

fn classified(at: u64, java: Option<u64>, graphics: Option<u64>) -> DiagnosisSample {
    let mut row = sample(at, Some(100_000));
    row.breakdown.java_heap_kib = java;
    row.breakdown.graphics_kib = graphics;
    row
}

fn usage_run(id: &str, start_ticks: u64, peak: u64, tail: [Option<u64>; 3]) -> DiagnosisSession {
    let mut run = draft(id, 42, start_ticks);
    run.record_sample(classified(700, Some(0), Some(10_000)))
        .unwrap();
    run.mark_stage(DiagnosisStage::Reproduce, 1_000).unwrap();
    run.record_sample(classified(2_000, Some(peak), Some(20_000)))
        .unwrap();
    for (at, java) in [4_000, 6_000, 8_000].into_iter().zip(tail) {
        run.record_sample(classified(at, java, Some(12_000)))
            .unwrap();
    }
    run.mark_stage(DiagnosisStage::Cooldown, 9_000).unwrap();
    run.record_sample(classified(10_000, Some(500), Some(9_000)))
        .unwrap();
    run.finish(DiagnosisState::Completed, 11_000).unwrap();
    run
}

#[test]
fn classification_round_trips_old_receipts_and_does_not_fill_missing_values() {
    let dir = temp();
    let old = complete("old", 42, 1, Some(9), Some(0));
    let manifest = serde_json::to_value(&old).unwrap();
    assert!(manifest["samples"][0].get("breakdown").is_none());
    old.save(dir.path()).unwrap();
    let restored = DiagnosisSession::load(dir.path(), "old").unwrap();
    assert!(
        restored
            .samples
            .iter()
            .all(|sample| sample.breakdown.is_empty())
    );
    let new = usage_run("new", 2, 4096, [Some(980), Some(1_000), Some(1_010)]);
    new.save(dir.path()).unwrap();
    assert_eq!(DiagnosisSession::load(dir.path(), "new").unwrap(), new);
    let usage = usage::summarize(&new);
    let java = &usage[0];
    assert_eq!(java.baseline_endpoint.unwrap().kib, 0);
    assert_eq!(
        java.reproduction_peak,
        Some(usage::UsagePoint {
            at_ms: 2_100,
            kib: 4096
        })
    );
    assert_eq!(java.reproduction_platform.unwrap().kib, 1_000);
    assert_eq!(java.cooldown_endpoint.unwrap().kib, 500);
    assert!(java.reproduce.continuous);
    let native = &usage[1];
    assert_eq!(native.category, usage::MemoryCategory::NativeHeap);
    assert!(native.reproduction_peak.is_none());
    assert_eq!(native.reproduce.observed, 0);
    assert_eq!(native.reproduce.attempted, 4);
    assert_eq!(usage[2].reproduction_peak.unwrap().kib, 20_000);
    assert_eq!(usage[2].reproduction_platform.unwrap().kib, 12_000);
    assert_eq!(usage[2].cooldown_endpoint.unwrap().kib, 9_000);
    assert_eq!(usage[2].finding(), Some(usage::UsageFinding::PeakResources));
    assert_eq!(
        java.finding(),
        Some(usage::UsageFinding::CooldownAboveBaseline)
    );
    assert_eq!(native.finding(), None);
    let summary = automation::usage_summary(&new).unwrap();
    assert_eq!(
        summary["observed"]["categories"][2]["finding"],
        "peakResources"
    );
}

#[test]
fn peak_priority_needs_cooldown_and_does_not_treat_baseline_noise_as_growth() {
    use usage::{MemoryCategory, UsageFinding};
    let mut run = usage_run("triage", 1, 4_096, [Some(1_000); 3]);
    let graphics = |run: &DiagnosisSession| {
        usage::summarize(run)
            .into_iter()
            .find(|row| row.category == MemoryCategory::Graphics)
            .unwrap()
    };
    run.samples.last_mut().unwrap().breakdown.graphics_kib = None;
    assert_eq!(
        graphics(&run).finding(),
        Some(UsageFinding::PeakCooldownUnverified)
    );
    run.samples.last_mut().unwrap().breakdown.graphics_kib = Some(10_600);
    assert_eq!(
        graphics(&run).finding(),
        Some(UsageFinding::CooldownAboveBaseline)
    );
    for sample in &mut run.samples[1..] {
        sample.breakdown.graphics_kib = Some(10_500);
    }
    assert_eq!(graphics(&run).finding(), None);
    run.samples[0].breakdown.graphics_kib = None;
    run.samples.last_mut().unwrap().breakdown.graphics_kib = Some(20_000);
    assert_eq!(graphics(&run).finding(), None);
}

#[test]
fn heap_pause_cannot_bridge_platform_or_substitute_pre_dump_cooldown() {
    let mut run = usage_run("heap-gap", 1, 4_096, [Some(1_000); 3]);
    run.heaps = [
        (4_500, 5_000, DiagnosisStage::Reproduce),
        (10_200, 10_500, DiagnosisStage::Cooldown),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (start_ms, end_ms, stage))| DiagnosisHeap {
        sha256: format!("{index:064x}"),
        size_bytes: 32,
        start_ms,
        end_ms,
        stage,
        observation: None,
        build_verified: false,
    })
    .collect();
    run.validate().unwrap();
    let row = &usage::summarize(&run)[2];
    assert_eq!(row.reproduction_peak.unwrap().kib, 20_000);
    assert!(!row.reproduce.continuous);
    assert!(row.reproduction_platform.is_none());
    assert!(row.cooldown_endpoint.is_none());
    assert_eq!(
        row.finding(),
        Some(usage::UsageFinding::PeakCooldownUnverified)
    );
}

#[test]
fn gaps_and_unstable_tail_are_not_used_as_platform_or_comparable_peak() {
    let a = usage_run("before", 1, 8_192, [Some(2_001), Some(2_000), Some(2_030)]);
    let b = usage_run("after", 2, 4_096, [Some(1_000), None, Some(1_020)]);
    let row = &usage::summarize(&b)[0];
    assert_eq!(row.reproduce.attempted, 4);
    assert_eq!(row.reproduce.observed, 3);
    assert!(!row.reproduce.continuous);
    assert_eq!(row.reproduction_peak.unwrap().kib, 4096);
    assert!(row.reproduction_platform.is_none());
    let comparison = compare_runs(&[a], &[b]).unwrap();
    assert!(comparison.usage[0].peak_minus_baseline.is_none());
    assert!(comparison.usage[0].platform_minus_baseline.is_none());
    assert_eq!(
        comparison.usage[0]
            .cooldown_minus_baseline
            .as_ref()
            .unwrap()
            .after_median,
        500
    );
    // A complete graphics row still qualifies independently of missing Java data.
    assert_eq!(
        comparison.usage[2]
            .peak_minus_baseline
            .as_ref()
            .unwrap()
            .after_median,
        10_000
    );
    assert_eq!(
        comparison.usage[2]
            .cooldown_minus_baseline
            .as_ref()
            .unwrap()
            .after_median,
        -1_000
    );

    let c = usage_run(
        "variable",
        3,
        8_192,
        [Some(1_000), Some(2_000), Some(1_020)],
    );
    let row = &usage::summarize(&c)[0];
    assert!(row.reproduce.continuous);
    assert!(row.reproduction_platform.is_none());
}

#[test]
fn elapsed_gap_unclosed_stage_and_failed_checkpoint_do_not_imply_stability() {
    let mut run = draft("gap", 42, 1);
    run.record_sample(classified(700, Some(100), None)).unwrap();
    run.record_sample(classified(900, None, None)).unwrap();
    run.mark_stage(DiagnosisStage::Reproduce, 1_500).unwrap();
    run.record_sample(classified(2_000, Some(100), None))
        .unwrap();
    run.record_sample(classified(6_500, Some(100), None))
        .unwrap();
    run.record_sample(classified(8_500, Some(100), None))
        .unwrap();
    let live = &usage::summarize(&run)[0];
    assert!(live.baseline_endpoint.is_none());
    assert!(!live.reproduce.continuous);
    assert!(live.reproduction_platform.is_none());
    run.mark_stage(DiagnosisStage::Cooldown, 9_000).unwrap();
    run.record_sample(classified(10_000, Some(100), None))
        .unwrap();
    run.finish(DiagnosisState::Partial, 11_000).unwrap();
    let stopped = &usage::summarize(&run)[0];
    assert!(!stopped.reproduce.continuous);
    assert!(stopped.reproduction_platform.is_none());
    assert!(stopped.cooldown_endpoint.is_none());
}

#[test]
fn classified_observation_cannot_be_attached_to_failed_sample() {
    let mut row = classified(1000, Some(0), None);
    row.raw = None;
    row.pss_kib = None;
    row.error = Some("failed".into());
    assert!(draft("invalid", 42, 1).record_sample(row).is_err());
}

#[test]
fn classified_ab_compares_signed_peak_platform_and_cooldown_deltas() {
    let a = usage_run("before", 1, 8_192, [Some(2_000), Some(2_000), Some(2_000)]);
    let b = usage_run("after", 2, 4_096, [Some(1_000), Some(1_000), Some(1_000)]);
    let report = compare_runs(&[a], &[b]).unwrap();
    let java = &report.usage[0];
    let peak = java.peak_minus_baseline.as_ref().unwrap();
    assert_eq!((peak.before_median, peak.after_median), (8192, 4096));
    let platform = java.platform_minus_baseline.as_ref().unwrap();
    assert_eq!(
        (platform.before_median, platform.after_median),
        (2000, 1000)
    );
    assert_eq!(platform.after_samples, 1);
}

#[test]
fn peak_is_first_on_ties_but_bunched_probes_do_not_qualify_comparison() {
    let mut run = draft("bunched", 42, 1);
    run.record_sample(classified(700, Some(0), None)).unwrap();
    run.mark_stage(DiagnosisStage::Reproduce, 1_000).unwrap();
    for at in [1_100, 1_200, 1_300] {
        run.record_sample(classified(at, Some(100), None)).unwrap();
    }
    run.mark_stage(DiagnosisStage::Cooldown, 1_600).unwrap();
    run.finish(DiagnosisState::Completed, 1_800).unwrap();
    let row = &usage::summarize(&run)[0];
    assert_eq!(row.reproduction_peak.unwrap().at_ms, 1_200);
    assert!(!row.reproduce.continuous);
    assert!(row.reproduction_platform.is_none());
}
