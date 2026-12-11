use super::*;

const CAPTURE_SOURCE: &str = concat!(
    include_str!("types.rs"),
    "
",
    include_str!("textproto.rs"),
    "
",
    include_str!("adb_runner.rs"),
    "
",
    include_str!("session.rs"),
    "
#[cfg(test)]
mod tests",
);

fn full_capabilities(categories: &[&str]) -> DeviceCapabilities {
    DeviceCapabilities {
        android_sdk: 34,
        build_type: "userdebug".to_owned(),
        data_source_names: Probe::ALL
            .into_iter()
            .filter_map(Probe::required_data_source)
            .chain(["android.packages_list", "vendor.unknown_producer"])
            .map(str::to_owned)
            .collect(),
        atrace_categories: categories
            .iter()
            .map(|name| ((*name).to_owned(), format!("Device {name}")))
            .collect(),
        ..DeviceCapabilities::default()
    }
}

fn selected_config(capture: &Capture, target: Option<&str>) -> CaptureConfig {
    let mut config = CaptureConfig::new(capture.selected_template);
    config.target_package = target.map(str::to_owned);
    capture.apply_selection(&mut config);
    config
}

#[::core::prelude::v1::test]
fn full_capture_has_localized_labels_and_warning_before_custom() {
    assert_eq!(CaptureTemplate::ALL[5], CaptureTemplate::FullCapture);
    assert_eq!(CaptureTemplate::ALL[6], CaptureTemplate::Custom);
    for language in [Language::English, Language::SimplifiedChinese] {
        assert!(
            !language
                .text(CaptureTemplate::FullCapture.label())
                .is_empty()
        );
        assert!(
            !language
                .text(CaptureTemplate::FullCapture.description())
                .is_empty()
        );
        assert!(!language.text(TextKey::TraceCaptureFullWarning).is_empty());
    }
}

#[::core::prelude::v1::test]
fn full_capture_covers_only_supported_probes_and_reported_categories() {
    let mut capture = Capture::new(None);
    capture.apply_template(CaptureTemplate::FullCapture, BTreeSet::new());
    let all = Probe::ALL.into_iter().collect::<BTreeSet<_>>();
    assert_eq!(CaptureTemplate::FullCapture.default_probes(), all);
    assert_eq!(capture.enabled_probes, all);
    assert!(capture.selected_categories.is_empty());
    assert!(
        selected_config(&capture, None)
            .enabled_probes
            .unwrap()
            .is_empty()
    );
    let categories = ["gfx", "input", "vendor_category"];
    assert!(capture.apply_capabilities(0, full_capabilities(&categories)));
    let config = selected_config(&capture, Some("com.example.app"));
    assert_eq!(config.enabled_probes.as_ref().unwrap(), &all);
    assert_eq!(
        capture.selected_categories,
        categories.into_iter().map(str::to_owned).collect()
    );
    let text = build_config_text(&config);
    for probe in Probe::ALL {
        assert!(
            text.contains(&format!(
                "name: \"{}\"",
                probe.required_data_source().unwrap()
            )),
            "{probe:?}"
        );
        for event in ftrace_events(probe) {
            assert!(
                text.contains(&format!("ftrace_events: \"{event}\"")),
                "{probe:?}: {event}"
            );
        }
    }
    for category in categories {
        assert!(text.contains(&format!("atrace_categories: \"{category}\"")));
    }
    assert!(!text.contains("vendor.unknown_producer"));
    assert!(matches!(capture.state, CaptureState::Idle));
    assert!(capture.active.is_none());
}

#[::core::prelude::v1::test]
fn full_capture_isolates_process_and_package_metadata_buffer() {
    let mut capture = Capture::new(None);
    capture.apply_template(CaptureTemplate::FullCapture, BTreeSet::new());
    assert!(capture.apply_capabilities(0, full_capabilities(&[])));
    let text = build_config_text(&selected_config(&capture, Some("com.example.app")));

    assert_eq!(text.matches("buffers: {").count(), 2);
    assert!(text.contains("size_kb: 2048\n  fill_policy: DISCARD"));
    assert!(text.contains("name: \"linux.process_stats\"\n    target_buffer: 1\n"));
    assert!(text.contains("name: \"android.packages_list\"\n    target_buffer: 1\n"));

    let system_text = build_config_text(&CaptureConfig::new(CaptureTemplate::SystemOverview));
    assert_eq!(system_text.matches("buffers: {").count(), 1);
    assert!(!system_text.contains("target_buffer: 1"));
}

#[::core::prelude::v1::test]
fn full_capture_selects_categories_on_selection_and_each_new_snapshot() {
    let mut capture = Capture::new(None);
    assert!(capture.apply_capabilities(0, full_capabilities(&["gfx", "view"])));
    let original = capture.selected_categories.clone();
    assert!(original.contains("am"));
    capture.apply_template(CaptureTemplate::FullCapture, BTreeSet::new());
    assert_eq!(capture.selected_categories.len(), 2);
    assert!(!capture.selected_categories.contains("am"));
    capture.toggle_category("view", false);
    capture.toggle_probe(Probe::AndroidLog, false);
    capture.apply_template(CaptureTemplate::FullCapture, BTreeSet::new());
    let config = selected_config(&capture, None);
    assert!(!config.atrace_category_selection.unwrap().contains("view"));
    assert!(!config.enabled_probes.unwrap().contains(&Probe::AndroidLog));
    assert!(capture.apply_capabilities(0, full_capabilities(&["view", "input"])));
    assert_eq!(
        capture.selected_categories,
        ["view".to_owned(), "input".to_owned()]
            .into_iter()
            .collect()
    );
    assert!(!capture.enabled_probes.contains(&Probe::AndroidLog));
}

