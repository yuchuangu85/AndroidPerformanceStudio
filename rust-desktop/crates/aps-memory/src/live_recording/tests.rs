use super::*;

fn root() -> aps_platform::TempWorkspace {
    aps_platform::TempWorkspace::create(&std::fs::canonicalize(std::env::temp_dir()).unwrap())
        .unwrap()
}
fn metadata(id: &str) -> RecordingMetadata {
    RecordingMetadata {
        id: id.into(),
        scenario: "Private scenario / steps".into(),
        created_unix_ms: 1,
        sample_interval_ms: 1_000,
        targets: vec![RecordingTarget {
            serial: "private-device".into(),
            device_name: "private model".into(),
            pid: 42,
            process_name: "com.private".into(),
            package_name: "com.private".into(),
            app_info: None,
        }],
    }
}
fn process() -> DiagnosisProcess {
    DiagnosisProcess {
        serial: "private-device".into(),
        pid: 42,
        process_name: "com.private".into(),
        package_name: "com.private".into(),
        boot_id: "01234567-89ab-cdef-0123-456789abcdef".into(),
        start_ticks: 456,
    }
}
fn key(category: &str, measure: &str) -> MetricKey {
    MetricKey {
        section: MetricSection::Summary,
        category: category.into(),
        measure: measure.into(),
        unit: MetricUnit::Kib,
    }
}
fn sample(at: u64, value: u64) -> RecordedSample {
    RecordedSample {
        target_index: 0,
        process: Some(process()),
        start_ms: at,
        end_ms: at + 100,
        metrics: vec![MetricValue {
            key: key("Total", "PSS"),
            value,
        }],
        accounting: BTreeSet::new(),
        raw: Some(format!("Private raw meminfo at {at}")),
        error: None,
        segment_ended: false,
    }
}
fn rewrite_manifest(dir: &Path, edit: impl FnOnce(&mut Value)) {
    let path = dir.join("manifest.json");
    let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    edit(&mut value);
    fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
}

fn application_info() -> ApplicationInfo {
    ApplicationInfo {
        observed_unix_ms: 1_700_000_000_000,
        version_name: Some("private-version-1.2.3".into()),
        version_code: Some(123),
        min_sdk: Some("26".into()),
        target_sdk: Some("VanillaIceCream".into()),
        debuggable: Some(false),
        first_install_time: Some("2024-01-02 03:04:05".into()),
        last_update_time: Some("2024-02-03 04:05:06".into()),
        error: None,
    }
}

#[test]
fn application_info_persists_on_reopen_and_catalog_with_error_only_supported() {
    let temp = root();
    let root = temp.path().join("recordings");
    for (id, info) in [
        ("app-info", application_info()),
        (
            "app-error",
            ApplicationInfo {
                observed_unix_ms: 1,
                error: Some("Package query unavailable".into()),
                ..Default::default()
            },
        ),
    ] {
        let mut expected = metadata(id);
        expected.targets[0].app_info = Some(info);
        let mut writer = RecordingWriter::create(&root, expected.clone()).unwrap();
        writer.append(sample(0, 1)).unwrap();
        writer.finish(RecordingState::Completed, 100).unwrap();
        assert_eq!(load(&root, id).unwrap().metadata, expected);
        assert!(list(&root).unwrap().contains(&expected));
    }
}

#[test]
fn old_v1_missing_application_info_keeps_none_and_exact_target_bytes() {
    let bytes = br#"{"serial":"private-device","device_name":"private model","pid":42,"process_name":"com.private","package_name":"com.private"}"#;
    let target: RecordingTarget = serde_json::from_slice(bytes).unwrap();
    assert_eq!(target.app_info, None);
    assert_eq!(serde_json::to_vec(&target).unwrap(), bytes);
    let temp = root();
    let root = temp.path().join("recordings");
    let mut writer = RecordingWriter::create(&root, metadata("old")).unwrap();
    writer.finish(RecordingState::Completed, 0).unwrap();
    let before = fs::read(root.join("old/manifest.json")).unwrap();
    let manifest: Manifest = serde_json::from_slice(&before).unwrap();
    assert_eq!(manifest.schema_version, 1);
    assert!(!String::from_utf8_lossy(&before).contains("app_info"));
    assert_eq!(
        load(&root, "old").unwrap().metadata.targets[0].app_info,
        None
    );
    assert_eq!(serde_json::to_vec(&manifest).unwrap(), before);
}

