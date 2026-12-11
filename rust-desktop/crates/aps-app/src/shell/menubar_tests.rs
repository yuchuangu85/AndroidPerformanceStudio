use super::*;

#[::core::prelude::v1::test]
fn cpu_ai_identity_ignores_shell_run_metadata_but_tracks_evidence_changes() {
    let mut request = crate::evidence::request(
        "cpu",
        "Current CPU query",
        "summary",
        crate::evidence::object([
            (
                "sourceDigest",
                "0000000000000000000000000000000000000000000000000000000000000000".into(),
            ),
            ("queryGeneration", 1u64.into()),
            ("view", "Overview".into()),
            ("direction", "forward".into()),
            ("weightType", "samples".into()),
            ("startNanos", aps_json::Value::Null),
            ("endNanos", aps_json::Value::Null),
        ]),
    )
    .unwrap();
    let initial = Studio::ai_request_identity(&request).expect("CPU identity");

    request.run_id = "new-run-id".into();
    request.generation = 42;
    assert_eq!(Studio::ai_request_identity(&request), Some(initial.clone()));

    request.evidence[0].payload = crate::evidence::object([("queryGeneration", 2u64.into())]);
    assert_ne!(Studio::ai_request_identity(&request), Some(initial));
    assert!(
        Studio::ai_request_identity(&aps_ai::AnalysisRequest {
            profiler: "frame".into(),
            ..request
        })
        .is_none()
    );
}

#[::core::prelude::v1::test]
fn memory_source_epoch_rejects_source_changes_and_navigation_round_trips() {
    let mut epoch = AiRequestEpoch::default();
    let first = epoch.begin().unwrap();
    assert!(epoch.accepts(first, Destination::Memory, Destination::Memory));
    epoch.cancel();
    assert!(!epoch.accepts(first, Destination::Memory, Destination::Memory));
    let second = epoch.begin().unwrap();
    assert!(!epoch.accepts(first, Destination::Memory, Destination::Memory));
    assert!(!epoch.accepts(second, Destination::Memory, Destination::SourceWorkspaces));
    let implementation = crate::shell::SHELL_SOURCE
        .split("mod menubar_tests {")
        .next()
        .unwrap();
    let job = implementation
        .split("fn prepare_memory_source_request(")
        .nth(1)
        .unwrap()
        .split("fn bind_ai_request(")
        .next()
        .unwrap();
    assert!(
        !job.split("cx.spawn_in(")
            .next()
            .unwrap()
            .contains("memory.read(cx)")
    );
    assert!(job.contains("current != binding"));
    assert!(job.contains(".accepts("));
    let observer = implementation
        .split("cx.observe(&source,")
        .nth(1)
        .unwrap()
        .split("cx.observe(&trace,")
        .next()
        .unwrap();
    assert!(observer.contains("this.ai_request_epoch.cancel()"));
}

#[::core::prelude::v1::test]
fn firefox_ai_request_epoch_rejects_older_requests_and_navigation_round_trips() {
    let mut state = AiRequestEpoch::default();
    let first = state.begin().unwrap();
    assert!(state.accepts(first, Destination::Cpu, Destination::Cpu));
    assert!(!state.accepts(first, Destination::Cpu, Destination::Ai));
    let newer = state.begin().unwrap();
    assert!(!state.accepts(first, Destination::Cpu, Destination::Cpu));
    assert!(state.accepts(newer, Destination::Cpu, Destination::Cpu));
    state.cancel();
    assert!(!state.accepts(newer, Destination::Cpu, Destination::Cpu));
    let after_navigation = state.begin().unwrap();
    assert!(after_navigation > newer);
    assert!(!state.accepts(newer, Destination::Cpu, Destination::Cpu));
    assert!(state.accepts(after_navigation, Destination::Cpu, Destination::Cpu));
}

#[::core::prelude::v1::test]
fn firefox_ai_request_epoch_exhaustion_cancels_pending_work() {
    let mut state = AiRequestEpoch {
        next: u64::MAX,
        pending: Some(1),
    };
    assert!(state.begin().is_err());
    assert!(!state.accepts(1, Destination::Cpu, Destination::Cpu));
}