#[::core::prelude::v1::test]
fn full_capture_device_switch_clears_categories_and_rejects_stale_snapshots() {
    let mut capture = Capture::new(None);
    capture.set_selected_serial(Some("first".to_owned()));
    let generation = capture.capability_generation;
    capture.apply_template(CaptureTemplate::FullCapture, BTreeSet::new());
    assert!(capture.apply_capabilities(generation, full_capabilities(&["first_only"])));
    capture.set_selected_serial(Some("second".to_owned()));
    assert!(capture.selected_categories.is_empty());
    assert!(capture.capabilities.is_none());
    let config = selected_config(&capture, None);
    assert!(config.enabled_probes.unwrap().is_empty());
    assert!(config.atrace_category_selection.unwrap().is_empty());
    assert!(!capture.apply_capabilities(generation, full_capabilities(&["stale"])));
    assert!(capture.apply_capabilities(
        capture.capability_generation,
        full_capabilities(&["second_only"])
    ));
    let text = build_config_text(&selected_config(&capture, None));
    assert!(text.contains("atrace_categories: \"second_only\""));
    assert!(!text.contains("first_only"));
    assert!(!text.contains("stale"));
}

#[::core::prelude::v1::test]
fn full_capture_filters_unsupported_and_target_dependent_probes() {
    let mut capture = Capture::new(None);
    capture.apply_template(CaptureTemplate::FullCapture, BTreeSet::new());
    let mut capabilities = full_capabilities(&["gfx"]);
    capabilities.android_sdk = 28;
    capabilities.build_type = "user".to_owned();
    capabilities.data_source_names.remove("gpu.renderstages");
    assert!(capture.apply_capabilities(0, capabilities));
    let config = selected_config(&capture, Some("com.example.app"));
    let probes = config.enabled_probes.as_ref().unwrap();
    for probe in [
        Probe::NativeHeap,
        Probe::JavaHeapDump,
        Probe::Syscalls,
        Probe::FrameTimeline,
        Probe::GpuMemory,
        Probe::GpuWorkPeriod,
        Probe::NetworkPackets,
        Probe::GameInterventions,
        Probe::GpuRenderStages,
    ] {
        assert!(!probes.contains(&probe), "{probe:?}");
    }
    assert!(probes.contains(&Probe::CpuScheduling));
    assert!(capture.apply_capabilities(0, full_capabilities(&["gfx"])));
    let config = selected_config(&capture, None);
    let probes = config.enabled_probes.as_ref().unwrap();
    assert!(!probes.contains(&Probe::NativeHeap));
    assert!(!probes.contains(&Probe::JavaHeapDump));
    let text = build_config_text(&config);
    assert!(!text.contains("heapprofd_config"));
    assert!(!text.contains("java_hprof_config"));
    for target in ["*", "com.example.*", " ", "com..example"] {
        let config = selected_config(&capture, Some(target));
        assert!(config.validate().is_err(), "{target}");
        assert!(
            !config
                .enabled_probes
                .as_ref()
                .unwrap()
                .contains(&Probe::NativeHeap)
        );
        assert!(!build_config_text(&config).contains("process_cmdline:"));
    }
}

#[::core::prelude::v1::test]
fn full_capture_query_failure_and_missing_capabilities_fail_closed() {
    let mut capture = Capture::new(None);
    capture.apply_template(CaptureTemplate::FullCapture, BTreeSet::new());
    let mut capabilities = full_capabilities(&["stale_category"]);
    capabilities.category_query_error = Some("permission denied".to_owned());
    assert!(capture.apply_capabilities(0, capabilities.clone()));
    capture.select_all_categories(true);
    capture.toggle_category("stale_category", true);
    assert!(capture.selected_categories.is_empty());
    let mut config = selected_config(&capture, None);
    config.additional_categories = vec!["stale_category".to_owned(), "unknown".to_owned()];
    capture.apply_selection(&mut config);
    assert!(!build_config_text(&config).contains("atrace_categories:"));
    capabilities.query_error = Some("query failed".to_owned());
    assert!(capture.apply_capabilities(0, capabilities));
    assert!(
        selected_config(&capture, None)
            .enabled_probes
            .unwrap()
            .is_empty()
    );
    assert!(capture.apply_capabilities(0, DeviceCapabilities::default()));
    assert!(
        selected_config(&capture, None)
            .enabled_probes
            .unwrap()
            .is_empty()
    );
    let mut config = CaptureConfig::new(CaptureTemplate::FullCapture);
    config.target_package = Some("com.example.app".to_owned());
    assert!(!build_config_text(&config).contains("atrace_apps:"));
}

#[::core::prelude::v1::test]
fn full_capture_wildcard_is_atrace_only_and_explicit_targets_stay_scoped() {
    for template in CaptureTemplate::ALL {
        if template != CaptureTemplate::FullCapture {
            assert!(
                !build_config_text(&CaptureConfig::new(template)).contains("atrace_apps: \"*\"")
            );
        }
    }
    let mut capture = Capture::new(None);
    capture.apply_template(CaptureTemplate::FullCapture, BTreeSet::new());
    assert!(capture.apply_capabilities(0, full_capabilities(&["gfx"])));
    let text = build_config_text(&selected_config(&capture, None));
    assert!(text.contains("atrace_apps: \"*\""));
    assert!(!text.contains("process_cmdline:"));
    let text = build_config_text(&selected_config(&capture, Some("com.example.app")));
    assert!(text.contains("atrace_apps: \"com.example.app\""));
    assert!(!text.contains("atrace_apps: \"*\""));
    assert!(!text.contains("atrace_apps: \"lmkd\""));
    assert_eq!(
        text.matches("process_cmdline: \"com.example.app\"").count(),
        2
    );
    capture.toggle_probe(Probe::Atrace, false);
    let text = build_config_text(&selected_config(&capture, None));
    assert!(!text.contains("atrace_apps:"));
    assert!(!text.contains("atrace_categories:"));
    assert!(text.contains("ftrace_events: \"sched/sched_switch\""));
    capture.toggle_probe(Probe::Atrace, true);
    capture.select_all_categories(false);
    let text = build_config_text(&selected_config(&capture, None));
    assert!(text.contains("atrace_apps: \"*\""));
    assert!(!text.contains("atrace_categories:"));
}