#[test]
fn application_info_validation_rejects_text_time_and_error_conflicts() {
    let temp = root();
    let root = temp.path().join("recordings");
    let mut invalid = Vec::new();
    for field in [
        "version_name",
        "min_sdk",
        "target_sdk",
        "first_install_time",
        "last_update_time",
        "error",
    ] {
        for value in [
            "x".repeat(if field == "error" {
                MAX_APP_INFO_ERROR + 1
            } else {
                MAX_APP_INFO_TEXT + 1
            }),
            "bad\u{0000}".into(),
            "bad\ntext".into(),
            String::new(),
        ] {
            let mut info = serde_json::to_value(ApplicationInfo {
                observed_unix_ms: 1,
                ..Default::default()
            })
            .unwrap();
            info[field] = json!(value);
            invalid.push(serde_json::from_value::<ApplicationInfo>(info).unwrap());
        }
    }
    for observed_unix_ms in [0, MAX_UNIX_MS + 1, u64::MAX] {
        invalid.push(ApplicationInfo {
            observed_unix_ms,
            ..Default::default()
        });
    }
    for field in [
        "version_name",
        "version_code",
        "min_sdk",
        "target_sdk",
        "debuggable",
        "first_install_time",
        "last_update_time",
    ] {
        let mut info = serde_json::to_value(ApplicationInfo {
            observed_unix_ms: 1,
            error: Some("failed".into()),
            ..Default::default()
        })
        .unwrap();
        info[field] = serde_json::to_value(application_info()).unwrap()[field].clone();
        invalid.push(serde_json::from_value::<ApplicationInfo>(info).unwrap());
    }
    for info in invalid {
        let mut metadata = metadata("invalid");
        metadata.targets[0].app_info = Some(info.clone());
        assert!(
            RecordingWriter::create(&root, metadata).is_err(),
            "{info:?}"
        );
    }
    let mut unknown = serde_json::to_value(application_info()).unwrap();
    unknown["unknown"] = json!(true);
    assert!(serde_json::from_value::<ApplicationInfo>(unknown).is_err());

    let mut writer = RecordingWriter::create(&root, metadata("tampered")).unwrap();
    writer.finish(RecordingState::Completed, 0).unwrap();
    rewrite_manifest(&root.join("tampered"), |manifest| {
        manifest["metadata"]["targets"][0]["app_info"] = json!({"observed_unix_ms": 0});
    });
    assert!(load(&root, "tampered").is_err());
    assert!(list(&root).is_err());
}

#[test]
fn application_info_binds_content_digest_without_entering_minimized_evidence() {
    let temp = root();
    let root = temp.path().join("recordings");
    let mut metadata = metadata("digest");
    metadata.targets[0].app_info = Some(application_info());
    let mut writer = RecordingWriter::create(&root, metadata).unwrap();
    writer.append(sample(0, 1)).unwrap();
    writer.finish(RecordingState::Completed, 100).unwrap();
    let first = load(&root, "digest").unwrap();
    let mut first_evidence = evidence(&first).unwrap();
    rewrite_manifest(&root.join("digest"), |manifest| {
        manifest["metadata"]["targets"][0]["app_info"]["version_code"] = json!(124);
    });
    let second = load(&root, "digest").unwrap();
    let mut second_evidence = evidence(&second).unwrap();
    assert_ne!(first.source_digest, second.source_digest);
    assert_ne!(first_evidence["evidenceId"], second_evidence["evidenceId"]);
    for secret in [
        "private-version-1.2.3",
        "VanillaIceCream",
        "2024-01-02",
        "private-device",
        "com.private",
        "app_info",
        "version_code",
    ] {
        assert!(!first_evidence.to_string().contains(secret), "{secret}");
    }
    for value in [&mut first_evidence, &mut second_evidence] {
        value.as_object_mut().unwrap().remove("sourceDigest");
        value.as_object_mut().unwrap().remove("evidenceId");
    }
    assert_eq!(first_evidence, second_evidence);
}