#[::core::prelude::v1::test]
fn firefox_ai_all_shell_navigation_and_presented_requests_cancel_pending_queries() {
    let source = crate::shell::SHELL_SOURCE;
    let implementation = source.split("mod menubar_tests {").next().unwrap();
    assert_eq!(implementation.matches(".destination = ").count(), 1);
    let navigation = implementation
        .split("fn set_destination(")
        .nth(1)
        .unwrap()
        .split("fn navigate(")
        .next()
        .unwrap();
    assert!(navigation.contains("self.ai_request_epoch.cancel()"));
    let presentation = implementation
        .split("pub(crate) fn present_ai_request(")
        .nth(1)
        .unwrap()
        .split("/// Opens the bundled user")
        .next()
        .unwrap();
    assert!(presentation.contains("self.ai_request_epoch.cancel()"));
}

#[::core::prelude::v1::test]
fn deferred_memory_preflight_only_consumes_its_own_live_request() {
    let memory = Destination::Memory;
    let mut state = AiRequestEpoch::default();
    let stale = state.begin().unwrap();
    let current = state.begin().unwrap();
    assert!(!state.take_current(stale, memory, memory));
    assert!(!state.take_current(current, memory, Destination::Frame));
    assert!(state.take_current(current, memory, memory));
    assert!(!state.take_current(current, memory, memory));
    let cancelled = state.begin().unwrap();
    state.cancel();
    assert!(!state.take_current(cancelled, memory, memory));
}

#[::core::prelude::v1::test]
fn memory_ai_handoff_defers_binding_until_after_the_memory_entity_update() {
    let source = crate::shell::SHELL_SOURCE;
    let presentation = source
        .split("pub(crate) fn present_ai_request(")
        .nth(1)
        .unwrap()
        .split("fn prepare_memory_source_request(")
        .next()
        .unwrap();
    let memory_branch = presentation
        .split("if origin == Destination::Memory {")
        .nth(1)
        .unwrap();
    assert!(memory_branch.contains("window.defer(cx"));
    assert!(memory_branch.contains("studio.bind_ai_request(origin, result, None, window, cx)"));
    assert!(memory_branch.contains("self.bind_ai_request(origin, result, None, window, cx)"));
}

#[cfg(debug_assertions)]
#[::core::prelude::v1::test]
fn debug_capture_route_preserves_existing_route_mapping() {
    assert_eq!(
        debug_route_destination("capture"),
        Some(Destination::Capture)
    );
    assert_eq!(debug_route_destination("cpu"), Some(Destination::Cpu));
    assert_eq!(
        debug_route_destination("inspector"),
        Some(Destination::LayoutInspector)
    );
    assert_eq!(
        debug_route_destination("settings"),
        Some(Destination::Settings)
    );
    assert_eq!(debug_route_destination("unknown"), None);
    assert_eq!(
        resolve_capture_route(
            debug_route_destination("capture").unwrap(),
            SettingsPage::General
        ),
        (Destination::Settings, SettingsPage::CpuCapture)
    );
}

#[::core::prelude::v1::test]
fn capture_route_resolves_to_settings_without_changing_other_destinations() {
    for page in SettingsPage::ALL {
        for destination in Destination::ALL {
            let expected = if destination == Destination::Capture {
                (Destination::Settings, SettingsPage::CpuCapture)
            } else {
                (destination, page)
            };
            assert_eq!(resolve_capture_route(destination, page), expected);
        }
    }
}

#[::core::prelude::v1::test]
fn capture_settings_navigation_does_not_plan_or_record() {
    let source = crate::shell::SHELL_SOURCE;
    let navigation = source
        .split("fn navigate(")
        .nth(1)
        .unwrap()
        .split("fn entered_route(")
        .next()
        .unwrap();
    assert!(navigation.contains("resolve_capture_route(destination, self.settings_page)"));
    for forbidden in [
        "capture.plan(",
        "capture.confirm(",
        "CaptureWorkspace::new(",
    ] {
        assert!(!navigation.contains(forbidden));
    }
    let menus = source
        .split("fn route_menu_build(")
        .nth(1)
        .unwrap()
        .split("fn push_workspace_menus")
        .next()
        .unwrap();
    let settings = menus
        .split("Destination::Settings =>")
        .nth(1)
        .unwrap()
        .split("Destination::LayoutInspector =>")
        .next()
        .unwrap();
    assert!(settings.contains("if self.settings_page == SettingsPage::CpuCapture"));
    assert!(settings.contains("self.push_workspace_menus(&self.capture"));
    assert!(settings.contains("ShellMenu::OpenCapturedCpu"));
}