#[::core::prelude::v1::test]
fn full_capture_switching_to_and_from_custom_preserves_the_draft() {
    let mut capture = Capture::new(None);
    let draft = "buffers { size_kb: 1024 } # unsaved draft\nduration_ms: 1234";
    capture.config_draft = draft.to_owned();
    capture.pending_editor_text = Some(draft.to_owned());
    for template in [
        CaptureTemplate::FullCapture,
        CaptureTemplate::Custom,
        CaptureTemplate::AppPerformance,
        CaptureTemplate::Custom,
    ] {
        capture.apply_template(template, custom_category_selection(None, draft));
        assert_eq!(capture.config_draft, draft);
        assert_eq!(capture.pending_editor_text.as_deref(), Some(draft));
    }
    assert_eq!(build_config_text(&custom(&capture.config_draft)), draft);
}

#[::core::prelude::v1::test]
fn capability_arrival_preserves_non_full_config_generation() {
    for template in CaptureTemplate::ALL {
        if template == CaptureTemplate::FullCapture {
            continue;
        }
        let mut capture = Capture::new(None);
        capture.apply_template(template, BTreeSet::new());
        let generation = capture.config_generation;
        let categories = capture.selected_categories.clone();
        assert!(capture.apply_capabilities(0, full_capabilities(&["gfx"])));
        assert_eq!(capture.config_generation, generation, "{template:?}");
        assert_eq!(capture.selected_categories, categories, "{template:?}");
        assert!(capture.preflight_dirty);
    }
}

#[::core::prelude::v1::test]
fn full_capture_preflight_blocks_unestablished_coverage_only_in_full_mode() {
    let mut source_failure = full_capabilities(&["gfx"]);
    source_failure.query_error = Some("permission denied".to_owned());
    let mut category_failure = full_capabilities(&["gfx"]);
    category_failure.category_query_error = Some("permission denied".to_owned());
    for capabilities in [
        None,
        Some(DeviceCapabilities::default()),
        Some(source_failure),
        Some(category_failure),
    ] {
        let mut capture = Capture::new(None);
        capture.apply_template(CaptureTemplate::FullCapture, BTreeSet::new());
        if let Some(capabilities) = capabilities {
            assert!(capture.apply_capabilities(0, capabilities));
        }
        let config = selected_config(&capture, None);
        let report = capture.inspect_config(&config);
        assert!(!report.can_start());
        assert!(
            report
                .errors
                .iter()
                .any(|error| error.starts_with("Full capture"))
        );
        for template in [CaptureTemplate::AppPerformance, CaptureTemplate::Custom] {
            let config = if template == CaptureTemplate::Custom {
                custom("buffers { size_kb: 1024 } duration_ms: 1000")
            } else {
                CaptureConfig::new(template)
            };
            assert!(
                !capture
                    .inspect_config(&config)
                    .errors
                    .iter()
                    .any(|error| error.starts_with("Full capture"))
            );
        }
    }
    let mut capture = Capture::new(None);
    capture.apply_template(CaptureTemplate::FullCapture, BTreeSet::new());
    assert!(capture.apply_capabilities(0, full_capabilities(&["gfx"])));
    assert!(
        capture
            .inspect_config(&selected_config(&capture, None))
            .can_start()
    );
    let mut category_failure = full_capabilities(&["gfx"]);
    category_failure.category_query_error = Some("permission denied".to_owned());
    assert!(capture.apply_capabilities(0, category_failure));
    capture.toggle_probe(Probe::Atrace, false);
    assert!(
        capture
            .inspect_config(&selected_config(&capture, None))
            .can_start()
    );
}

#[::core::prelude::v1::test]
fn preset_defaults_and_category_configs_match_expected_probes() {
    use Probe::*;
    let cases: &[(CaptureTemplate, &[Probe], &[&str])] = &[
        (
            CaptureTemplate::SystemOverview,
            &[
                CpuUsage,
                CpuScheduling,
                CpuFrequency,
                KernelMeminfo,
                Vmstat,
                ProcessStats,
                FilesystemIo,
                PageFaults,
                ArtRuntime,
                Thermal,
                Atrace,
                FrameTimeline,
            ],
            &[
                "am",
                "binder_driver",
                "dalvik",
                "database",
                "gfx",
                "view",
                "wm",
                "power",
            ],
        ),
        (
            CaptureTemplate::AppPerformance,
            &[
                CpuUsage,
                CpuScheduling,
                ProcessStats,
                FilesystemIo,
                PageFaults,
                ArtRuntime,
                Atrace,
                FrameTimeline,
            ],
            &[
                "am",
                "binder_driver",
                "dalvik",
                "database",
                "gfx",
                "view",
                "wm",
            ],
        ),
        (
            CaptureTemplate::GfxPipeline,
            &[
                CpuScheduling,
                CpuFrequency,
                GpuFrequency,
                Atrace,
                FrameTimeline,
                ProcessThreadAssociation,
            ],
            &["gfx", "view", "wm"],
        ),
        (
            CaptureTemplate::InputLatency,
            &[CpuScheduling, Atrace, ProcessThreadAssociation],
            &["input", "view", "wm"],
        ),
        (
            CaptureTemplate::MemoryProfile,
            &[
                CpuScheduling,
                FilesystemIo,
                NativeHeap,
                KernelMeminfo,
                Vmstat,
                HighFrequencyMemory,
                LowMemoryKiller,
                ProcessStats,
                PageFaults,
                ArtRuntime,
                Atrace,
            ],
            &["am", "dalvik"],
        ),
        (CaptureTemplate::Custom, &[], &[]),
    ];
    for &(template, probes, categories) in cases {
        assert_eq!(
            template.default_probes(),
            probes.iter().copied().collect(),
            "{template:?}"
        );
        assert_eq!(atrace_categories(template), categories, "{template:?}");
        let config = CaptureConfig::new(template);
        assert!(config.enabled_probes.is_none());
        assert!(config.atrace_category_selection.is_none());
        let text = build_config_text(&config);
        let report = super::super::capture_config::preflight(&text, None, None);
        assert_eq!(
            report
                .atrace_categories
                .into_iter()
                .collect::<BTreeSet<_>>(),
            categories
                .iter()
                .map(|category| (*category).to_owned())
                .collect()
        );
        assert!(!text.contains("atrace_apps: \"*\""));
        assert_eq!(
            text.contains("atrace_apps: \"lmkd\""),
            template == CaptureTemplate::MemoryProfile
        );
    }
}