#[test]
fn long_recording_reopens_bounded_tail_and_full_observed_summary() {
    let temp = root();
    let root = temp.path().join("recordings");
    let mut writer = RecordingWriter::create(&root, metadata("long")).unwrap();
    for n in 0..400 {
        writer.append(sample(n * 1_000, n)).unwrap();
    }
    writer.finish(RecordingState::Completed, 400_000).unwrap();
    writer.finish(RecordingState::Completed, 400_000).unwrap();
    assert!(writer.append(sample(400_000, 1)).is_err());
    let loaded = load(&root, "long").unwrap();
    assert!(!loaded.interrupted);
    assert_eq!(loaded.state, RecordingState::Completed);
    assert!(loaded.targets[0].samples.len() <= 121);
    assert!(
        loaded.targets[0]
            .samples
            .iter()
            .all(|s| s.end_ms >= 280_000)
    );
    assert_eq!(
        loaded.targets[0]
            .samples
            .iter()
            .filter(|s| s.raw.is_some())
            .count(),
        1
    );
    let total = &loaded.summary.targets[0];
    assert_eq!((total.attempts, total.errors), (400, 0));
    assert_eq!(
        (
            total.metrics[0].observed,
            total.metrics[0].minimum,
            total.metrics[0].maximum
        ),
        (400, 0, 399)
    );
    assert!((total.metrics[0].mean - 199.5).abs() < 1e-10);
    assert_eq!(list(&root).unwrap(), vec![metadata("long")]);
    let value = evidence(&loaded).unwrap();
    let text = serde_json::to_string(&value).unwrap();
    for secret in [
        "Private raw",
        "Private scenario",
        "private-device",
        "com.private",
        "private model",
    ] {
        assert!(!text.contains(secret), "{secret}");
    }
    assert!(text.contains("memory-live:"));
}

#[test]
fn interrupted_committed_prefix_is_read_only_and_never_claims_unflushed_rows() {
    let temp = root();
    let root = temp.path().join("recordings");
    let mut writer = RecordingWriter::create(&root, metadata("interrupted")).unwrap();
    for n in 0..20 {
        writer.append(sample(n * 1_000, n)).unwrap();
    }
    drop(writer);
    let loaded = load(&root, "interrupted").unwrap();
    assert!(loaded.interrupted);
    assert_eq!(loaded.state, RecordingState::Recording);
    assert_eq!(loaded.summary.targets[0].attempts, 16);
    assert_eq!(loaded.ended_ms, 15_100);
    assert!(RecordingWriter::create(&root, metadata("interrupted")).is_err());
}

#[test]
fn gaps_preserve_zero_and_do_not_backfill_current_measurements() {
    let temp = root();
    let root = temp.path().join("recordings");
    let mut writer = RecordingWriter::create(&root, metadata("gaps")).unwrap();
    writer.append(sample(0, 0)).unwrap();
    let mut failure = sample(1_000, 10);
    failure.metrics.clear();
    failure.raw = None;
    failure.error = Some("Timeout with private path /home/user".into());
    writer.append(failure).unwrap();
    writer.finish(RecordingState::Completed, 1_200).unwrap();
    let loaded = load(&root, "gaps").unwrap();
    assert_eq!(loaded.summary.targets[0].errors, 1);
    assert_eq!(loaded.summary.targets[0].metrics[0].observed, 1);
    assert_eq!(loaded.summary.targets[0].metrics[0].minimum, 0);
    assert!(loaded.targets[0].samples.last().unwrap().metrics.is_empty());
    assert!(loaded.targets[0].samples.iter().all(|s| s.raw.is_none()));
    assert!(
        !evidence(&loaded)
            .unwrap()
            .to_string()
            .contains("private path")
    );
}

#[test]
fn identity_change_and_terminal_segment_never_resume() {
    let temp = root();
    let root = temp.path().join("recordings");
    let mut writer = RecordingWriter::create(&root, metadata("identity")).unwrap();
    writer.append(sample(0, 1)).unwrap();
    for changed in ["boot", "ticks", "serial", "pid"] {
        let mut row = sample(1_000, 2);
        let p = row.process.as_mut().unwrap();
        match changed {
            "boot" => p.boot_id = "01234567-89ab-cdef-0123-456789abcdee".into(),
            "ticks" => p.start_ticks += 1,
            "serial" => p.serial = "other".into(),
            "pid" => p.pid += 1,
            _ => unreachable!(),
        }
        assert!(writer.append(row).is_err(), "{changed}");
    }
    let mut end = sample(1_000, 2);
    end.metrics.clear();
    end.raw = None;
    end.error = Some("Identity unavailable".into());
    end.segment_ended = true;
    writer.append(end).unwrap();
    assert!(writer.append(sample(2_000, 2)).is_err());
    writer.finish(RecordingState::Completed, 1_200).unwrap();
    assert!(load(&root, "identity").unwrap().targets[0].ended);
}