#[::core::prelude::v1::test]
fn cpu_capture_action_starts_the_shared_recorder_without_settings_navigation() {
    let source = crate::shell::SHELL_SOURCE;
    let routing = source
        .split("fn start_capture_active_route(")
        .nth(1)
        .unwrap();
    let cpu_arm = routing
        .split("Destination::Cpu =>")
        .nth(1)
        .unwrap()
        .split("Destination::MethodRecording =>")
        .next()
        .unwrap();
    assert!(cpu_arm.contains("self.cpu.read(cx).selected_converter()"));
    assert!(cpu_arm.contains("capture.set_converter_if_empty(converter, window, cx)"));
    assert!(cpu_arm.contains("capture.start_capture(cx)"));
    assert!(!cpu_arm.contains("capture.stop(cx)"));
    assert!(
        cpu_arm.find("set_converter_if_empty").unwrap()
            < cpu_arm.find("capture.start_capture(cx)").unwrap()
    );
    assert!(!cpu_arm.contains("Destination::Settings"));
    assert!(!cpu_arm.contains("self.navigate(Destination::Capture, cx)"));
}

#[::core::prelude::v1::test]
fn capture_completion_only_auto_opens_on_the_current_capture_route_with_idle_cpu() {
    for destination in Destination::ALL {
        for page in SettingsPage::ALL {
            for cpu_available in [false, true] {
                let action = capture_completion_action(destination, page, true, cpu_available);
                let expected = if cpu_available
                    && (destination == Destination::Cpu
                        || destination == Destination::Capture
                        || (destination == Destination::Settings
                            && page == SettingsPage::CpuCapture))
                {
                    CaptureCompletionAction::OpenCpu
                } else {
                    CaptureCompletionAction::ManualOpen
                };
                assert_eq!(
                    action, expected,
                    "{destination:?}, {page:?}, idle={cpu_available}"
                );
            }
        }
    }
}

#[::core::prelude::v1::test]
fn raw_capture_completion_never_auto_opens_even_when_cpu_is_available() {
    for destination in Destination::ALL {
        for page in SettingsPage::ALL {
            for cpu_available in [false, true] {
                assert_eq!(
                    capture_completion_action(destination, page, false, cpu_available),
                    CaptureCompletionAction::RawOnly,
                );
            }
        }
    }
}

#[::core::prelude::v1::test]
fn capture_completion_has_distinct_truthful_opening_manual_and_raw_notices() {
    assert_eq!(
        CaptureCompletionAction::OpenCpu.notice_key(),
        TextKey::ShellCaptureOpeningNotice,
    );
    assert_eq!(
        CaptureCompletionAction::ManualOpen.notice_key(),
        TextKey::ShellCaptureCompletedNotice,
    );
    assert_eq!(
        CaptureCompletionAction::RawOnly.notice_key(),
        TextKey::ShellRawCaptureCompletedNotice,
    );
    for language in [Language::English, Language::SimplifiedChinese] {
        let opening = language.text(CaptureCompletionAction::OpenCpu.notice_key());
        let manual = language.text(CaptureCompletionAction::ManualOpen.notice_key());
        let raw = language.text(CaptureCompletionAction::RawOnly.notice_key());
        assert!(!opening.is_empty() && !manual.is_empty() && !raw.is_empty());
        assert_ne!(opening, manual);
        assert_ne!(opening, raw);
        assert_ne!(manual, raw);
    }
}

fn recent_entry(path: impl Into<PathBuf>) -> RecentPathEntry {
    RecentPathEntry {
        path: path.into(),
        package_name: None,
        captured_at_unix_ms: None,
    }
}

fn inspector_history_menu(
    history: &InspectorRecentHistory,
    busy: bool,
    pending: bool,
    clear_pending: bool,
    language: Language,
) -> Vec<menubar::StripRow> {
    let mut groups = inspector_menu_groups(
        InspectorPanelVisibility {
            hierarchy: true,
            findings: true,
            details: true,
        },
        LayoutPreferences::default(),
        crate::inspector::InspectorMenuState {
            busy,
            has_selection: false,
            has_archive: false,
            can_export_archive: false,
            auto_scan: false,
        },
        history,
        pending,
        clear_pending,
        language,
    );
    let mut build = menubar::RouteMenuBuild::default();
    build.push(groups.remove(0), language, |_, _, _| {});
    build.strip.remove(0).rows
}