#[::core::prelude::v1::test]
fn shared_devices_populate_the_selected_target_without_opening_capture() {
    let devices = aps_adb::parse_devices("serial device model:Pixel_8\n").unwrap();
    let mut capture = Capture::new(None);
    capture.set_selected_serial(Some("serial".into()));
    capture.refresh_in_progress = true;
    let refresh_generation = capture.device_generation;
    capture.publish_devices(&devices);
    assert!(capture.devices_loaded());
    assert!(capture.device_ready());
    assert_eq!(capture.selected_serial.as_deref(), Some("serial"));
    assert_eq!(capture.devices()[0].display_name, devices[0].display_name());
    assert_ne!(capture.device_generation, refresh_generation);
    assert!(!capture.refresh_in_progress());
    assert!(matches!(capture.state, CaptureState::Idle));
}

#[::core::prelude::v1::test]
fn unchanged_shared_devices_preserve_cached_and_pending_capabilities() {
    let devices = aps_adb::parse_devices("serial device model:Pixel_8\n").unwrap();
    let mut capture = Capture::new(None);
    capture.publish_devices(&devices);
    capture.capabilities = Some(DeviceCapabilities::default());
    let generation = capture.capability_generation;
    capture.publish_devices(&devices);
    assert!(capture.capabilities().is_some());
    assert_eq!(capture.capability_generation, generation);
    capture.capabilities = None;
    capture.capabilities_in_progress = true;
    capture.publish_devices(&devices);
    assert!(capture.capabilities_in_progress());
    assert_eq!(capture.capability_generation, generation);
}

#[::core::prelude::v1::test]
fn disconnected_and_cleared_targets_invalidate_old_capability_results() {
    let devices = aps_adb::parse_devices("serial device model:Pixel_8\n").unwrap();
    let offline = aps_adb::parse_devices("serial offline model:Pixel_8\n").unwrap();
    let mut capture = Capture::new(None);
    capture.publish_devices(&devices);
    capture.capabilities_in_progress = true;
    let generation = capture.capability_generation;
    capture.publish_devices(&offline);
    assert!(!capture.device_ready());
    assert_eq!(capture.selected_serial.as_deref(), None);
    assert!(!capture.capabilities_in_progress());
    assert_ne!(capture.capability_generation, generation);
    capture.publish_devices(&devices);
    assert!(capture.device_ready());
    capture.capabilities = Some(DeviceCapabilities::default());
    let generation = capture.capability_generation;
    capture.set_selected_serial(None);
    assert_eq!(capture.selected_serial.as_deref(), None);
    assert!(capture.capabilities().is_none());
    assert_ne!(capture.capability_generation, generation);
    capture.publish_devices(&[]);
    assert!(capture.devices().is_empty());
    assert!(!capture.device_ready());
}

pub(super) fn custom(text: &str) -> CaptureConfig {
    let mut config = CaptureConfig::new(CaptureTemplate::Custom);
    config.custom_config_text = Some(text.to_owned());
    config
}

#[::core::prelude::v1::test]
fn app_template_emits_ftrace_atrace_and_frame_timeline_sources() {
    let mut config = CaptureConfig::new(CaptureTemplate::AppPerformance);
    config.target_package = Some("com.example.\"debug\\app".to_owned());
    config.duration_seconds = 15;
    config.buffer_size_kb = 8_192;
    config.additional_categories = vec!["dalvik".to_owned(), "sched/sched_process_exit".to_owned()];
    let text = build_config_text(&config);
    assert!(text.contains("duration_ms: 15000"));
    assert!(text.contains("size_kb: 8192"));
    assert!(text.contains("name: \"linux.ftrace\""));
    assert!(text.contains("atrace_categories: \"dalvik\""));
    assert!(text.contains("ftrace_events: \"sched/sched_process_exit\""));
    assert!(text.contains("atrace_apps: \"com.example.\\\"debug\\\\app\""));
    assert!(text.contains("name: \"android.surfaceflinger.frametimeline\""));
    assert!(text.contains("name: \"linux.process_stats\""));
    assert!(!text.contains("android.atrace"));
    assert!(!text.contains("android_atrace_config"));
}

#[::core::prelude::v1::test]
fn memory_template_adds_polled_memory_and_targeted_native_heap_sources() {
    let mut config = CaptureConfig::new(CaptureTemplate::MemoryProfile);
    config.target_package = Some("com.example.app".to_owned());
    let text = build_config_text(&config);
    assert!(text.contains("proc_stats_poll_ms: 1000"));
    assert!(text.contains("name: \"linux.sys_stats\""));
    assert!(text.contains("meminfo_period_ms: 1000"));
    assert!(text.contains("name: \"android.heapprofd\""));
    assert!(text.contains("process_cmdline: \"com.example.app\""));
    for event in [
        "sched/sched_switch",
        "sched/sched_blocked_reason",
        "block/block_rq_issue",
        "block/block_rq_complete",
    ]
    .into_iter()
    .chain(MEMORY_PROFILE_RECLAIM_EVENTS.iter().copied())
    {
        assert!(text.contains(&format!("ftrace_events: \"{event}\"")));
    }
    let mut custom = CaptureConfig::new(CaptureTemplate::Custom);
    custom.enabled_probes = Some([Probe::HighFrequencyMemory].into_iter().collect());
    assert!(!build_config_text(&custom).contains("vmscan/"));
    config.enabled_probes = Some([Probe::ProcessStats].into_iter().collect());
    assert!(!build_config_text(&config).contains("vmscan/"));
}