#[test]
fn budget_stops_commit_prior_rows_without_claiming_the_rejected_observation() {
    let temp = root();
    let root = temp.path().join("recordings");
    let mut writer = RecordingWriter::create(&root, metadata("budget")).unwrap();
    writer.append(sample(0, 7)).unwrap();
    let error = writer.append(sample(MAX_RECORDING_MS, 9)).unwrap_err();
    assert!(error.starts_with("Recording budget"));
    assert_eq!(writer.state(), RecordingState::BudgetReached);
    // Ordinary Stop following the automatic budget end must not erase its state.
    writer.finish(RecordingState::Completed, 1_000).unwrap();
    let loaded = load(&root, "budget").unwrap();
    assert_eq!(loaded.state, RecordingState::BudgetReached);
    assert_eq!(loaded.summary.targets[0].attempts, 1);
}

#[test]
fn strict_schema_chunk_digests_sequence_and_time_order_are_verified() {
    let temp = root();
    let root = temp.path().join("recordings");
    let mut writer = RecordingWriter::create(&root, metadata("tamper")).unwrap();
    writer.append(sample(0, 1)).unwrap();
    writer.finish(RecordingState::Completed, 200).unwrap();
    let directory = root.join("tamper");
    let chunk = directory.join("chunk-000000.json");
    let original = fs::read(&chunk).unwrap();
    fs::write(&chunk, b"[]").unwrap();
    assert!(
        load(&root, "tamper")
            .unwrap_err()
            .contains("digest or size")
    );
    fs::write(&chunk, &original).unwrap();
    let manifest = fs::read(directory.join("manifest.json")).unwrap();
    rewrite_manifest(&directory, |v| v["extra"] = json!(true));
    assert!(load(&root, "tamper").is_err());
    fs::write(directory.join("manifest.json"), &manifest).unwrap();
    rewrite_manifest(&directory, |v| {
        v["chunks"][0]["name"] = json!("../outside.json")
    });
    assert!(load(&root, "tamper").is_err());
    fs::write(directory.join("manifest.json"), &manifest).unwrap();
    rewrite_manifest(&directory, |v| v["ended_ms"] = json!(1));
    assert!(load(&root, "tamper").is_err());
}

#[test]
fn malformed_targets_duplicates_and_unsafe_paths_are_rejected() {
    let temp = root();
    let root = temp.path().join("recordings");
    for id in ["../escape", "bad/path", ".", ""] {
        assert!(RecordingWriter::create(&root, metadata(id)).is_err());
    }
    let mut duplicated = metadata("duplicate");
    duplicated.targets.push(duplicated.targets[0].clone());
    assert!(RecordingWriter::create(&root, duplicated).is_err());
    let mut writer = RecordingWriter::create(&root, metadata("validation")).unwrap();
    let mut duplicate = sample(0, 1);
    duplicate.metrics.push(duplicate.metrics[0].clone());
    assert!(writer.append(duplicate).is_err());
    let mut invalid = sample(0, 1);
    invalid.accounting.insert(key("Absent", "PSS"));
    assert!(writer.append(invalid).is_err());
    writer.append(sample(1_000, 1)).unwrap();
    assert!(writer.append(sample(500, 1)).is_err());
    assert!(load(&root, "../escape").is_err());
    assert!(RecordingWriter::create(Path::new("relative"), metadata("relative")).is_err());
}

#[cfg(unix)]
#[test]
fn symlinked_roots_chunks_and_manifests_are_not_followed() {
    use std::os::unix::fs::symlink;
    let temp = root();
    let root = temp.path().join("recordings");
    let mut writer = RecordingWriter::create(&root, metadata("links")).unwrap();
    writer.append(sample(0, 1)).unwrap();
    writer.finish(RecordingState::Completed, 200).unwrap();
    let directory = root.join("links");
    let chunk = directory.join("chunk-000000.json");
    let backup = temp.path().join("safe-chunk");
    fs::rename(&chunk, &backup).unwrap();
    symlink(&backup, &chunk).unwrap();
    assert!(load(&root, "links").is_err());
    fs::remove_file(&chunk).unwrap();
    fs::rename(&backup, &chunk).unwrap();
    let manifest = directory.join("manifest.json");
    let backup = temp.path().join("safe-manifest");
    fs::rename(&manifest, &backup).unwrap();
    symlink(&backup, &manifest).unwrap();
    assert!(load(&root, "links").is_err());
    let alias = temp.path().join("alias");
    symlink(&root, &alias).unwrap();
    assert!(list(&alias).is_err());
}