#[::core::prelude::v1::test]
fn inspector_recent_archive_labels_match_compose_duplicate_unique_and_blank_names() {
    let rows = [
        "/first/same.zip",
        "/second/same.zip",
        "/first/unique.zip",
        "/first/  ",
        "/",
        "/third/Same.zip",
    ]
    .map(recent_entry);
    assert_eq!(
        inspector_recent_archive_labels(&rows),
        vec![
            "/first/same.zip",
            "/second/same.zip",
            "unique.zip",
            "/first/  ",
            "/",
            "Same.zip",
        ]
    );
    assert!(inspector_recent_archive_labels(&[]).is_empty());
}

#[::core::prelude::v1::test]
fn inspector_recent_menu_disambiguates_duplicate_basenames_and_keeps_unique_names_short() {
    let root = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let first = root.path().join("first/same.zip");
    let second = root.path().join("second/same.zip");
    let unique = root.path().join("unique.zip");
    let store = RecentPathStore::new(root.path().join("recent-artifacts"));
    for path in [&first, &second, &unique] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"archive bytes").unwrap();
        store
            .record(RecordedFeature::Layout, recent_entry(path.clone()))
            .unwrap();
    }
    let mut history = InspectorRecentHistory::default();
    let generation = history.begin_load();
    assert!(history.finish_load(generation, store.load(RecordedFeature::Layout, 10)));
    for language in [Language::English, Language::SimplifiedChinese] {
        let menu = inspector_history_menu(&history, false, false, false, language);
        let entries = menu.iter()
                .skip_while(|row| !matches!(row, menubar::StripRow::Header(label) if label.as_ref() == language.text(TextKey::ShellMenuOpenRecent)))
                .skip(1)
                .take_while(|row| !matches!(row, menubar::StripRow::Separator))
                .filter_map(|row| match row {
                    menubar::StripRow::Item { label, enabled, .. } => Some((label.to_string(), *enabled)),
                    _ => None,
                }).collect::<Vec<_>>();
        assert_eq!(
            entries,
            vec![
                ("unique.zip".into(), true),
                (second.to_string_lossy().into_owned(), true),
                (first.to_string_lossy().into_owned(), true),
            ]
        );
    }
    assert_eq!(
        history.rows.iter().map(|row| &row.path).collect::<Vec<_>>(),
        vec![&unique, &second, &first]
    );
}