#[::core::prelude::v1::test]
fn graphics_and_input_presets_capture_process_identity_without_memory_polling() {
    for template in [CaptureTemplate::GfxPipeline, CaptureTemplate::InputLatency] {
        let mut config = CaptureConfig::new(template);
        let text = build_config_text(&config);
        assert!(
            text.contains("name: \"linux.process_stats\""),
            "{template:?}"
        );
        assert!(text.contains("scan_all_processes_on_start: true"));
        assert!(text.contains("record_thread_names: true"));
        assert!(text.contains("name: \"android.packages_list\""));
        assert!(!text.contains("proc_stats_poll_ms"));
        assert!(!text.contains("atrace_apps:"));

        config.target_package = Some("com.example.app".to_owned());
        let text = build_config_text(&config);
        assert!(text.contains("atrace_apps: \"com.example.app\""));
        assert!(text.contains("name: \"linux.process_stats\""));
    }
}

#[::core::prelude::v1::test]
fn graphics_and_input_capture_keeps_identity_with_explicit_probe_selection() {
    for template in [CaptureTemplate::GfxPipeline, CaptureTemplate::InputLatency] {
        let mut capture = Capture::new(None);
        capture.apply_template(template, BTreeSet::new());
        capture.toggle_probe(Probe::ProcessThreadAssociation, false);
        assert!(
            capture
                .enabled_probes
                .contains(&Probe::ProcessThreadAssociation)
        );

        // Even a selection resolved without the optional probe must still
        // send the metadata source in the actual recording config.
        capture
            .enabled_probes
            .remove(&Probe::ProcessThreadAssociation);
        let config = selected_config(&capture, None);
        let text = build_config_text(&config);
        let report = super::super::capture_config::preflight(&text, None, None);
        assert!(report.can_start(), "{template:?}: {:?}", report.errors);
        assert!(
            report
                .data_sources
                .iter()
                .any(|source| source == "linux.process_stats")
        );
        assert!(
            report
                .data_sources
                .iter()
                .any(|source| source == "android.packages_list")
        );
        assert!(!text.contains("proc_stats_poll_ms"));
    }
}

#[::core::prelude::v1::test]
fn input_latency_template_uses_ftrace_atrace_categories() {
    let text = build_config_text(&CaptureConfig::new(CaptureTemplate::InputLatency));
    assert!(text.contains("atrace_categories: \"input\""));
    assert!(text.contains("atrace_categories: \"view\""));
    assert!(text.contains("atrace_categories: \"wm\""));
    assert!(!text.contains("android.input.inputevent"));
    assert!(!text.contains("android_input_event_config"));
}

#[::core::prelude::v1::test]
fn custom_template_is_passed_through_unchanged() {
    let text = "buffers { size_kb: 1024 }\nduration_ms: 1000";
    assert_eq!(build_config_text(&custom(text)), text);
}

#[::core::prelude::v1::test]
fn custom_default_keeps_native_sampling_but_excludes_java_heap_graph() {
    let text = crate::trace::capture_config::default_text();
    assert!(text.contains("name: \"android.heapprofd\""));
    assert!(!text.contains("name: \"android.java_hprof\""));
    assert!(!text.contains("java_hprof_config"));
}

#[::core::prelude::v1::test]
fn custom_completion_follows_the_config_duration() {
    let config = custom("buffers { size_kb: 1024 }\nduration_ms: 60000");
    assert_eq!(
        automatic_completion_delay(&config),
        Some(Duration::from_secs(60))
    );
}

#[::core::prelude::v1::test]
fn custom_capture_without_duration_is_stopped_by_the_user() {
    let config = custom("buffers { size_kb: 1024 }");
    assert_eq!(automatic_completion_delay(&config), None);
}

#[::core::prelude::v1::test]
fn configured_template_duration_drives_automatic_completion() {
    let mut config = CaptureConfig::new(CaptureTemplate::SystemOverview);
    config.duration_seconds = 12;
    assert_eq!(
        automatic_completion_delay(&config),
        Some(Duration::from_secs(12))
    );
}

#[::core::prelude::v1::test]
fn selected_record_page_probes_compose_into_one_trace_config() {
    let mut config = CaptureConfig::new(CaptureTemplate::SystemOverview);
    config.target_package = Some("com.example.app".to_owned());
    config.enabled_probes = Some(
        [
            Probe::Syscalls,
            Probe::FilesystemIo,
            Probe::PageFaults,
            Probe::ArtRuntime,
            Probe::Thermal,
            Probe::JavaHeapDump,
            Probe::PowerRails,
            Probe::GpuMemory,
            Probe::AndroidLog,
            Probe::NetworkPackets,
            Probe::CallstackSampling,
            Probe::TrackEvents,
        ]
        .into_iter()
        .collect(),
    );
    let text = build_config_text(&config);
    assert!(text.contains("raw_syscalls/sys_enter"));
    assert!(text.contains("block/block_rq_issue"));
    assert!(text.contains("exceptions/page_fault_user"));
    assert!(text.contains("thermal/thermal_temperature"));
    assert!(text.contains("name: \"android.java_hprof\""));
    assert!(text.contains("name: \"android.power\""));
    assert!(text.contains("name: \"android.gpu.memory\""));
    assert!(text.contains("name: \"android.log\""));
    assert!(text.contains("name: \"android.network_packets\""));
    assert!(text.contains("name: \"linux.perf\""));
    assert!(text.contains("name: \"track_event\""));
    assert_eq!(text.matches("name: \"linux.ftrace\"").count(), 1);
}