#[test]
fn evidence_omits_oem_names_and_remains_stable_after_verified_reopen() {
    let temp = root();
    let root = temp.path().join("recordings");
    let mut writer = RecordingWriter::create(&root, metadata("projection")).unwrap();
    let mut row = sample(0, 3);
    row.metrics.push(MetricValue {
        key: key("Sensitive OEM user-name", "PSS"),
        value: 999,
    });
    writer.append(row).unwrap();
    writer.finish(RecordingState::Completed, 100).unwrap();
    let first = evidence(&load(&root, "projection").unwrap()).unwrap();
    let second = evidence(&load(&root, "projection").unwrap()).unwrap();
    assert_eq!(first, second);
    assert_eq!(first["omittedMetricGroups"], 1);
    assert!(!first.to_string().contains("Sensitive OEM"));
    assert!(serde_json::to_vec(&first).unwrap().len() < MAX_EVIDENCE_BYTES);
}

#[test]
fn byte_attempt_metric_and_chunk_budgets_fail_closed() {
    let temp = root();
    let root = temp.path().join("recordings");
    for budget in ["bytes", "attempts", "metrics", "chunks"] {
        let mut writer = RecordingWriter::create(&root, metadata(budget)).unwrap();
        writer.append(sample(0, 1)).unwrap();
        writer.checkpoint().unwrap();
        match budget {
            "bytes" => writer.committed_bytes = MAX_RECORDING_BYTES,
            "attempts" => writer.validation.attempts = MAX_ATTEMPTS,
            "metrics" => {
                writer.validation.keys = (0..MAX_METRICS)
                    .map(|n| key(&format!("Vendor {n}"), "PSS"))
                    .collect();
            }
            "chunks" => {
                // Exercise the boundary without writing thousands of chunks.
                let receipt = writer.manifest.chunks[0].clone();
                writer.manifest.chunks.resize(MAX_CHUNKS, receipt);
            }
            _ => unreachable!(),
        }
        assert!(writer.append(sample(1_000, 2)).is_err(), "{budget}");
        assert_eq!(writer.state(), RecordingState::BudgetReached);
        assert!(writer.append(sample(2_000, 3)).is_err());
    }
    let mut writer = RecordingWriter::create(&root, metadata("raw-limit")).unwrap();
    let mut row = sample(0, 1);
    row.raw = Some("x".repeat(MAX_RAW_BYTES + 1));
    assert!(writer.append(row).is_err());
    assert!(writer.pending.is_empty());
}

#[test]
fn storage_failure_preserves_the_last_committed_prefix() {
    let temp = root();
    let root = temp.path().join("recordings");
    let mut writer = RecordingWriter::create(&root, metadata("storage-failure")).unwrap();
    writer.append(sample(0, 1)).unwrap();
    writer.checkpoint().unwrap();
    writer.append(sample(1_000, 2)).unwrap();
    // Refuse immutable-name replacement, even if an orphan appeared first.
    fs::write(writer.directory.join("chunk-000001.json"), b"orphan").unwrap();
    assert!(writer.checkpoint().is_err());
    assert!(writer.append(sample(2_000, 3)).is_err());
    let loaded = load(&root, "storage-failure").unwrap();
    assert!(loaded.interrupted);
    assert_eq!(loaded.summary.targets[0].attempts, 1);
    assert_eq!(
        fs::read(writer.directory.join("chunk-000001.json")).unwrap(),
        b"orphan"
    );
}

#[test]
fn accounting_duplicates_are_rejected_instead_of_silently_deduplicated() {
    let mut value = serde_json::to_value(sample(0, 1)).unwrap();
    let key = serde_json::to_value(key("Java Heap", "PSS")).unwrap();
    value["accounting"] = json!([key.clone(), key]);
    let error = serde_json::from_value::<RecordedSample>(value).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Duplicate live recording accounting")
    );
}