#[::core::prelude::v1::test]
fn inspector_recent_initial_load_is_bounded_and_busy_state_rechecks_commands() {
    let root = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let store = RecentPathStore::new(root.path().join("recent-artifacts"));
    for index in 0..13 {
        let path = root.path().join(format!("saved-{index:02}.apinspect"));
        std::fs::write(&path, b"archive bytes").unwrap();
        store
            .record(RecordedFeature::Layout, recent_entry(path))
            .unwrap();
    }
    let mut history = InspectorRecentHistory::default();
    let generation = history.begin_load();
    let loading = inspector_history_menu(&history, false, false, false, Language::English);
    assert!(loading.iter().any(|row| matches!(row, menubar::StripRow::Item { label, enabled: false, .. } if label.as_ref() == Language::English.text(TextKey::HomeRecentLoading))));
    assert!(history.finish_load(
        generation,
        store.load(RecordedFeature::Layout, INSPECTOR_RECENT_LIMIT)
    ));
    assert_eq!(history.rows.len(), 10);
    assert_eq!(
        history.rows[0].path.file_name().unwrap(),
        "saved-12.apinspect"
    );
    let path = history.rows[0].path.clone();
    assert!(history.can_open(&path, generation, false, false));
    assert!(!history.can_open(&path, generation, true, false));
    assert!(!history.can_open(&path, generation, false, true));
    assert!(!history.can_open(
        &root.path().join("absent.apinspect"),
        generation,
        false,
        false
    ));
    assert!(history.can_clear(generation, false, false, false));
    assert!(!history.can_clear(generation, true, false, false));
    assert!(!history.can_clear(generation, false, true, true));
    for busy in [false, true] {
        let rows = inspector_history_menu(&history, busy, false, false, Language::English);
        let archives = rows
            .iter()
            .filter_map(|row| match row {
                menubar::StripRow::Item { label, enabled, .. } if label.starts_with("saved-") => {
                    Some(*enabled)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(archives, vec![!busy; 10]);
        assert!(rows.iter().any(|row| matches!(row, menubar::StripRow::Item { label, enabled, .. } if label.as_ref() == Language::English.text(TextKey::ShellMenuClearRecent) && *enabled == !busy)));
    }
    let next = history.begin_load();
    assert!(!history.can_open(&path, generation, false, false));
    assert!(!history.can_clear(generation, false, false, false));
    assert!(history.finish_load(next, store.load(RecordedFeature::Layout, 10)));
    assert!(history.can_open(&path, next, false, false));
}

#[::core::prelude::v1::test]
fn inspector_recent_delayed_load_and_older_record_cannot_undo_clear() {
    let root = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let path = root.path().join("kept.apinspect");
    std::fs::write(&path, b"immutable archive").unwrap();
    let store = RecentPathStore::new(root.path().join("recent-artifacts"));
    store
        .record(RecordedFeature::Layout, recent_entry(path.clone()))
        .unwrap();
    let mut history = InspectorRecentHistory::default();
    let initial = history.begin_load();
    assert!(history.finish_load(initial, store.load(RecordedFeature::Layout, 10)));
    let delayed_generation = history.begin_load();
    let delayed_result = store.load(RecordedFeature::Layout, 10);
    let mut queue = HistoryMutationQueue::default();
    history.begin_load();
    queue.enqueue(HistoryMutation::Record(
        RecordedFeature::Layout,
        recent_entry(path.clone()),
    ));
    let older = queue.start_next().unwrap();
    assert!(history.can_clear(
        history.generation,
        false,
        queue.has_clear(RecordedFeature::Layout),
        queue.has_feature(RecordedFeature::Layout)
    ));
    history.begin_load();
    queue.enqueue(HistoryMutation::Clear(RecordedFeature::Layout));
    assert!(queue.start_next().is_none());
    older.mutation.apply(&store).unwrap();
    assert!(queue.complete(older.sequence));
    let clear = queue.start_next().unwrap();
    clear.mutation.apply(&store).unwrap();
    assert!(queue.complete(clear.sequence));
    let current = history.begin_load();
    assert!(history.finish_load(current, store.load(RecordedFeature::Layout, 10)));
    assert!(!history.finish_load(delayed_generation, delayed_result));
    assert!(!history.finish_load(initial, Err("late failure".into())));
    assert!(history.rows.is_empty());
    assert!(history.error.is_none());
    assert!(!history.loading);
    assert!(!history.can_open(&path, initial, false, false));
    assert_eq!(std::fs::read(&path).unwrap(), b"immutable archive");
    let reopened = RecentPathStore::new(root.path().join("recent-artifacts"));
    assert!(
        reopened
            .load(RecordedFeature::Layout, 10)
            .unwrap()
            .is_empty()
    );
}

#[::core::prelude::v1::test]
fn inspector_recent_errors_are_visible_in_both_languages_and_clear_recovers() {
    let root = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let history_root = root.path().join("recent-artifacts");
    std::fs::create_dir(&history_root).unwrap();
    let index = history_root.join("home-recent-layout-v1.json");
    std::fs::write(&index, b"invalid index").unwrap();
    let store = RecentPathStore::new(&history_root);
    let mut history = InspectorRecentHistory::default();
    let generation = history.begin_load();
    assert!(history.finish_load(generation, store.load(RecordedFeature::Layout, 10)));
    assert!(history.error.is_some());
    assert!(history.can_clear(generation, false, false, false));
    for language in [Language::English, Language::SimplifiedChinese] {
        let rows = inspector_history_menu(&history, false, false, false, language);
        assert!(rows.iter().any(|row| matches!(row, menubar::StripRow::Item { label, enabled: false, .. } if label.starts_with(language.text(TextKey::HomeRecentUnavailable)))));
        assert!(rows.iter().any(|row| matches!(row, menubar::StripRow::Item { label, enabled: true, .. } if label.as_ref() == language.text(TextKey::ShellMenuClearRecent))));
    }
    let cleared = history.begin_load();
    HistoryMutation::Clear(RecordedFeature::Layout)
        .apply(&store)
        .unwrap();
    assert!(history.finish_load(cleared, store.load(RecordedFeature::Layout, 10)));
    assert!(history.error.is_none());
    assert!(history.rows.is_empty());
    assert!(!index.exists());
    assert!(!history.can_clear(cleared, false, false, false));
}

#[::core::prelude::v1::test]
fn inspector_recent_failed_clear_keeps_evidence_and_exposes_error() {
    let root = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let history_root = root.path().join("recent-artifacts");
    std::fs::create_dir(&history_root).unwrap();
    let index = history_root.join("home-recent-layout-v1.json");
    std::fs::create_dir(&index).unwrap();
    let retained = index.join("not-an-index.apinspect");
    std::fs::write(&retained, b"not ours to delete").unwrap();
    let store = RecentPathStore::new(&history_root);
    let mut history = InspectorRecentHistory::default();
    history.begin_load();
    let error = HistoryMutation::Clear(RecordedFeature::Layout)
        .apply(&store)
        .unwrap_err();
    history.fail(error);
    assert!(!history.loading);
    assert!(history.error.is_some());
    assert_eq!(std::fs::read(&retained).unwrap(), b"not ours to delete");
    let rows = inspector_history_menu(&history, false, false, false, Language::English);
    assert!(rows.iter().any(|row| matches!(row, menubar::StripRow::Item { label, enabled: false, .. } if label.starts_with(Language::English.text(TextKey::HomeRecentUnavailable)))));
}

#[::core::prelude::v1::test]
fn home_menu_publishes_the_import_surface() {
    let groups = home_menu_groups();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].title(), TextKey::ShellMenuFile);
    assert_eq!(groups[0].len(), 6);
}

#[::core::prelude::v1::test]
fn settings_menu_publishes_every_section_once() {
    for page in SettingsPage::ALL {
        let groups = settings_menu_groups(page);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].title(), TextKey::ShellMenuSettingsPage);
        assert_eq!(groups[0].len(), SettingsPage::ALL.len());
    }
}