#[::core::prelude::v1::test]
fn composer_writes_buffers_duration_flush_and_data_sources() {
    let data_sources = vec![DataSource {
        name: "track_event",
        config: String::new(),
        target_buffer: None,
    }];
    let text = compose_config(1_500, 4_096, &data_sources, Some(5_000));
    assert_eq!(
        text,
        "buffers: {\n  size_kb: 4096\n  fill_policy: RING_BUFFER\n}\nduration_ms: 1500\nflush_period_ms: 5000\ndata_sources: {\n  config {\n    name: \"track_event\"\n  }\n}\n"
    );
}

#[::core::prelude::v1::test]
fn proto_strings_escape_backslashes_before_quotes() {
    assert_eq!(escape_proto_string("a\"b\\c"), "a\\\"b\\\\c");
}

#[::core::prelude::v1::test]
fn capability_query_output_yields_advertised_data_sources() {
    let output = "Service: 57.2\n\nDATA SOURCES REGISTERED:\n\nNAME                                     PRODUCER                     DETAILS\n===                                      ========                     ========\nlinux.ftrace                             traced_probes (1)             am,gfx\nandroid.heapprofd                        traced_probes (1)\ntrack_event                              app (2)                       gfx\n\nTRACING SESSIONS:\n";
    assert_eq!(
        parse_perfetto_data_source_names(output),
        ["linux.ftrace", "android.heapprofd", "track_event"]
            .into_iter()
            .map(str::to_owned)
            .collect::<BTreeSet<_>>()
    );
}

#[::core::prelude::v1::test]
fn missing_data_source_section_yields_no_names() {
    assert!(parse_perfetto_data_source_names("Service: 57.2\n").is_empty());
}

#[::core::prelude::v1::test]
fn device_categories_are_parsed_without_interpreting_shell_flags_or_diagnostics() {
    let categories = parse_atrace_categories(
        " gfx - Graphics\n sched - Scheduling\nerror: permission denied\ninvalid/category - ignored\n",
    );
    assert_eq!(categories.len(), 2);
    assert_eq!(categories.get("gfx").map(String::as_str), Some("Graphics"));
    assert_eq!(
        categories.get("sched").map(String::as_str),
        Some("Scheduling")
    );
}

#[::core::prelude::v1::test]
fn category_select_all_is_device_scoped_and_does_not_start_capture() {
    let mut capture = Capture::new(None);
    capture.capabilities = Some(DeviceCapabilities {
        atrace_categories: [
            ("gfx".to_owned(), "Graphics".to_owned()),
            ("sched".to_owned(), "Scheduling".to_owned()),
        ]
        .into_iter()
        .collect(),
        ..DeviceCapabilities::default()
    });
    capture.select_all_categories(true);
    assert_eq!(
        capture.selected_categories,
        ["gfx".to_owned(), "sched".to_owned()].into_iter().collect()
    );
    capture.toggle_category("cpu-not-advertised", true);
    assert!(!capture.selected_categories.contains("cpu-not-advertised"));
    assert!(matches!(capture.state(), CaptureState::Idle));
    assert!(capture.active.is_none());
    capture.select_all_categories(false);
    assert!(capture.selected_categories.is_empty());
    capture.state = CaptureState::Recording { started_unix_ms: 1 };
    capture.select_all_categories(true);
    assert!(capture.selected_categories.is_empty());
}

#[::core::prelude::v1::test]
fn explicit_category_selection_never_restores_deselected_template_defaults() {
    let mut config = CaptureConfig::new(CaptureTemplate::SystemOverview);
    config.atrace_category_selection = Some(BTreeSet::new());
    let text = build_config_text(&config);
    assert!(!text.contains("atrace_categories:"));
    assert!(text.contains("sched/sched_switch"));
    config.atrace_category_selection = Some(["view".to_owned()].into_iter().collect());
    let text = build_config_text(&config);
    assert!(text.contains("atrace_categories: \"view\""));
    assert!(!text.contains("atrace_categories: \"gfx\""));
    assert!(!text.contains("atrace_categories: \"am\""));
    assert_eq!(
        super::super::capture_config::preflight(&text, None, None).atrace_categories,
        vec!["view"]
    );
}

#[::core::prelude::v1::test]
fn custom_category_selection_prefers_unsaved_editor_text() {
    let saved = "buffers { size_kb: 1024 } data_sources { config { name: \"linux.ftrace\" ftrace_config { atrace_categories: \"gfx\" } } } duration_ms: 1000";
    let edited = saved.replace("\"gfx\"", "\"view\"");
    assert_eq!(
        custom_category_selection(Some(&edited), saved),
        ["view".to_owned()].into_iter().collect()
    );
    assert_eq!(
        custom_category_selection(None, saved),
        ["gfx".to_owned()].into_iter().collect()
    );
    let source = CAPTURE_SOURCE;
    let selection = source
        .split("pub(in crate::trace) fn select_template(")
        .nth(1)
        .unwrap()
        .split("pub(in crate::trace) fn toggle_probe(")
        .next()
        .unwrap();
    assert!(selection.contains("inputs.custom_config.read(cx).value()"));
    assert!(selection.contains("custom_category_selection(live.as_deref(), &self.config_draft)"));
}

#[::core::prelude::v1::test]
fn custom_timer_reads_inline_textproto_without_rewriting_the_config() {
    let config = custom("buffers { size_kb: 1024 } duration_ms: 2500 # stop after 2.5s");
    assert_eq!(
        automatic_completion_delay(&config),
        Some(Duration::from_millis(2500))
    );
    assert_eq!(
        build_config_text(&config),
        config.custom_config_text.unwrap()
    );
}