#[::core::prelude::v1::test]
fn shared_help_menu_only_offers_the_guide_and_platform_settings() {
    for language in [Language::English, Language::SimplifiedChinese] {
        let mut build = menubar::RouteMenuBuild::default();
        build.push(help_menu_group(), language, |_, _, _| {});
        let expected = [
            language.text(TextKey::SettingsUiGuide),
            #[cfg(not(target_os = "macos"))]
            language.text(TextKey::ShellMenuSettings),
        ];
        let native: Vec<&str> = build.menus[0]
            .items
            .iter()
            .filter_map(|item| match item {
                MenuItem::Action { name, .. } => Some(name.as_ref()),
                _ => None,
            })
            .collect();
        let strip: Vec<&str> = build.strip[0]
            .rows
            .iter()
            .filter_map(|row| match row {
                menubar::StripRow::Item { label, enabled, .. } => {
                    assert!(enabled, "{label} should be available in installed builds");
                    Some(label.as_ref())
                }
                _ => None,
            })
            .collect();
        assert_eq!(native, expected);
        assert_eq!(strip, expected);
    }
}

/// Entering the Layout Inspector (or receiving a device selection while it is
/// open) fills an empty page with one live capture, so a connected device is
/// followed by content instead of empty panes; an existing frame and active
/// captures are never disturbed and the Refresh button remains the manual path.
#[::core::prelude::v1::test]
fn inspector_page_auto_captures_once_on_entry() {
    let source = crate::shell::SHELL_SOURCE;
    let navigate = source
        .split("fn navigate(")
        .nth(1)
        .expect("navigate")
        .split("fn entered_route(")
        .next()
        .expect("navigate body");
    assert!(navigate.contains("inspector.capture_if_idle(cx)"));
    let selection = source
        .split("event: &TargetSelectionChanged")
        .nth(1)
        .expect("target selection subscription")
        .split("event: &TargetListsChanged")
        .next()
        .expect("selection body");
    assert!(selection.contains("capture_if_idle(cx)"));
    let inspector = crate::inspector::INSPECTOR_SOURCE;
    assert!(inspector.contains("pub fn capture_if_idle("));
    assert!(inspector.contains("self.archive.is_some()"));
}

/// The app-drawn title bar carries the active destination's localized name in
/// the middle (Compose retitles its native window instead); narrower windows
/// fall back to the leading-name layout so the fixed target selectors cannot
/// overlap the label.
#[::core::prelude::v1::test]
fn titlebar_centres_active_page_name() {
    let source = crate::shell::SHELL_SOURCE;
    let titlebar = source
        .split("impl Render for Studio")
        .nth(1)
        .expect("Studio render");
    assert!(titlebar.contains("PAGE_TITLE_MIN_WIDTH"));
    assert!(titlebar.contains(".child(selected.label(language))"));
    assert!(titlebar.contains("justify_end()"));
    assert!(titlebar.contains("TITLEBAR_LEADING_INSET - TITLEBAR_TRAILING_INSET"));
}

#[::core::prelude::v1::test]
fn titlebar_uses_component_platform_controls_and_matching_window_options() {
    let source = crate::shell::SHELL_SOURCE;
    let render = source
        .split("impl Render for Studio")
        .nth(1)
        .expect("Studio render")
        .split("#[cfg(test)]")
        .next()
        .expect("render body");
    assert!(render.contains("TitleBar::new()"));
    assert!(render.contains(".child(titlebar)"));
    assert!(!render.contains("start_window_move()"));
    assert!(!render.contains("titlebar_double_click()"));
    assert!(include_str!("../main.rs").contains("..TitleBar::window_options()"));
    assert!(render.contains("if cfg!(target_os = \"macos\") { 78. } else { 16. }"));
}

#[::core::prelude::v1::test]
fn layout_inspector_export_requires_an_available_archive() {
    let language = Language::English;
    let mut signatures = Vec::new();
    for (busy, has_archive, enabled) in [
        (false, false, false),
        (false, true, true),
        (true, true, false),
        (false, true, false), // Display-only projection.
    ] {
        let groups = inspector_menu_groups(
            InspectorPanelVisibility {
                hierarchy: true,
                findings: true,
                details: true,
            },
            LayoutPreferences::default(),
            crate::inspector::InspectorMenuState {
                busy,
                has_archive,
                can_export_archive: enabled,
                ..Default::default()
            },
            &InspectorRecentHistory::default(),
            false,
            false,
            language,
        );
        let mut build = menubar::RouteMenuBuild::default();
        build.push(groups.into_iter().next().unwrap(), language, |_, _, _| {});
        let export = build.menus[0]
            .items
            .iter()
            .find_map(|item| match item {
                MenuItem::Submenu(menu)
                    if menu.name.as_ref() == language.text(TextKey::ShellMenuExport) =>
                {
                    Some(menu)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(export.disabled, !enabled);
        assert!(
            matches!(export.items.as_slice(), [MenuItem::Action { disabled, .. }] if *disabled == !enabled)
        );
        assert!(build.strip[0].rows.iter().any(|row| matches!(row,
                menubar::StripRow::Item { label, enabled: actual, .. }
                    if label.as_ref() == language.text(TextKey::ShellMenuExportArchive) && *actual == enabled
            )));
        signatures.push(build.signature);
    }
    assert_ne!(signatures[0], signatures[1]);
    assert_ne!(signatures[1], signatures[2]);
}

/// The Layout Inspector window menu mirrors Compose NativeViewerMenuBar:
/// File (Open/Import/Open Recent/Export), View (panes + display options) and
/// Tools (auto scan + tree navigation + hierarchy ids).
#[::core::prelude::v1::test]
fn layout_inspector_menus_mirror_compose() {
    let panels = InspectorPanelVisibility {
        hierarchy: true,
        findings: true,
        details: true,
    };
    let layout = LayoutPreferences::default();
    let state = crate::inspector::InspectorMenuState {
        busy: false,
        has_selection: false,
        has_archive: true,
        can_export_archive: true,
        auto_scan: false,
    };
    let groups = inspector_menu_groups(
        panels,
        layout,
        state,
        &InspectorRecentHistory::default(),
        false,
        false,
        Language::English,
    );
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].title(), TextKey::ShellMenuFile);
    assert_eq!(groups[1].title(), TextKey::ShellMenuView);
    assert_eq!(groups[2].title(), TextKey::ShellMenuTools);

    let mut build = menubar::RouteMenuBuild::default();
    for group in groups {
        build.push(group, Language::English, |_command, _window, _cx| {});
    }
    let file = &build.menus[0];
    assert!(matches!(file.items[0], MenuItem::Action { .. }));
    let submenus = file
        .items
        .iter()
        .filter(|item| matches!(item, MenuItem::Submenu(_)))
        .count();
    assert_eq!(submenus, 3, "Import, Open Recent and Export submenus");

    // Hide left panel is checked only while the pane is hidden, and the row
    // carries the real action so macOS shows Cmd+1.
    let MenuItem::Action {
        checked, action, ..
    } = &build.menus[1].items[0]
    else {
        panic!("expected the hierarchy pane row");
    };
    assert!(!checked);
    assert!(action.as_any().is::<ToggleInspectorHierarchy>());
    // Tree navigation stays disabled without a selection but still owns the
    // shortcut action that Cmd+S (arrow keys) resolve to.
    let MenuItem::Action {
        disabled, action, ..
    } = &build.menus[2].items[2]
    else {
        panic!("expected the previous node row");
    };
    assert!(disabled);
    assert!(action.as_any().is::<PreviousInspectorNode>());
}

/// Every screen owns its menu builder, so the strip follows the route
/// instead of publishing one application-wide skeleton.
#[::core::prelude::v1::test]
fn every_workspace_publishes_its_own_route_menus() {
    for (source, marker) in [
        (include_str!("../cpu/menu.rs"), "MenuHost for CpuWorkspace"),
        (include_str!("../trace.rs"), "MenuHost for TraceWorkspace"),
        (include_str!("../frame.rs"), "MenuHost for FrameWorkspace"),
        (
            include_str!("../benchmark.rs"),
            "MenuHost for BenchmarkWorkspace",
        ),
        (include_str!("../source.rs"), "MenuHost for SourceWorkspace"),
        (include_str!("../ai.rs"), "MenuHost for AiWorkspace"),
        (
            include_str!("../import/menus.rs"),
            "MenuHost for ImportWorkspace",
        ),
    ] {
        assert!(source.contains(marker), "missing route menus: {marker}");
    }
}

#[::core::prelude::v1::test]
fn trace_receives_shared_device_ticks_and_the_initial_device_list() {
    let source = crate::shell::SHELL_SOURCE;
    let wiring = source
        .split("let initial_target_lists = targets.read(cx).current_lists();")
        .nth(1)
        .unwrap()
        .split("subscriptions.push(cx.observe(&ai,")
        .next()
        .unwrap();
    assert!(wiring.contains("event: &TargetListsChanged"));
    assert!(wiring.contains("trace.apply_shared_target_devices(&event.devices, cx)"));
    assert!(wiring.contains("shared_process_package(&event.processes, selected_pid)"));
    assert!(wiring.contains("trace.set_capture_target_package(selected_package, cx)"));
    assert!(wiring.contains("if let Some(lists) = initial_target_lists"));
    assert!(wiring.contains("trace.apply_shared_target_devices(&lists.devices, cx)"));
    assert!(wiring.contains("shared_process_package(&lists.processes, selected_pid)"));
    // A live title-bar process change also seeds the capture package.
    assert!(source.contains("shared_process_package(&lists.processes, pid)"));
    assert!(source.contains("trace.set_capture_target_package(package, cx)"));
}

/// macOS shows the route menus in the native application menu bar; other
/// platforms fall back to the in-window strip. One build feeds both.
/// The collapsed rail only draws icons, so hovering one reveals the
/// destination title; the expanded rail keeps its visible labels.
#[::core::prelude::v1::test]
fn collapsed_navigation_reveals_destination_titles_as_tooltips() {
    let source = crate::shell::SHELL_SOURCE;
    assert!(source.contains("fn navigation_tooltip("));
    assert!(source.matches("navigation_tooltip(").count() >= 4);
    assert!(source.contains(".tooltip_placement(Placement::Right)"));
    assert!(source.contains("if collapsed {"));
}

/// The window menu follows JetBrains IDEA conventions for its commands.
#[::core::prelude::v1::test]
fn idea_window_shortcuts_are_bound() {
    let app = include_str!("../main.rs");
    for keystroke in [
        "secondary-e",
        "secondary-w",
        "secondary-f",
        "secondary-b",
        "secondary-shift-f12",
    ] {
        assert!(app.contains(keystroke), "missing IDEA binding: {keystroke}");
    }
    for action in [
        "RecentFilesActiveRoute",
        "CloseActiveRoute",
        "FocusActiveSearch",
        "GoToSourceActiveRoute",
        "ToggleAllInspectorPanes",
        "StartCaptureActiveRoute",
    ] {
        assert!(app.contains(action), "missing IDEA action: {action}");
    }
}

#[::core::prelude::v1::test]
fn the_route_menus_drive_native_and_fallback_bars() {
    let source = crate::shell::SHELL_SOURCE;
    assert!(source.contains("fn route_menu_build("));
    assert!(source.contains("fn refresh_route_menus("));
    assert!(source.contains("fn run_route_menu("));
    assert!(source.contains("menubar::install_native_menus"));
    assert!(source.contains("menubar::strip("));
    assert!(source.contains("RouteMenuAction"));
}