#[::core::prelude::v1::test]
fn capability_reasons_cover_sdk_build_and_source_availability() {
    let capabilities = DeviceCapabilities {
        android_sdk: 28,
        build_type: "user".to_owned(),
        data_source_names: ["linux.ftrace".to_owned()].into_iter().collect(),
        query_error: None,
        ..DeviceCapabilities::default()
    };
    assert_eq!(
        capabilities.probe_blocker(Probe::NativeHeap),
        Some(ProbeBlocker::AndroidSdk(29))
    );
    assert_eq!(
        capabilities.probe_blocker(Probe::Syscalls),
        Some(ProbeBlocker::DebugBuild)
    );
    // SDK gating takes precedence over source availability (Compose order).
    assert_eq!(
        capabilities.probe_blocker(Probe::FrameTimeline),
        Some(ProbeBlocker::AndroidSdk(31))
    );
    assert_eq!(
        capabilities.probe_blocker(Probe::GpuRenderStages),
        Some(ProbeBlocker::DataSource("gpu.renderstages"))
    );
    assert_eq!(capabilities.probe_blocker(Probe::CpuScheduling), None);
}

#[::core::prelude::v1::test]
fn probe_blockers_render_in_the_selected_language() {
    for language in [Language::English, Language::SimplifiedChinese] {
        for blocker in [
            ProbeBlocker::AndroidSdk(29),
            ProbeBlocker::DebugBuild,
            ProbeBlocker::DataSource("gpu.renderstages"),
            ProbeBlocker::TargetPackage,
        ] {
            assert!(!blocker.message(language).is_empty());
        }
    }
    assert_eq!(
        ProbeBlocker::TargetPackage.message(Language::SimplifiedChinese),
        "需要先填写目标软件包"
    );
    assert!(
        ProbeBlocker::DataSource("gpu.renderstages")
            .message(Language::SimplifiedChinese)
            .contains("gpu.renderstages")
    );
}

#[::core::prelude::v1::test]
fn shared_target_package_fills_only_an_untouched_field() {
    assert!(should_apply_shared_target("", None));
    assert!(should_apply_shared_target(
        "com.example.app",
        Some("com.example.app")
    ));
    assert!(should_apply_shared_target("", Some("com.example.app")));
    assert!(!should_apply_shared_target(
        "com.manual.app",
        Some("com.example.app")
    ));
}

#[::core::prelude::v1::test]
fn query_failure_disables_only_source_checks() {
    let capabilities = DeviceCapabilities {
        android_sdk: 34,
        build_type: "user".to_owned(),
        data_source_names: BTreeSet::new(),
        query_error: Some("Perfetto is unavailable on this device".to_owned()),
        ..DeviceCapabilities::default()
    };
    assert_eq!(capabilities.probe_blocker(Probe::GpuMemory), None);
}

#[::core::prelude::v1::test]
fn pid_parser_reads_only_the_background_process_line() {
    assert_eq!(parse_perfetto_pid("12345\n"), Some(12_345));
    assert_eq!(
        parse_perfetto_pid("Perfetto background process started\n 4242 \n"),
        Some(4_242)
    );
    assert_eq!(parse_perfetto_pid("no pid here\n"), None);
    assert_eq!(parse_perfetto_pid("0\n"), None);
    assert_eq!(parse_perfetto_pid("pid 42\n"), None);
}

#[::core::prelude::v1::test]
fn build_properties_parse_sdk_and_build_type_defensively() {
    assert_eq!(
        parse_build_properties(b"34\nuserdebug\n"),
        (34, "userdebug".to_owned())
    );
    assert_eq!(
        parse_build_properties(b"garbage\n"),
        (0, "unknown".to_owned())
    );
}

#[::core::prelude::v1::test]
fn every_probe_group_has_a_probe_and_each_probe_appears_once() {
    let mut counts = std::collections::BTreeMap::new();
    for probe in Probe::ALL {
        *counts.entry(probe.group()).or_insert(0) += 1;
    }
    for group in ProbeGroup::ALL {
        assert!(counts.get(&group).copied().unwrap_or(0) > 0, "{group:?}");
    }
    assert_eq!(counts.values().sum::<usize>(), Probe::ALL.len());
}

#[::core::prelude::v1::test]
fn config_validation_rejects_out_of_range_values_and_empty_custom_configs() {
    let mut config = CaptureConfig::new(CaptureTemplate::SystemOverview);
    config.duration_seconds = 0;
    assert!(config.validate().is_err());
    config.duration_seconds = 601;
    assert!(config.validate().is_err());
    config.duration_seconds = 10;
    config.buffer_size_kb = 512;
    assert!(config.validate().is_err());
    config.buffer_size_kb = 32_768;
    let mut empty_custom = CaptureConfig::new(CaptureTemplate::Custom);
    empty_custom.custom_config_text = Some("   ".to_owned());
    assert!(empty_custom.validate().is_err());
}

#[::core::prelude::v1::test]
fn numeric_fields_clamp_to_compose_ranges() {
    assert_eq!(clamp_parse_u32("", 10, 1, 600), 10);
    assert_eq!(clamp_parse_u32("0", 10, 1, 600), 1);
    assert_eq!(clamp_parse_u32("9999", 10, 1, 600), 600);
    assert_eq!(clamp_parse_u32("32", 32, 1, 1_024), 32);
}

#[::core::prelude::v1::test]
fn preferred_device_selection_matches_compose_rules() {
    let offline = CaptureDevice {
        serial: "offline".to_owned(),
        display_name: "Offline (offline)".to_owned(),
        online: false,
    };
    let online = CaptureDevice {
        serial: "online".to_owned(),
        display_name: "Online (online)".to_owned(),
        online: true,
    };
    assert_eq!(
        preferred_device_serial(None, &[offline.clone(), online.clone()]).as_deref(),
        Some("online")
    );
    assert_eq!(
        preferred_device_serial(Some("missing"), &[offline, online.clone()]).as_deref(),
        Some("online")
    );
    assert_eq!(
        preferred_device_serial(Some("online"), std::slice::from_ref(&online)).as_deref(),
        Some("online")
    );
    let two = [
        CaptureDevice {
            serial: "one".to_owned(),
            display_name: "One".to_owned(),
            online: true,
        },
        CaptureDevice {
            serial: "two".to_owned(),
            display_name: "Two".to_owned(),
            online: true,
        },
    ];
    assert_eq!(preferred_device_serial(None, &two), None);
}

#[::core::prelude::v1::test]
fn unix_timestamp_formatting_is_utc_and_stable() {
    assert_eq!(format_unix_ms(0), "1970-01-01 00:00:00 UTC");
    assert_eq!(format_unix_ms(1_700_000_000_000), "2023-11-14 22:13:20 UTC");
}

#[::core::prelude::v1::test]
fn unique_ids_are_bounded_and_filesystem_safe() {
    let first = unique_id("artifact");
    let second = unique_id("artifact");
    assert_ne!(first, second);
    for id in [first, second] {
        assert!(id.len() <= 64);
        assert!(
            id.bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        );
    }
}

#[::core::prelude::v1::test]
fn system_overview_template_emits_sched_atrace_and_frame_sources() {
    let text = build_config_text(&CaptureConfig::new(CaptureTemplate::SystemOverview));
    assert!(text.contains("duration_ms: 10000"));
    assert!(text.contains("size_kb: 32768"));
    assert!(text.contains("flush_period_ms: 5000"));
    assert!(text.contains("ftrace_events: \"sched/sched_switch\""));
    assert!(text.contains("atrace_categories: \"binder_driver\""));
    assert!(text.contains("atrace_categories: \"gfx\""));
    assert!(text.contains("name: \"linux.sys_stats\""));
    assert!(text.contains("stat_period_ms: 1000"));
    assert!(text.contains("cpufreq_period_ms: 250"));
    assert!(text.contains("name: \"linux.process_stats\""));
    assert!(text.contains("name: \"android.surfaceflinger.frametimeline\""));
    assert!(text.contains("name: \"android.packages_list\""));
}

#[::core::prelude::v1::test]
fn gfx_pipeline_template_emits_gpu_frequency_and_frame_sources() {
    let text = build_config_text(&CaptureConfig::new(CaptureTemplate::GfxPipeline));
    assert!(text.contains("ftrace_events: \"power/gpu_frequency\""));
    assert!(text.contains("atrace_categories: \"gfx\""));
    assert!(text.contains("name: \"android.surfaceflinger.frametimeline\""));
    assert!(!text.contains("android.log"));
}

#[::core::prelude::v1::test]
fn custom_config_without_probes_is_still_a_bounded_capture() {
    let mut config = CaptureConfig::new(CaptureTemplate::SystemOverview);
    config.enabled_probes = Some(BTreeSet::new());
    let text = build_config_text(&config);
    assert!(text.contains("name: \"android.packages_list\""));
    assert!(!text.contains("name: \"linux.ftrace\""));
    assert!(config.validate().is_ok());
}

#[::core::prelude::v1::test]
fn capture_command_uses_one_supervisor_and_pipes_config_to_perfetto() {
    let remote = RemoteCapturePaths::new();
    let command = remote.start_command();
    assert!(remote.trace.starts_with("/data/misc/perfetto-traces/"));
    assert!(command.contains("exec perfetto --txt -c - -o"));
    assert!(command.contains("nohup sh -c"));
    assert_eq!(command.matches("sh -c").count(), 1);
    assert!(!command.contains("--background"));
    assert!(!command.contains("--no-clobber"));
    assert!(!command.contains("exec-out"));
    assert!(command.contains("[ -e "));
    assert!(command.contains("[ -L "));
    let outer_guard = command.find("if [ -e ").unwrap();
    let supervisor = command.find("nohup sh -c").unwrap();
    assert!(outer_guard < supervisor);
    assert!(command.contains("wait \"$pid\""));
    assert!(command.contains("trap \"\" HUP"));
    assert!(command.contains(&format!("</dev/null >>{} 2>&1", remote.log)));
    assert!(command.contains(") 2>&1 | tail -c 8192 >\"$4\""));
    assert!(command.contains(".accepted"));
    assert!(!command.contains("kill -"));
    let another = RemoteCapturePaths::new();
    assert_ne!(remote.config, another.config);
    assert_ne!(remote.trace, another.trace);
    assert_eq!(ADB_START_TIMEOUT, Duration::from_secs(60));
    assert_eq!(PERFETTO_QUERY_ARGUMENTS, ["shell", "perfetto", "--query"]);
}

#[::core::prelude::v1::test]
fn device_shell_commands_reach_the_device_as_one_argument() {
    let adb = AdbRunner::new(
        PathBuf::from("/platform-tools/adb"),
        "serial".to_owned(),
        CancellationToken::new(),
    );
    let start_command = adb.remote.start_command();
    for command in [
        start_command.as_str(),
        DEVICE_INFO_COMMAND,
        DEVICE_BUILD_COMMAND,
    ] {
        assert_eq!(
            adb.shell_arguments(command),
            vec![
                OsString::from("-s"),
                OsString::from("serial"),
                OsString::from("shell"),
                OsString::from(command),
            ]
        );
    }
}

#[::core::prelude::v1::test]
fn custom_completion_tolerates_spacing_around_the_duration_key() {
    let config = custom("buffers { size_kb: 1024 }\n  duration_ms :\t4500  ");
    assert_eq!(
        automatic_completion_delay(&config),
        Some(Duration::from_millis(4_500))
    );
}

#[::core::prelude::v1::test]
fn zero_or_malformed_custom_durations_are_ignored() {
    assert_eq!(automatic_completion_delay(&custom("duration_ms: 0")), None);
    assert_eq!(
        automatic_completion_delay(&custom("duration_ms: 12x")),
        None
    );
    assert_eq!(automatic_completion_delay(&custom("duration_ms: -5")), None);
}
