const CPU_SOURCE: &str = concat!(
    include_str!("../cpu.rs"),
    "\n",
    include_str!("workspace.rs"),
    "\n",
    include_str!("interactions.rs"),
    "\n",
    include_str!("page_ui.rs"),
    "\n",
    include_str!("panels_ui.rs"),
    "\n",
    include_str!("charts_ui.rs"),
    "\n",
    include_str!("storage.rs"),
    "\n",
    include_str!("menu.rs"),
);

use super::{
    CALL_TREE_CATEGORY_SWATCH_MARGIN, CALL_TREE_CATEGORY_SWATCH_SIZE, CPU_MEDIA_TYPE, CaptureState,
    CpuError, CpuSourceClass, CpuSourceKind, FLAME_ROW_HEIGHT_PX, FirefoxChartCategory, IconName,
    Language, RecentCpu, activity_fill_edges, associate_cpu, call_tree_category_swatch,
    capture_button_state, capture_import_available, chart_tooltip_placement, check_cpu_binding,
    classify_cpu_source, cpu_artifact, cpu_snapshot_path, decompress_cpu_source,
    firefox_activity_style, firefox_chart_category, firefox_chart_color_values,
    firefox_chart_text_color, flame_box_rect, flame_selection_summary, load_cpu_import,
    load_cpu_snapshot, load_cpu_source, load_cpu_source_with, persist_cpu_snapshot, recent_cpu,
    resolve_simpleperf, timeline_query, timeline_sample_bar_width, validate_recent,
};
use aps_contracts::{ArtifactCompleteness, ProfilerSession, ProfilerSessionId, SourceDigest};
use aps_cpu::{
    ChartBlock, ChartBlockKind, ChartViewport, CpuSession, Direction, Query, TimelineSample,
    TimelineViewport, WeightType,
};
use aps_storage::{PageRequest, Storage};
use aps_ui_foundation::TextKey;
use gpui_kit::{Styled, px, rgb};
use std::{
    io::{Cursor, Write as _},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[test]
fn reopened_local_viewer_does_not_open_a_second_browser_tab() {
    let source = CPU_SOURCE;
    let open = source
        .split("fn open_firefox(")
        .nth(1)
        .unwrap()
        .split("pub(crate) fn selected_converter(")
        .next()
        .unwrap();
    let compare = open
        .find("this.local_viewer_url.as_deref() == Some(url.as_str())")
        .unwrap();
    let assign = open.find("this.local_viewer_url =").unwrap();
    let open_url = open.find("cx.open_url(&url)").unwrap();
    assert!(compare < open_url && open_url < assign);
    assert!(open.contains("if !already_open"));
}

#[::core::prelude::v1::test]
fn top_function_rows_use_dividers_instead_of_cards() {
    let source = CPU_SOURCE;
    let panel = source
        .split("fn top_functions_panel(")
        .nth(1)
        .unwrap()
        .split("fn table_value(")
        .next()
        .unwrap();
    let row = panel
        .split("(\"cpu-top-row\", index)")
        .nth(1)
        .unwrap()
        .split(".on_click(")
        .next()
        .unwrap();
    assert!(row.contains(".border_b_1()"));
    assert!(row.contains(".border_color(colors.border)"));
    assert!(!row.contains(".border_1()"));
    assert!(!row.contains(".rounded("));
}

#[::core::prelude::v1::test]
fn call_path_rows_use_one_compact_list_inside_function_details() {
    let source = CPU_SOURCE;
    let frame = source
        .split("fn details_frame(")
        .nth(1)
        .unwrap()
        .split("fn selected_path(")
        .next()
        .unwrap();
    let heading = frame
        .find("lang.text(TextKey::CpuDetailsCallPath)")
        .unwrap();
    let list = frame
        .find("let mut path_rows = div().flex().flex_col();")
        .unwrap();
    let row = frame.find("(\"cpu-details-path\", index)").unwrap();
    let append = frame.find("column = column.child(path_rows);").unwrap();
    assert!(heading < list && list < row && row < append);
}

#[::core::prelude::v1::test]
fn function_details_start_below_timeline_with_controls_in_analysis_column() {
    let source = CPU_SOURCE;
    let render = source
        .split("impl Render for CpuWorkspace {")
        .nth(1)
        .unwrap()
        .split("fn disassembly_panel(")
        .next()
        .unwrap();
    assert!(
        render.find("timeline_handle(self, &colors, cx)").unwrap()
            < render
                .find("content_and_details(self, &colors, width, cx)")
                .unwrap()
    );
    for control in ["tab_row(", "filter_toolbar(", "breadcrumb("] {
        assert!(!render.contains(control));
    }
    let analysis = source
        .split("fn analysis_content(")
        .nth(1)
        .unwrap()
        .split("fn tab_content(")
        .next()
        .unwrap();
    let content = analysis.find("tab_content(ws, colors, cx)").unwrap();
    for control in [
        "tab_row(ws, colors, cx)",
        "filter_toolbar(ws, colors, cx)",
        "breadcrumb(ws, colors, cx)",
    ] {
        assert!(analysis.find(control).unwrap() < content);
    }
    assert!(analysis.contains("if ws.tab.is_call_stack()"));
    let split = source
        .split("fn content_and_details(")
        .nth(1)
        .unwrap()
        .split("fn analysis_content(")
        .next()
        .unwrap();
    assert!(split.contains("analysis_content(ws, colors, cx)"));
    assert!(split.contains("if !ws.details_visible"));
    assert!(split.contains("if width < 1000.0"));
    assert!(split.contains("studio::metrics::NARROW_DETAILS_HEIGHT"));
    assert!(split.contains("studio::metrics::DETAILS_WIDTH"));
    assert_eq!(split.matches("details_pane(ws, colors, cx)").count(), 2);
}

#[::core::prelude::v1::test]
fn cpu_ai_action_lives_in_the_workspace_toolbar_not_the_analysis_tabs() {
    let source = CPU_SOURCE;
    let toolbar = source
        .split("fn workspace_toolbar(")
        .nth(1)
        .unwrap()
        .split("fn empty_state(")
        .next()
        .unwrap();
    let tabs = source
        .split("fn tab_row(")
        .nth(1)
        .unwrap()
        .split("fn selected_chart_block(")
        .next()
        .unwrap();
    assert!(toolbar.contains("cpu-run-ai"));
    assert!(!tabs.contains("cpu-run-ai"));
    assert!(toolbar.find(".child(ai)").unwrap() > toolbar.rfind("flex_1").unwrap());
    assert!(toolbar.contains("PrepareCurrentAi"));
    assert!(!toolbar.contains("studio.prepare_ai"));
    assert!(toolbar.contains("ws.catalog.is_some() && !ws.busy"));
}

#[::core::prelude::v1::test]
fn simpleperf_picker_is_only_reached_from_perf_data_import() {
    let source = CPU_SOURCE;
    let toolbar = source
        .split("fn workspace_toolbar(")
        .nth(1)
        .unwrap()
        .split("fn empty_state(")
        .next()
        .unwrap();
    let empty_state = source
        .split("fn empty_state(")
        .nth(1)
        .unwrap()
        .split("fn converter_caption(")
        .next()
        .unwrap();
    let tools = source.rsplit("fn cpu_tools_menu(").next().unwrap();
    assert!(!toolbar.contains("cpu-select-simpleperf"));
    assert!(!empty_state.contains("cpu-empty-select-simpleperf"));
    assert!(!tools.contains("CpuMenuCommand::SelectSimpleperf"));
    let import = source
        .split("fn pick_source(")
        .nth(1)
        .unwrap()
        .split("fn open_path(")
        .next()
        .unwrap();
    assert!(import.contains("class.kind == CpuSourceKind::PerfData"));
    assert!(import.contains("pick_converter_for_import"));
}

#[::core::prelude::v1::test]
fn cpu_comparison_imports_two_profiles_and_publishes_a_delta_table() {
    let source = CPU_SOURCE;
    assert!(source.contains("multiple: true"));
    assert!(source.contains("Select exactly two CPU profile files to compare"));
    assert!(source.contains("comparison_rows(&mut first.session, &mut second.session"));
    assert!(source.contains("CpuTab::Comparison"));
    assert!(source.contains("format_signed_i128"));
    assert!(source.contains("CpuComparisonDelta"));
}

#[::core::prelude::v1::test]
fn flame_selection_summary_follows_scrollable_function_details_not_chart() {
    let source = CPU_SOURCE;
    let chart = source
        .split("fn chart_panel(")
        .nth(1)
        .unwrap()
        .split("fn stack_panel(")
        .next()
        .unwrap();
    assert!(chart.contains("chart_scroll("));
    assert!(!chart.contains("selected_chart_block(ws)"));
    assert!(!chart.contains("flame_selection_summary"));
    let details = source
        .split("fn details_pane(")
        .nth(1)
        .unwrap()
        .split("fn flame_selection_summary(")
        .next()
        .unwrap();
    assert!(details.contains(".overflow_y_scroll()"));
    let frame = details.find("details_frame(ws, colors, cx)").unwrap();
    let flame_only = details.find(".when(ws.tab == CpuTab::FlameGraph").unwrap();
    let selection = details.find("selected_chart_block(ws)").unwrap();
    assert!(frame < flame_only && flame_only < selection);
    let summary = details
        .split(".id(\"cpu-flame-selection-summary\")")
        .nth(1)
        .unwrap();
    assert!(summary.contains(".min_w_0()"));
    assert!(summary.contains(".flex_shrink_0()"));
    assert!(summary.contains(".whitespace_normal()"));
    assert!(summary.contains("studio::selectable(flame_selection_summary("));
}

#[::core::prelude::v1::test]
fn flame_selection_summary_preserves_symbol_resource_and_localized_counts() {
    let mut block = ChartBlock {
        id: "selected-frame".into(),
        label: "android.view.ViewGroup.drawChild".into(),
        resource: "[JIT app cache]".into(),
        depth: 1,
        x: 0.,
        y: 18.,
        width: 100.,
        height: 18.,
        inclusive_weight: 9,
        self_weight: 2,
        sample_count: 9,
        kind: ChartBlockKind::Function,
        source_count: 1,
        first_timestamp_nanos: None,
        last_timestamp_nanos: None,
        thread_id: Some(42),
        event_type: Some("cpu-cycles".into()),
    };
    assert_eq!(
        flame_selection_summary(&block, Language::SimplifiedChinese),
        "android.view.ViewGroup.drawChild · [JIT app cache] · 包含 9 · 样本 9"
    );
    assert_eq!(
        flame_selection_summary(&block, Language::English),
        "android.view.ViewGroup.drawChild · [JIT app cache] · Inclusive 9 · Samples 9"
    );
    block.inclusive_weight = 1234;
    block.sample_count = 7;
    assert_eq!(
        flame_selection_summary(&block, Language::English),
        "android.view.ViewGroup.drawChild · [JIT app cache] · Inclusive 1234 · Samples 7"
    );
}

#[::core::prelude::v1::test]
fn captured_profile_requires_idle_import_and_shared_query() {
    for (busy, shared_busy, expected) in [
        (false, false, true),
        (true, false, false),
        (false, true, false),
        (true, true, false),
    ] {
        assert_eq!(capture_import_available(busy, shared_busy), expected);
    }
}

#[::core::prelude::v1::test]
fn cpu_capture_button_stops_and_analyzes_without_being_blocked_by_queries() {
    for workspace_busy in [false, true] {
        let (label, icon, enabled) = capture_button_state(false, None, false, workspace_busy);
        assert_eq!(label, TextKey::CaptureCpuCapture);
        assert!(matches!(icon, IconName::Play));
        assert_eq!(enabled, !workspace_busy);
        for can_stop in [false, true] {
            for state in [
                CaptureState::Recording,
                CaptureState::Pausing,
                CaptureState::Paused,
                CaptureState::Resuming,
            ] {
                let (label, icon, enabled) =
                    capture_button_state(true, Some(&state), can_stop, workspace_busy);
                assert_eq!(label, TextKey::CaptureStopAndAnalyze);
                assert!(matches!(icon, IconName::Square));
                assert_eq!(enabled, can_stop, "{state:?}");
            }
        }
        for state in [
            None,
            Some(CaptureState::Confirmed),
            Some(CaptureState::Rechecking),
            Some(CaptureState::Preparing),
            Some(CaptureState::Stopping),
            Some(CaptureState::Pulling),
            Some(CaptureState::Converting),
            Some(CaptureState::Complete),
            Some(CaptureState::Cancelled),
            Some(CaptureState::CancellationUnverified),
            Some(CaptureState::StopUnverified),
            Some(CaptureState::Failed),
        ] {
            let (label, _, enabled) =
                capture_button_state(true, state.as_ref(), true, workspace_busy);
            assert!(!enabled, "{state:?}");
            assert_eq!(label, TextKey::CaptureStopAndAnalyze);
        }
    }
    for language in [Language::English, Language::SimplifiedChinese] {
        for key in [
            TextKey::CaptureCpuCapture,
            TextKey::CaptureStopAndAnalyze,
            TextKey::CapturePaused,
            TextKey::CommonCancel,
        ] {
            assert!(!language.text(key).is_empty());
            assert!(key.parameters().is_empty());
        }
    }
}

#[::core::prelude::v1::test]
fn cpu_capture_button_precedes_ai_and_observes_the_shared_capture() {
    let source = CPU_SOURCE;
    let toolbar = source
        .split("fn workspace_toolbar(")
        .nth(1)
        .unwrap()
        .split("fn empty_state(")
        .next()
        .unwrap();
    assert!(toolbar.contains("capture.can_stop_capture()"));
    assert!(toolbar.contains("capture.can_cancel_capture()"));
    assert!(toolbar.contains("!capture.can_edit_configuration()"));
    let capture_button = toolbar.find("\"cpu-capture\"").unwrap();
    let cancel_button = toolbar.find("\"cpu-capture-cancel\"").unwrap();
    let ai_button = toolbar.find(".child(ai)").unwrap();
    assert!(capture_button < cancel_button && cancel_button < ai_button);
    assert!(toolbar[capture_button..cancel_button].contains(".when(capturing"));
    assert!(toolbar[capture_button..ai_button].contains(".on_click"));
    assert!(!toolbar[capture_button..ai_button].contains("\"cpu-close\""));
    assert!(source.contains("cx.observe(&capture, |_, _, cx| cx.notify())"));
    assert!(crate::shell::SHELL_SOURCE.contains("cpu.bind_capture(capture.clone(), cx)"));
}

#[::core::prelude::v1::test]
fn cpu_capture_controls_preserve_rendered_intent_and_capture_generation() {
    let source = CPU_SOURCE;
    let toolbar = source
        .split("fn workspace_toolbar(")
        .nth(1)
        .unwrap()
        .split("fn empty_state(")
        .next()
        .unwrap();
    assert!(toolbar.contains("capture.read(cx).generation()"));
    let sampling_branch = toolbar
        .split("if capturing {")
        .nth(1)
        .unwrap()
        .split("window.dispatch_action")
        .next()
        .unwrap();
    assert!(sampling_branch.contains("capture.stop_if_current(*generation, cx)"));
    assert!(!sampling_branch.contains("StartCaptureActiveRoute"));
    assert!(toolbar.contains("capture.cancel_if_current(*generation, cx)"));
    let capture_source = include_str!("../capture.rs");
    for (method, call) in [
        ("stop_if_current", "CaptureHandle::stop"),
        ("cancel_if_current", "self.cancel(cx)"),
    ] {
        let function = capture_source
            .split(&format!("pub(crate) fn {method}("))
            .nth(1)
            .unwrap()
            .split("\n    }")
            .next()
            .unwrap();
        assert!(function.contains("if self.generation == generation"));
        assert!(function.contains("self.busy"));
        assert!(function.contains(call));
        assert!(!function.contains("self.start_capture("));
    }
}

#[::core::prelude::v1::test]
fn captured_profile_keeps_expected_digest_gate_before_association_and_old_report_on_failure() {
    let source = CPU_SOURCE;
    let artifact_open = source
        .split("pub fn open_artifact(")
        .nth(1)
        .unwrap()
        .split("pub(crate) fn open_debug_source(")
        .next()
        .unwrap();
    assert!(artifact_open.contains("self.open_path(path, None, Some(digest), cx)"));
    let open = source
        .split("fn open_path(")
        .nth(1)
        .unwrap()
        .split("fn publish_open_result(")
        .next()
        .unwrap();
    assert!(open.contains("loaded.digest != expected"));
    assert!(open.contains("ProfilerCpuCapturedDigestChanged"));
    assert!(
        open.find("loaded.digest != expected").unwrap() < open.find("finish_cpu_open(").unwrap()
    );
    let publish = source
        .split("fn publish_open_result(")
        .nth(1)
        .unwrap()
        .split("pub fn open_home_recent(")
        .next()
        .unwrap();
    let failure = publish.split("Err(error) =>").nth(1).unwrap();
    assert!(failure.contains("self.error = Some(error)"));
    for report_field in [
        "self.session",
        "self.catalog",
        "self.association",
        "self.query",
    ] {
        assert!(!failure.contains(report_field));
    }
}

#[::core::prelude::v1::test]
fn simpleperf_resolution_rejects_invalid_explicit_paths_without_discovery_fallback() {
    let fixture = Fixture::new();
    for path in [
        PathBuf::from("relative/simpleperf"),
        fixture.root.join("missing-simpleperf"),
        fixture.root.clone(),
    ] {
        assert!(matches!(
            resolve_simpleperf(Some(&path)),
            Err(CpuError::Diagnostic(message))
                if message == "Selected simpleperf must be an executable file picked by absolute path"
        ));
    }
}

#[cfg(unix)]
#[::core::prelude::v1::test]
fn simpleperf_resolution_only_checks_the_selected_executable_without_running_it() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    let path = fixture.root.join("selected simpleperf");
    std::fs::write(&path, b"not an executable image").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(resolve_simpleperf(Some(&path)).is_err());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(resolve_simpleperf(Some(&path)).unwrap(), path);
}

#[::core::prelude::v1::test]
fn import_timing_excludes_picker_and_includes_the_initial_shared_query() {
    let source = CPU_SOURCE;
    let picker = source
        .split("fn pick_source(")
        .nth(1)
        .unwrap()
        .split("fn open_path(")
        .next()
        .unwrap();
    assert!(!picker.contains("Instant::now"));
    let open = source
        .split("fn open_path(")
        .nth(1)
        .unwrap()
        .split("fn publish_open_result(")
        .next()
        .unwrap();
    assert!(
        open.find("expected.is_none().then(Instant::now)").unwrap()
            < open.find("classify_cpu_source(&path)").unwrap()
    );
    assert!(open.contains("this.publish_open_result(result, started, cx)"));
    let recent = source
        .split("fn open_recent(")
        .nth(1)
        .unwrap()
        .split("fn refresh_recent(")
        .next()
        .unwrap();
    assert!(recent.contains("let started = Instant::now()"));
    assert!(recent.contains("this.publish_open_result(result, Some(started), cx)"));
    let shared = source
        .split("fn refresh_shared(")
        .nth(1)
        .unwrap()
        .split("fn reload(")
        .next()
        .unwrap();
    assert!(
        shared
            .find("if this.shared_generation != generation")
            .unwrap()
            < shared
                .find("this.import_timing = ImportTiming::completed(started)")
                .unwrap()
    );
    assert!(
        shared.find("this.overview_top = Some(top)").unwrap()
            < shared
                .find("this.import_timing = ImportTiming::completed(started)")
                .unwrap()
    );
    assert!(shared.contains("this.pending_import_started == Some(started)"));
    let status = source
        .split("fn disclaimer(")
        .nth(1)
        .unwrap()
        .split("fn source_start(")
        .next()
        .unwrap();
    assert!(status.contains("ws.import_timing"));
    assert!(status.contains(".text(ws.language)"));
    assert!(status.contains(".overflow_x_scroll()"));
    assert!(status.contains("studio::selectable(text)"));
}

#[::core::prelude::v1::test]
fn import_failures_keep_previous_timing_but_close_and_successful_replacement_clear_it() {
    let source = CPU_SOURCE;
    let publish = source
        .split("fn publish_open_result(")
        .nth(1)
        .unwrap()
        .split("pub fn open_home_recent(")
        .next()
        .unwrap();
    let success = publish.split("Ok((session").nth(1).unwrap();
    assert!(success.contains("self.import_timing.clear()"));
    assert!(success.contains("self.pending_import_started = started"));
    let failure = publish.split("Err(error) =>").nth(1).unwrap();
    assert!(!failure.contains("import_timing"));
    let close = source
        .split("fn close(")
        .nth(1)
        .unwrap()
        .split("fn copy_csv(")
        .next()
        .unwrap();
    assert!(close.contains("self.import_timing.clear()"));
    assert!(close.contains("self.pending_import_started = None"));
}

struct Fixture {
    root: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "aps-cpu-import-metadata-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        Self { root }
    }
    fn database(&self) -> PathBuf {
        self.root
            .join("metadata")
            .join(aps_storage::DATABASE_FILE_NAME)
    }
    fn profile(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        std::fs::write(&path, b"SIMPLEPERF\x01\x00\x00\x00\x00\x00").unwrap();
        path
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn imported(fixture: &Fixture, profile: &Path) -> RecentCpu {
    let loaded = load_cpu_source(profile, None, || false).unwrap();
    let binding =
        associate_cpu(&fixture.database(), loaded.digest, loaded.byte_length, None).unwrap();
    let mut page = recent_cpu(&fixture.database(), 0).unwrap();
    assert_eq!(page.rows.len(), 1);
    let recent = page.rows.remove(0);
    assert_eq!(recent.binding, binding);
    recent
}

#[test]
fn explicit_recent_refresh_of_missing_database_does_not_create_it() {
    let fixture = Fixture::new();
    let page = recent_cpu(&fixture.database(), 0).unwrap();
    assert_eq!(
        (page.rows.len(), page.scanned_sessions, page.total_sessions),
        (0, 0, 0)
    );
    assert!(!fixture.database().exists());
    assert!(!fixture.database().parent().unwrap().exists());
}
#[test]
fn cpu_import_stores_immutable_metadata_without_source_path_or_content_copy() {
    let fixture = Fixture::new();
    let profile = fixture.profile("sensitive-project-source-profile.protobuf");
    let recent = imported(&fixture, &profile);
    let storage = Storage::open(fixture.database()).unwrap();
    let stored = storage.artifact(&recent.artifact_id).unwrap().unwrap();
    assert_eq!(stored.media_type, CPU_MEDIA_TYPE);
    assert_eq!(
        stored.byte_length,
        std::fs::metadata(&profile).unwrap().len()
    );
    let document = format!("{:?}", stored.metadata);
    assert!(!document.contains("sensitive-project-source-profile"));
    assert!(!document.contains(&profile.display().to_string()));
    let session = storage
        .session(&recent.binding.session_id)
        .unwrap()
        .unwrap();
    assert!(!session.label.contains("sensitive-project-source-profile"));
    assert_eq!(session.artifact_ids, [recent.artifact_id]);
    assert_eq!(std::fs::read_dir(&fixture.root).unwrap().count(), 2);
}
#[test]
fn reopen_reselects_identical_content_at_new_path_and_advances_generation() {
    let fixture = Fixture::new();
    let original = fixture.profile("original.protobuf");
    let recent = imported(&fixture, &original);
    let moved = fixture.root.join("moved.protobuf");
    std::fs::rename(&original, &moved).unwrap();
    validate_recent(&fixture.database(), &recent).unwrap();
    let loaded = load_cpu_source(&moved, Some(&recent), || false).unwrap();
    let binding = associate_cpu(
        &fixture.database(),
        loaded.digest,
        loaded.byte_length,
        Some(&recent),
    )
    .unwrap();
    assert_eq!(binding.generation, recent.binding.generation + 1);
    assert_eq!(binding.source_digest, recent.binding.source_digest);
    assert!(validate_recent(&fixture.database(), &recent).is_err());
    let storage = Storage::open(fixture.database()).unwrap();
    assert_eq!(
        storage
            .list_artifacts(PageRequest::default())
            .unwrap()
            .total,
        1
    );
    assert_eq!(
        storage.list_sessions(PageRequest::default()).unwrap().total,
        1
    );
}
#[test]
fn saved_cpu_snapshot_reopens_after_source_is_removed() {
    let fixture = Fixture::new();
    let profile = fixture.profile("original.protobuf");
    let recent = imported(&fixture, &profile);
    let loaded = load_cpu_source(&profile, None, || false).unwrap();
    let snapshot_root = fixture.root.join("cpu-artifacts");
    persist_cpu_snapshot(
        &snapshot_root,
        &loaded.path,
        loaded.digest,
        loaded.byte_length,
    )
    .unwrap();
    std::fs::remove_file(&profile).unwrap();

    let reopened = load_cpu_snapshot(&snapshot_root, &recent, || false).unwrap();
    assert_eq!(reopened.digest, recent.binding.source_digest);
    assert_eq!(reopened.byte_length, recent.byte_length);
    assert_eq!(reopened.session.summary(), loaded.session.summary());
    assert!(
        reopened
            .display_label
            .starts_with("Rust-owned CPU snapshot")
    );
}
#[test]
fn tampered_cpu_snapshot_fails_closed() {
    let fixture = Fixture::new();
    let profile = fixture.profile("original.protobuf");
    let recent = imported(&fixture, &profile);
    let loaded = load_cpu_source(&profile, None, || false).unwrap();
    let snapshot_root = fixture.root.join("cpu-artifacts");
    let snapshot = persist_cpu_snapshot(
        &snapshot_root,
        &loaded.path,
        loaded.digest,
        loaded.byte_length,
    )
    .unwrap();
    std::fs::write(snapshot, b"tampered").unwrap();

    assert!(load_cpu_snapshot(&snapshot_root, &recent, || false).is_err());
}
#[test]
fn different_reselected_source_fails_before_parser_and_saved_metadata_stays_unchanged() {
    let fixture = Fixture::new();
    let profile = fixture.profile("profile.protobuf");
    let recent = imported(&fixture, &profile);
    let wrong = fixture.root.join("wrong.protobuf");
    std::fs::write(&wrong, b"other bytes").unwrap();
    let result = load_cpu_source_with(
        &wrong,
        Some(&recent),
        || false,
        || panic!("mismatch must fail before parsing"),
    );
    assert!(result.is_err());
    validate_recent(&fixture.database(), &recent).unwrap();
    let storage = Storage::open(fixture.database()).unwrap();
    assert_eq!(
        storage
            .session(&recent.binding.session_id)
            .unwrap()
            .unwrap()
            .generation,
        recent.binding.generation
    );
}
#[test]
fn mutation_between_pre_hash_and_post_hash_rejects_durable_identity() {
    let fixture = Fixture::new();
    let profile = fixture.profile("changing.protobuf");
    let result = load_cpu_source_with(
        &profile,
        None,
        || false,
        || {
            let parsed = aps_cpu::CpuSession::open(&profile)?;
            std::fs::write(&profile, b"SIMPLEPERF\x01\x00\x01\x00\x00\x00").unwrap();
            Ok(parsed)
        },
    );
    assert!(matches!(result, Err(message) if message.contains("changed across hashing/parsing")));
    assert!(!fixture.database().exists());
}
#[test]
fn close_flag_is_observed_before_parse_and_after_parse() {
    let fixture = Fixture::new();
    let profile = fixture.profile("profile.protobuf");
    assert!(
        load_cpu_source_with(
            &profile,
            None,
            || true,
            || panic!("cancelled parse must not start")
        )
        .is_err()
    );
    let closed = std::cell::Cell::new(false);
    let result = load_cpu_source_with(
        &profile,
        None,
        || closed.get(),
        || {
            let parsed = aps_cpu::CpuSession::open(&profile)?;
            closed.set(true);
            Ok(parsed)
        },
    );
    assert!(matches!(result, Err(message) if message.contains("closed")));
}
#[test]
fn database_failure_is_separate_from_successful_local_decode() {
    let fixture = Fixture::new();
    let profile = fixture.profile("profile.protobuf");
    let loaded = load_cpu_source(&profile, None, || false).unwrap();
    assert_eq!(loaded.session.summary().sample_count, 0);
    let database = fixture.database();
    std::fs::create_dir_all(database.parent().unwrap()).unwrap();
    std::fs::write(&database, b"foreign database bytes to preserve").unwrap();
    let association = associate_cpu(&database, loaded.digest, loaded.byte_length, None);
    assert!(association.is_err());
    assert_eq!(loaded.session.summary().sample_count, 0);
    assert_eq!(
        std::fs::read(database).unwrap(),
        b"foreign database bytes to preserve"
    );
}
#[test]
fn query_binding_invalidates_when_another_open_advances_saved_generation() {
    let fixture = Fixture::new();
    let profile = fixture.profile("profile.protobuf");
    let recent = imported(&fixture, &profile);
    assert!(
        check_cpu_binding(Some(&fixture.database()), Some(recent.binding.clone()))
            .unwrap()
            .is_ok()
    );
    let newer = associate_cpu(
        &fixture.database(),
        recent.binding.source_digest,
        recent.byte_length,
        None,
    )
    .unwrap();
    assert_eq!(newer.generation, recent.binding.generation + 1);
    assert!(
        check_cpu_binding(Some(&fixture.database()), Some(recent.binding))
            .unwrap()
            .is_err()
    );
    assert!(check_cpu_binding(None, None).is_none());
}
#[test]
fn deleted_or_stale_recent_session_cannot_silently_recreate_saved_association() {
    let fixture = Fixture::new();
    let profile = fixture.profile("profile.protobuf");
    let recent = imported(&fixture, &profile);
    Storage::open(fixture.database())
        .unwrap()
        .delete_session_metadata(&recent.binding.session_id, recent.binding.generation)
        .unwrap();
    assert!(validate_recent(&fixture.database(), &recent).is_err());
    assert!(
        associate_cpu(
            &fixture.database(),
            recent.binding.source_digest,
            recent.byte_length,
            Some(&recent)
        )
        .is_err()
    );
    assert_eq!(
        std::fs::read(&profile).unwrap(),
        b"SIMPLEPERF\x01\x00\x00\x00\x00\x00"
    );
}
#[test]
fn recent_pages_are_bounded_over_shared_session_catalog_without_importing_sources() {
    let fixture = Fixture::new();
    let profile = fixture.profile("profile.protobuf");
    let recent = imported(&fixture, &profile);
    let mut storage = Storage::open(fixture.database()).unwrap();
    for index in 0..24 {
        storage
            .create_session(
                &ProfilerSession::new(ProfilerSessionId::new(format!("other:{index:02}")).unwrap()),
                "Other profiler",
                i64::MAX as u64 - 100 + index,
            )
            .unwrap();
    }
    std::fs::remove_file(profile).unwrap();
    let first = recent_cpu(&fixture.database(), 0).unwrap();
    assert_eq!(
        (
            first.scanned_sessions,
            first.total_sessions,
            first.rows.len()
        ),
        (20, 25, 0)
    );
    let second = recent_cpu(&fixture.database(), 20).unwrap();
    assert_eq!(
        (
            second.scanned_sessions,
            second.total_sessions,
            second.rows.len()
        ),
        (5, 25, 1)
    );
    assert_eq!(second.rows[0].binding, recent.binding);
}
#[test]
fn provenance_and_completeness_do_not_invent_device_or_capture_claims() {
    let digest = SourceDigest::hash_reader(b"test artifact".as_slice(), 100).unwrap();
    let artifact = cpu_artifact(digest, 13).unwrap();
    assert!(artifact.device.is_none());
    assert!(artifact.process.is_none());
    assert!(artifact.provenance.producer.starts_with("Unknown producer"));
    assert_eq!(artifact.provenance.steps[0].input_digest, Some(digest));
    assert_eq!(artifact.provenance.steps[0].output_digest, digest);
    assert!(matches!(
        artifact.completeness,
        ArtifactCompleteness::Unknown { .. }
    ));
    artifact.validate().unwrap();
}
#[test]
fn relative_source_and_wrong_metadata_filename_are_rejected_without_persistence() {
    let fixture = Fixture::new();
    assert!(load_cpu_source(Path::new("relative.protobuf"), None, || false).is_err());
    let digest = SourceDigest::hash_reader(b"test".as_slice(), 10).unwrap();
    let wrong = fixture.root.join("legacy.sqlite3");
    assert!(associate_cpu(&wrong, digest, 4, None).is_err());
    assert!(!wrong.exists());
}
/// Minimal SIMPLEPERF stream the engine accepts (magic + one record word),
/// enough to prove the decompressed payload is what the import parses.
const MINIMAL_SIMPLEPERF: &[u8] = b"SIMPLEPERF\x01\x00\x00\x00\x00\x00";
fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}
fn gzip_source(fixture: &Fixture, name: &str, payload: &[u8]) -> PathBuf {
    let path = fixture.root.join(name);
    std::fs::write(&path, gzip(payload)).unwrap();
    path
}
/// Minimal Firefox / Gecko v24 profile: one thread, two samples, one real
/// stack plus one stack-less sample.
fn gecko_profile() -> Vec<u8> {
    br#"{"meta":{"interval":1,"product":"Android Performance Studio","version":24},"libs":[],"threads":[{"tid":11,"pid":11,"name":"main","markers":{},"samples":{"schema":{"stack":0,"time":1,"responsiveness":2},"data":[[1,1.5,0],[null,2.5,0]]},"frameTable":{"schema":{"location":0,"category":1},"data":[[0,2],[1,2]]},"stackTable":{"schema":{"prefix":0,"frame":1},"data":[[null,0],[0,1]]},"stringTable":["root (in /lib/liba.so)","leaf (in /lib/liba.so)"]}],"processes":[],"pausedRanges":[]}"#.to_vec()
}
#[test]
fn gecko_json_profiles_are_classified_and_imported() {
    let fixture = Fixture::new();
    let document = gecko_profile();
    let plain = fixture.root.join("perf_data.json");
    std::fs::write(&plain, &document).unwrap();
    assert_eq!(
        classify_cpu_source(&plain).unwrap(),
        CpuSourceClass::plain(CpuSourceKind::GeckoProfile)
    );
    let snapshot_root = fixture.root.join("cpu-artifacts");
    let loaded = load_cpu_import(
        &plain,
        CpuSourceClass::plain(CpuSourceKind::GeckoProfile),
        None,
        None,
        Some(&snapshot_root),
        || false,
    )
    .unwrap();
    assert_eq!(loaded.byte_length, document.len() as u64);
    assert!(loaded.display_label.ends_with("(Gecko profile JSON)"));
    assert_eq!(loaded.session.summary().sample_count, 2);
    assert_eq!(loaded.session.summary().thread_count, 1);
    assert_eq!(loaded.session.threads().len(), 1);
    assert_eq!(loaded.session.events(), ["samples"]);
    // Non-Gecko JSON stays an unclassified payload instead of a parse error.
    let other = fixture.root.join("other.json");
    std::fs::write(&other, br#"{"cells":[1,2,3]}"#).unwrap();
    assert_eq!(
        classify_cpu_source(&other).unwrap(),
        CpuSourceClass::plain(CpuSourceKind::Unknown)
    );
}
#[test]
fn gzip_wrapped_gecko_profiles_import_and_reopen() {
    let fixture = Fixture::new();
    let document = gecko_profile();
    let archive = gzip_source(&fixture, "perf_data.json.gz", &document);
    let class = classify_cpu_source(&archive).unwrap();
    assert_eq!(class, CpuSourceClass::gzip(CpuSourceKind::GeckoProfile));
    let snapshot_root = fixture.root.join("cpu-artifacts");
    let loaded =
        load_cpu_import(&archive, class, None, None, Some(&snapshot_root), || false).unwrap();
    assert_eq!(
        loaded.digest,
        SourceDigest::hash_reader(Cursor::new(&document), 1024).unwrap()
    );
    assert_eq!(loaded.byte_length, document.len() as u64);
    assert!(
        loaded
            .display_label
            .starts_with("perf_data.json.gz (gzip) -> Gecko profile JSON")
    );
    let snapshot = cpu_snapshot_path(&snapshot_root, loaded.digest).unwrap();
    assert_eq!(std::fs::read(&snapshot).unwrap(), document);
    // The persisted snapshot is re-opened through the same Gecko reader.
    let binding =
        associate_cpu(&fixture.database(), loaded.digest, loaded.byte_length, None).unwrap();
    let mut page = recent_cpu(&fixture.database(), 0).unwrap();
    let recent = page.rows.remove(0);
    assert_eq!(recent.binding, binding);
    let reopened = load_cpu_import(
        &archive,
        class,
        None,
        Some(&recent),
        Some(&snapshot_root),
        || false,
    )
    .unwrap();
    assert_eq!(reopened.digest, loaded.digest);
    let snapshot_session = load_cpu_snapshot(&snapshot_root, &recent, || false).unwrap();
    assert_eq!(snapshot_session.session.summary().sample_count, 2);
}
#[test]
fn cpu_sources_are_classified_by_content_not_by_name() {
    let fixture = Fixture::new();
    let plain: [(&[u8], CpuSourceKind); 6] = [
        (b"PERFILE2\x00\x01", CpuSourceKind::PerfData),
        (b"2ELIFREP\x00\x01", CpuSourceKind::PerfData),
        (b"PERFFILE\x00\x01", CpuSourceKind::PerfData),
        (b"SIMPLEPERF\x01\x00", CpuSourceKind::Simpleperf),
        (b"PK\x03\x04payload", CpuSourceKind::ZipArchive),
        (b"<!DOCTYPE html>", CpuSourceKind::Unknown),
    ];
    for (index, (bytes, expected)) in plain.into_iter().enumerate() {
        let path = fixture.root.join(format!("source-{index}"));
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(
            classify_cpu_source(&path).unwrap(),
            CpuSourceClass::plain(expected),
            "case {index} starting with {bytes:?}"
        );
    }
    let empty = fixture.root.join("empty");
    std::fs::write(&empty, b"").unwrap();
    assert_eq!(
        classify_cpu_source(&empty).unwrap(),
        CpuSourceClass::plain(CpuSourceKind::Unknown)
    );
    // A gzip wrapper is classified by what it transports, not by its name.
    let wrapped: [(&[u8], CpuSourceKind); 3] = [
        (b"PERFILE2\x00\x01", CpuSourceKind::PerfData),
        (b"SIMPLEPERF\x01\x00", CpuSourceKind::Simpleperf),
        (b"<!DOCTYPE html>", CpuSourceKind::Unknown),
    ];
    for (index, (payload, expected)) in wrapped.into_iter().enumerate() {
        let path = fixture.root.join(format!("wrapped-{index}.gz"));
        std::fs::write(&path, gzip(payload)).unwrap();
        assert_eq!(
            classify_cpu_source(&path).unwrap(),
            CpuSourceClass::gzip(expected),
            "wrapped case {index} containing {payload:?}"
        );
    }
}
#[test]
fn only_parseable_cpu_sources_skip_the_rejection_message() {
    for kind in [
        CpuSourceKind::PerfData,
        CpuSourceKind::Simpleperf,
        CpuSourceKind::GeckoProfile,
    ] {
        assert!(CpuSourceClass::plain(kind).rejection().is_none());
        assert!(CpuSourceClass::gzip(kind).rejection().is_none());
    }
    for kind in [CpuSourceKind::ZipArchive, CpuSourceKind::Unknown] {
        assert!(
            matches!(
                CpuSourceClass::plain(kind).rejection(),
                Some(CpuError::Local(_))
            ),
            "{kind:?} must carry an application resource key"
        );
    }
    // A gzip wrapper around anything else is still not a CPU profile.
    assert!(matches!(
        CpuSourceClass::gzip(CpuSourceKind::Unknown).rejection(),
        Some(CpuError::Local(TextKey::ProfilerCpuSourceUnknownFormat))
    ));
}
#[test]
fn gzip_wrapped_simpleperf_imports_the_decompressed_profile() {
    let fixture = Fixture::new();
    let archive = gzip_source(&fixture, "cpu-profile.trace.gz", MINIMAL_SIMPLEPERF);
    let class = classify_cpu_source(&archive).unwrap();
    assert_eq!(class, CpuSourceClass::gzip(CpuSourceKind::Simpleperf));
    let snapshot_root = fixture.root.join("cpu-artifacts");
    let loaded =
        load_cpu_import(&archive, class, None, None, Some(&snapshot_root), || false).unwrap();
    // The durable identity is the profile inside the archive: re-picking the
    // archive and importing the extracted file both resolve to these bytes.
    assert_eq!(
        loaded.digest,
        SourceDigest::hash_reader(Cursor::new(MINIMAL_SIMPLEPERF), 1024).unwrap()
    );
    assert_eq!(loaded.byte_length, MINIMAL_SIMPLEPERF.len() as u64);
    assert!(
        loaded
            .display_label
            .starts_with("cpu-profile.trace.gz (gzip)")
    );
    let snapshot = cpu_snapshot_path(&snapshot_root, loaded.digest).unwrap();
    assert_eq!(std::fs::read(&snapshot).unwrap(), MINIMAL_SIMPLEPERF);

    let binding =
        associate_cpu(&fixture.database(), loaded.digest, loaded.byte_length, None).unwrap();
    let mut page = recent_cpu(&fixture.database(), 0).unwrap();
    let recent = page.rows.remove(0);
    assert_eq!(recent.binding, binding);
    let reopened = load_cpu_import(
        &archive,
        class,
        None,
        Some(&recent),
        Some(&snapshot_root),
        || false,
    )
    .unwrap();
    assert_eq!(reopened.digest, loaded.digest);
    assert_eq!(reopened.byte_length, loaded.byte_length);
}
#[cfg(unix)]
fn fake_simpleperf(fixture: &Fixture) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = fixture.root.join("fake-simpleperf.sh");
    std::fs::write(
            &path,
            "#!/bin/sh\nout=\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = \"-o\" ]; then out=\"$2\"; fi\n  shift\ndone\nprintf 'SIMPLEPERF' > \"$out\"\nprintf '\\001\\000\\000\\000\\000\\000' >> \"$out\"\n",
        )
        .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}
#[cfg(unix)]
#[test]
fn gzip_wrapped_perf_data_converts_through_the_resolved_host_simpleperf() {
    let fixture = Fixture::new();
    let converter = fake_simpleperf(&fixture);
    let snapshot_root = fixture.root.join("cpu-artifacts");
    let archive = gzip_source(
        &fixture,
        "capture.perf.data.gz",
        b"PERFILE2\x00\x01\x00\x00\x00\x00\x00\x00",
    );
    let class = classify_cpu_source(&archive).unwrap();
    assert_eq!(class, CpuSourceClass::gzip(CpuSourceKind::PerfData));
    let loaded = load_cpu_import(
        &archive,
        class,
        Some(&converter),
        None,
        Some(&snapshot_root),
        || false,
    )
    .unwrap();
    // The durable identity is the converted SIMPLEPERF stream, exactly as a
    // plain perf.data pick would produce it.
    assert_eq!(
        loaded.digest,
        SourceDigest::hash_reader(Cursor::new(MINIMAL_SIMPLEPERF), 1024).unwrap()
    );
    assert_eq!(loaded.byte_length, MINIMAL_SIMPLEPERF.len() as u64);
    assert!(
        loaded
            .display_label
            .starts_with("capture.perf.data.gz (gzip) -> SIMPLEPERF protobuf via")
    );
}
#[test]
fn corrupt_gzip_wrappers_are_reported_as_decompression_failures() {
    let fixture = Fixture::new();
    let path = fixture.root.join("corrupt.gz");
    std::fs::write(&path, [0x1f, 0x8b, 0x08, 0x00, 0x00]).unwrap();
    assert!(matches!(
        classify_cpu_source(&path),
        Err(CpuError::Local(
            TextKey::ProfilerCpuSourceGzipDecompressionFailed
        ))
    ));
    let root = fixture.root.join("cpu-artifacts");
    assert!(matches!(
        decompress_cpu_source(&path, &root, 1024, || false),
        Err(CpuError::Local(
            TextKey::ProfilerCpuSourceGzipDecompressionFailed
        ))
    ));
}
#[test]
fn decompression_is_bounded_and_cancellable() {
    let fixture = Fixture::new();
    let archive = gzip_source(&fixture, "large.gz", &[0u8; 4096]);
    let root = fixture.root.join("cpu-artifacts");
    assert!(matches!(
        decompress_cpu_source(&archive, &root, 1024, || false),
        Err(CpuError::Local(TextKey::ProfilerCpuSourceGzipTooLarge))
    ));
    assert!(matches!(
        decompress_cpu_source(&archive, &root, 8192, || true),
        Err(CpuError::Local(TextKey::ProfilerCpuImportClosed))
    ));
}
#[test]
fn chart_tooltip_placement_flips_to_the_visible_side() {
    let size = (280.0, 120.0);
    let viewport = (800.0, 600.0);
    // Room on the right and below: the preferred side keeps the pointer clear.
    assert_eq!(
        chart_tooltip_placement((100.0, 100.0), size, viewport),
        (112.0, 112.0)
    );
    // Near the right edge the card flips to the left of the pointer.
    assert_eq!(
        chart_tooltip_placement((700.0, 100.0), size, viewport),
        (112.0, 700.0 - 12.0 - 280.0)
    );
    // Near the bottom edge the card flips above the pointer.
    assert_eq!(
        chart_tooltip_placement((100.0, 550.0), size, viewport),
        (550.0 - 12.0 - 120.0, 112.0)
    );
    // A viewport that cannot fit either side clamps the card inside it.
    assert_eq!(
        chart_tooltip_placement((50.0, 50.0), size, (300.0, 200.0)),
        (62.0, 14.0)
    );
}
#[test]
fn follow_tooltip_uses_the_chart_viewport_not_the_content_width() {
    let source = CPU_SOURCE;
    assert!(source.contains("fn chart_tooltip_placement("));
    assert!(source.contains("fn chart_viewport_size("));
    assert!(source.contains(".track_scroll(&ws.chart_scroll)"));
    assert!(source.contains("chart_tooltip(ws, block, colors, ws.chart_hover_position, viewport)"));
}

#[test]
fn chart_reload_resets_shared_scroll_before_first_stack_projection() {
    let source = CPU_SOURCE;
    let reload = source
        .split("fn reload(")
        .nth(1)
        .unwrap()
        .split("fn cycle_tab(")
        .next()
        .unwrap();
    let reset = reload
        .find("self.chart_scroll.set_offset(point(px(0.), px(0.)));")
        .expect("chart reload must reset the shared scroll offset in place");
    let tab_guard = reload
        .find("matches!(tab, CpuTab::FlameGraph | CpuTab::StackChart)")
        .expect("the reset must cover both chart tabs");
    assert!(tab_guard < reset);
    assert!(reload.contains("self.chart = None;"));
}

#[test]
fn chart_loading_keeps_the_scroll_element_mounted() {
    let source = CPU_SOURCE;
    let chart = source
        .split("fn chart_panel(")
        .nth(1)
        .unwrap()
        .split("fn stack_panel(")
        .next()
        .unwrap();
    assert!(chart.contains("chart_scroll("));
    assert!(!chart.contains("return panel_message(ws, colors"));
    let scroll = source
        .split("fn chart_scroll(")
        .nth(1)
        .unwrap()
        .split("/// Official Firefox Profiler foreground")
        .next()
        .unwrap();
    assert!(scroll.contains("frame: Option<ChartFrame>"));
    assert!(scroll.contains("let content = match frame"));
    assert!(scroll.contains(".id(\"cpu-chart\")"));
    assert!(scroll.contains(".child(content)"));
    assert!(scroll.contains("scroller.prepaint_as_root("));
    assert!(scroll.contains("chart_content_size(bounds.size, frame.height_px)"));
    assert!(scroll.contains("std::mem::take(&mut ws.chart_reset_scroll)"));
    assert!(scroll.contains("mode == ChartMode::Flame || !frame.blocks.is_empty()"));
    let canvas = source
        .split("fn chart_canvas(")
        .nth(1)
        .unwrap()
        .split("fn sample_range_fractions(")
        .next()
        .unwrap();
    assert!(!canvas.contains("chart_viewport_size("));
    assert!(!canvas.contains("scroll_to_bottom("));
}

#[test]
fn chart_initial_layout_uses_current_viewport_for_both_modes() {
    use super::{ChartMode, chart_content_size, chart_initial_offset};
    use gpui_kit::{point, size};

    for (width, height) in [(360., 240.), (1000., 500.), (1280., 720.)] {
        let viewport = size(px(width), px(height));
        for graph_height in [48., 1024.] {
            let content = chart_content_size(viewport, graph_height);
            assert_eq!(content.width, viewport.width);
            assert_eq!(content.height, px(height.max(graph_height)));
            let flame = chart_initial_offset(ChartMode::Flame, content, viewport);
            assert_eq!(content.height + flame.y, viewport.height);
            assert_eq!(
                chart_initial_offset(ChartMode::Stack, content, viewport),
                point(px(0.), px(0.))
            );
        }
    }
}

#[test]
fn chart_scroll_initialization_is_once_per_projection_not_per_render() {
    let source = CPU_SOURCE;
    let reload = source
        .split("fn reload(")
        .nth(1)
        .unwrap()
        .split("fn resolve_pending_focus(")
        .next()
        .unwrap();
    assert!(reload.contains("self.chart_reset_scroll = matches!"));
    assert!(!reload.contains("scroll_to_bottom("));
    let scroll = source
        .split("fn chart_scroll(")
        .nth(1)
        .unwrap()
        .split("fn chart_content_size(")
        .next()
        .unwrap();
    let once = scroll
        .find("std::mem::take(&mut ws.chart_reset_scroll)")
        .unwrap();
    let reset = scroll.find("ws.chart_scroll.set_offset(").unwrap();
    assert!(once < reset);
}

#[test]
fn flame_text_uses_the_official_category_foreground() {
    assert_eq!(
        firefox_chart_text_color(false, "leaf", "/lib/a.so", true),
        rgb(0x000000)
    );
    assert_eq!(
        firefox_chart_text_color(true, "leaf", "/lib/a.so", true),
        rgb(0xededf0)
    );
    assert_eq!(
        firefox_chart_text_color(false, "draw", "[JIT app cache]", true),
        rgb(0xffffff)
    );
    assert_eq!(
        firefox_chart_text_color(true, "schedule", "[kernel.kallsyms]", false),
        rgb(0xededf0)
    );
    assert_eq!(super::firefox_chart_background(false), rgb(0xffffff));
    assert_eq!(super::firefox_chart_background(true), rgb(0x18181a));
}

#[test]
fn flame_boxes_are_bottom_aligned_with_official_gaps_and_row_height() {
    let block = ChartBlock {
        id: "leaf".into(),
        label: "leaf".into(),
        resource: "/lib/a.so".into(),
        depth: 0,
        x: 0.,
        y: 0.,
        width: 1024.,
        height: FLAME_ROW_HEIGHT_PX,
        inclusive_weight: 1,
        self_weight: 0,
        sample_count: 1,
        kind: ChartBlockKind::Function,
        source_count: 1,
        first_timestamp_nanos: None,
        last_timestamp_nanos: None,
        thread_id: None,
        event_type: None,
    };
    let (left, top, width, height) = flame_box_rect(&block, 1024., 1000., 500., 48., 2.);
    assert_eq!(left, 0.);
    assert!((width - 999.6).abs() < 0.01);
    assert!((top - 484.).abs() < 0.01);
    assert!((height - 15.5).abs() < 0.01);
    assert!(top + height <= 500.);
    assert_eq!(FLAME_ROW_HEIGHT_PX, 16.);
    for viewport in [(360., 240.), (1000., 500.)] {
        for graph_height in [48., 1024.] {
            let size = gpui_kit::size(px(viewport.0), px(viewport.1));
            let content = super::chart_content_size(size, graph_height);
            let offset = super::chart_initial_offset(super::ChartMode::Flame, content, size);
            let (left, top, width, height) = flame_box_rect(
                &block,
                1024.,
                viewport.0,
                f32::from(content.height),
                graph_height,
                2.,
            );
            assert_eq!(left, 0.);
            assert!((width - (viewport.0 - 0.4)).abs() < 0.01);
            assert!((top + f32::from(offset.y) - (viewport.1 - 16.)).abs() < 0.01);
            assert!(top + height + f32::from(offset.y) <= viewport.1);
            let (_, frame_y) = super::chart_frame_point(
                width / 2.,
                top + height / 2.,
                viewport.0,
                1024.,
                graph_height,
                (f32::from(content.height) - graph_height).max(0.),
                true,
            );
            assert!(frame_y >= block.y && frame_y < block.y + block.height);
        }
    }
}

#[test]
fn flame_graph_uses_firefox_profiler_category_colors() {
    assert_eq!(
        firefox_chart_category("android.view.View.draw", "[JIT app cache]"),
        FirefoxChartCategory::Runtime
    );
    assert_eq!(
        firefox_chart_category("memcpy", "/system/lib64/libc.so"),
        FirefoxChartCategory::UserOrNative
    );
    assert_eq!(
        firefox_chart_category("schedule", "[kernel.kallsyms]"),
        FirefoxChartCategory::Kernel
    );
    assert_eq!(
        firefox_chart_category("__schedule", "[kernel.kallsyms]"),
        FirefoxChartCategory::OffCpu
    );
    assert_eq!(
        firefox_chart_color_values(false, "java", "[JIT app cache]", false),
        (0x12bc00, 0x60 as f32 / 255.0, 0x12bc00)
    );
    assert_eq!(
        firefox_chart_color_values(true, "java", "[JIT app cache]", false),
        (0x058b00, 0x60 as f32 / 255.0, 0x058b00)
    );
    assert_eq!(
        firefox_chart_color_values(false, "__schedule", "[kernel.kallsyms]", true),
        (0x0060df, 1.0, 0x0060df)
    );
}

#[test]
fn call_tree_swatch_uses_the_chart_category_with_fixed_dimensions() {
    for (name, resource, light, dark) in [
        ("memcpy", "/system/lib64/libc.so", 0xffe129, 0xbe9b00),
        ("schedule", "[kernel.kallsyms]", 0xff9400, 0xd76e00),
        ("__schedule", "[kernel.kallsyms]", 0x0060df, 0x0060df),
        (
            "android.view.View.draw",
            "[JIT app cache]",
            0x12bc00,
            0x058b00,
        ),
        ("draw", "/system/framework/boot.vdex", 0x12bc00, 0x058b00),
        ("draw", "/system/framework/boot.oat", 0x12bc00, 0x058b00),
    ] {
        for (dark_mode, expected) in [(false, light), (true, dark)] {
            let mut swatch = call_tree_category_swatch(dark_mode, name, resource);
            let style = swatch.style();
            assert_eq!(
                style.size.width,
                Some(px(CALL_TREE_CATEGORY_SWATCH_SIZE).into())
            );
            assert_eq!(
                style.size.height,
                Some(px(CALL_TREE_CATEGORY_SWATCH_SIZE).into())
            );
            assert_eq!(style.flex_shrink, Some(0.));
            assert_eq!(
                style.margin.left,
                Some(px(CALL_TREE_CATEGORY_SWATCH_MARGIN).into())
            );
            assert_eq!(
                style.margin.right,
                Some(px(CALL_TREE_CATEGORY_SWATCH_MARGIN).into())
            );
            assert_eq!(style.background, Some(rgb(expected).into()));
        }
    }
}

#[test]
fn call_tree_swatch_follows_disclosure_and_precedes_function_name() {
    let rows = CPU_SOURCE
        .split("fn call_tree_rows(")
        .nth(1)
        .unwrap()
        .split("fn handle_top_functions_key(")
        .next()
        .unwrap();
    let toggle = rows.find("cpu-call-toggle").unwrap();
    let leaf_placeholder = rows.find("function.child(div().w(px(18.))").unwrap();
    let swatch = rows
        .find("call_tree_category_swatch(colors.dark, &name, &resource)")
        .unwrap();
    let name = rows.find("studio::selectable(name)").unwrap();
    assert!(toggle < leaf_placeholder && leaf_placeholder < swatch && swatch < name);
    assert_eq!(rows.matches("call_tree_category_swatch(").count(), 1);
    let measurement = CPU_SOURCE
        .split("fn call_tree_content_width(")
        .nth(1)
        .unwrap()
        .split("fn call_tree_category_swatch(")
        .next()
        .unwrap();
    assert!(measurement.contains("call_tree::row_content_width("));
}

#[test]
fn timeline_plot_click_does_not_filter_threads() {
    let source = CPU_SOURCE;
    let timeline = source
        .split("fn timeline_panel(")
        .nth(1)
        .unwrap()
        .split("fn time_range_fractions(")
        .next()
        .unwrap();
    assert_eq!(
        timeline.matches("select_thread_filter(thread_id").count(),
        1
    );
    assert!(source.contains("const CHART_WIDTH_PX: f32 = 1024.0;"));
}
#[test]
fn cpu_exports_use_new_file_dialogs_and_check_budget_before_writing() {
    let source = CPU_SOURCE;
    let export = source
        .split("fn save_export(")
        .nth(1)
        .unwrap()
        .split("fn save_firefox(")
        .next()
        .unwrap();
    assert!(export.contains("prompt_for_new_path"));
    assert!(!export.contains("prompt_for_paths"));
    assert!(
        export.find("bytes.len() > max_bytes").unwrap() < export.find("write_new_blob").unwrap()
    );
    let firefox = source
        .split("fn save_firefox(")
        .nth(1)
        .unwrap()
        .split("fn apply_time(")
        .next()
        .unwrap();
    assert!(firefox.contains("prompt_for_new_path"));
    assert!(!firefox.contains("prompt_for_paths"));
}

#[test]
fn the_selected_viewer_runs_after_successful_import_but_not_on_failure() {
    let source = CPU_SOURCE;
    let publish = source
        .split("fn publish_open_result(")
        .nth(1)
        .unwrap()
        .split("pub fn open_home_recent(")
        .next()
        .unwrap();
    let (success, failure) = publish.split_once("Err(error) =>").unwrap();
    let automatic = success.split("match self.viewer_engine").nth(1).unwrap();
    assert!(
        success.find("self.reload(cx)").unwrap()
            < success.find("match self.viewer_engine").unwrap()
    );
    assert!(automatic.contains("1 => self.open_local_firefox(true, cx)"));
    assert!(automatic.contains("2 => self.open_online_firefox(cx)"));
    assert!(automatic.contains("_ => {}"), "native mode stays in APS");
    assert_eq!(
        success.matches("self.open_local_firefox(true, cx)").count(),
        1
    );
    assert!(!failure.contains("open_local_firefox"));
    assert!(!failure.contains("open_online_firefox"));
    let settings = source
        .split("pub(crate) fn set_viewer_engine(")
        .nth(1)
        .unwrap()
        .split("pub(crate) fn open_selected_viewer(")
        .next()
        .unwrap();
    assert!(!settings.contains("open_local_firefox"));
    assert!(
        source.contains("studio.show_home_after_external_viewer(cx)"),
        "automatic local handoff must leave no native analysis view behind"
    );
}

#[test]
fn firefox_open_rejects_engine_changes_before_browser_handoff() {
    let source = CPU_SOURCE;
    let open = source
        .split("fn open_firefox(")
        .nth(1)
        .unwrap()
        .split("pub(crate) fn selected_converter(")
        .next()
        .unwrap();
    assert!(open.contains("let viewer_epoch = self.viewer_epoch"));
    let completion = open.split("let result = task.await").nth(1).unwrap();
    assert!(completion.contains("this.viewer_epoch != viewer_epoch"));
    assert!(
        completion.find("this.busy = false").unwrap()
            < completion
                .find("this.viewer_epoch != viewer_epoch")
                .unwrap()
    );
    assert!(
        completion
            .find("this.viewer_epoch != viewer_epoch")
            .unwrap()
            < completion.find("cx.open_url(&url)").unwrap()
    );
}

#[test]
fn online_viewer_hands_off_the_current_session_without_a_save_prompt() {
    let source = CPU_SOURCE;
    let open = source
        .split("pub(crate) fn open_selected_viewer(")
        .nth(1)
        .unwrap()
        .split("fn open_local_firefox(")
        .next()
        .unwrap();
    assert!(open.contains("self.session.is_none()"));
    assert!(open.contains("1 => self.open_local_firefox(false, cx)"));
    assert!(open.contains("2 => self.open_online_firefox(cx)"));
    let online = source
        .split_once("fn open_online_firefox(")
        .unwrap()
        .1
        .split("pub(crate) fn selected_converter(")
        .next()
        .unwrap();
    assert!(online.contains("self.open_firefox(FirefoxView::Online, cx)"));
    assert!(
        online.find(".export_firefox_profile()").unwrap()
            < online
                .find("viewer.open_online(&bytes, &root, chinese)")
                .unwrap()
    );
    assert!(!online.contains("prompt_for_new_path"));
    assert!(!online.contains("OFFICIAL_URL"));
    let export = source
        .split("fn save_firefox(")
        .nth(1)
        .unwrap()
        .split("fn apply_time(")
        .next()
        .unwrap();
    assert!(export.contains("write_new_export(&destination, &bytes)"));
    assert!(!export.contains("open_url"));
    assert!(source.contains(".id(\"cpu-workspace-toolbar\")"));
    assert!(source.contains("\"cpu-open-viewer\""));
    let close = source
        .split("fn close(")
        .nth(1)
        .unwrap()
        .split("fn copy_csv(")
        .next()
        .unwrap();
    assert!(close.contains("self.firefox_viewer = None"));
}
#[test]
fn timeline_reports_truncated_backend_output_and_visible_track_limit() {
    let source = CPU_SOURCE;
    assert!(source.contains("truncated: frame.truncated"));
    assert!(source.contains("omitted_blocks: frame.omitted_samples"));
    assert!(source.contains("model.tracks.len().min(TIMELINE_MAX_TRACKS)"));
    assert!(source.contains("CpuChartOutputOmittedBlocks"));
}
#[test]
fn timeline_track_reserves_the_official_expanded_thread_height() {
    assert_eq!(super::TIMELINE_MARKER_HEIGHT, 6.);
    assert_eq!(super::TIMELINE_ACTIVITY_HEIGHT, 25.);
    assert_eq!(super::TIMELINE_ACTIVITY_GAP, 1.);
    assert_eq!(super::TIMELINE_SAMPLE_HEIGHT, 5.);
    assert_eq!(super::TIMELINE_TRACK_HEIGHT, 37.);
}
#[test]
fn timeline_sample_strip_uses_firefox_interval_width_and_device_pixel_cap() {
    for (interval, expected) in [
        (0.0, 0.8),
        (0.5, 0.8),
        (1.0, 1.2),
        (2.0, 2.0),
        (4.0, 4.0),
        (9.0, 9.0),
        (16.0, 10.0),
    ] {
        let width = timeline_sample_bar_width(interval);
        assert_eq!(width, expected);
        assert!((0.8..=10.0).contains(&width));
    }
}
fn activity_sample(ordinal: usize, time: u64, category: u8) -> TimelineSample {
    TimelineSample {
        ordinal,
        time_nanos: time,
        stack_depth: 1,
        category,
    }
}
#[test]
fn activity_graph_stacks_firefox_categories_by_gravity() {
    let samples = [
        activity_sample(0, 0, 6),
        activity_sample(1, 100, 1),
        activity_sample(2, 200, 6),
        activity_sample(3, 300, 1),
    ];
    let fills = activity_fill_edges(&samples, (0, 400), 100, Some(100), None);
    assert_eq!(
        fills.iter().map(|fill| fill.category).collect::<Vec<_>>(),
        [6, 1]
    );
    assert!(fills.iter().all(|fill| fill.selected));
    assert!(fills[0].lower.iter().all(|edge| *edge == 0.));
    assert_eq!(fills[0].upper, fills[1].lower);
    assert!(fills[0].upper.iter().any(|edge| *edge > 0.9));
}
#[test]
fn activity_graph_draws_selected_samples_below_unselected_samples() {
    let samples = [
        activity_sample(0, 0, 2),
        activity_sample(1, 100, 2),
        activity_sample(2, 200, 2),
        activity_sample(3, 300, 2),
    ];
    let highlights = [1usize].into_iter().collect();
    let fills = activity_fill_edges(&samples, (0, 400), 100, Some(100), Some(&highlights));
    assert_eq!(fills.len(), 2);
    assert!(fills[0].selected && !fills[1].selected);
    assert_eq!(fills[0].category, 2);
    assert_eq!(fills[1].category, 2);
    assert_eq!(fills[0].upper, fills[1].lower);
    assert!(fills[0].upper.iter().any(|edge| *edge > 0.9));
    assert!(fills[1].upper.iter().any(|edge| *edge > 0.9));
}
#[test]
fn activity_styles_match_the_bundled_photon_category_fills() {
    assert_eq!(
        firefox_activity_style(2, false),
        (0xffe129, 0x70 as f32 / 255., 6)
    );
    assert_eq!(
        firefox_activity_style(2, true),
        (0xbe9b00, 0x85 as f32 / 255., 6)
    );
    assert_eq!(
        firefox_activity_style(1, false),
        (0xff9400, 0x60 as f32 / 255., 2)
    );
    assert_eq!(
        firefox_activity_style(6, true),
        (0x737373, 0x60 as f32 / 255., 10)
    );
}
#[test]
fn timeline_click_reveals_exact_sample_leaf_without_removing_other_tracks() {
    let source = CPU_SOURCE;
    let panel = source
        .split("fn timeline_panel(")
        .nth(1)
        .unwrap()
        .split("fn time_fraction_bounds(")
        .next()
        .unwrap();
    assert!(panel.contains("focus_timeline_sample(thread, time, cx)"));
    assert!(panel.contains("apply_time_fraction(paint_domain, (a, b), cx)"));
    assert!(panel.contains("paint_activity_graph("));
    assert!(panel.contains("paint_timeline_samples("));
    assert!(panel.contains("TIMELINE_TRACK_HEIGHT"));
    assert!(source.contains("px(TIMELINE_SAMPLE_HEIGHT)"));
    let selection = source
        .split("fn focus_timeline_sample(")
        .nth(1)
        .unwrap()
        .split("fn toggle_collapsed(")
        .next()
        .unwrap();
    assert!(!selection.contains("self.timeline = None"));
    assert!(!selection.contains("reset_results("));
    assert!(selection.contains("CpuTab::CallTree"));
    assert!(selection.contains("self.collapsed.remove(id)"));
    assert!(selection.contains("ScrollStrategy::Center"));
    assert!(source.contains("transformed_call_tree_selecting_sample("));
}
#[test]
fn timeline_click_time_is_clamped_to_half_open_domain() {
    assert_eq!(super::timeline_sample_time((10, 110), 0.5), Some(60));
    assert_eq!(super::timeline_sample_time((10, 110), 1.), Some(109));
    assert_eq!(super::timeline_sample_time((10, 110), -1.), Some(10));
    assert_eq!(super::timeline_sample_time((10, 10), 0.5), None);
    assert_eq!(super::timeline_sample_time((10, 110), f32::NAN), None);
}
#[test]
fn timeline_query_preserves_every_filter_except_thread_selection() {
    let query = Query {
        thread_ids: [11, 22].into(),
        event_types: ["cpu-cycles".to_owned()].into(),
        start: Some(100),
        end: Some(900),
        direction: Direction::Inverted,
        weight_type: WeightType::EventCount,
        offset: 128,
        limit: 64,
    };
    let timeline = timeline_query(&query);
    assert!(timeline.thread_ids.is_empty());
    assert_eq!(query.thread_ids, [11, 22].into());
    assert_eq!(
        timeline,
        Query {
            thread_ids: Default::default(),
            ..query
        }
    );
}
#[test]
fn timeline_keeps_both_threads_while_flame_graph_switches_between_them() {
    let fixture = Fixture::new();
    let mut document: serde_json::Value = serde_json::from_slice(&gecko_profile()).unwrap();
    document["threads"][0]["stringTable"]
        .as_array_mut()
        .unwrap()
        .push("worker_leaf (in /lib/liba.so)".into());
    document["threads"][0]["frameTable"]["data"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!([2, 2]));
    document["threads"][0]["stackTable"]["data"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!([0, 2]));
    let mut worker = document["threads"][0].clone();
    worker["tid"] = 22.into();
    worker["name"] = "worker".into();
    worker["samples"]["data"] = serde_json::json!([[2, 1.5, 0]]);
    document["threads"].as_array_mut().unwrap().push(worker);
    let path = fixture.root.join("two-threads.json");
    std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
    let mut session = CpuSession::open(&path).unwrap();
    let viewport = TimelineViewport {
        chart: ChartViewport {
            width_px: super::TIMELINE_BUCKETS as f32,
            depth_count: 1,
            ..ChartViewport::default()
        },
        start_nanos: 1_000_000,
        end_nanos: 3_000_000,
    };
    let initial = session
        .thread_timeline(&Query::default(), viewport)
        .unwrap();
    for (thread_id, selected, other) in [
        (11, "leaf", "worker_leaf"),
        (22, "worker_leaf", "leaf"),
        (11, "leaf", "worker_leaf"),
    ] {
        let query = Query {
            thread_ids: [thread_id].into(),
            ..Query::default()
        };
        let timeline = session
            .thread_timeline(&timeline_query(&query), viewport)
            .unwrap();
        assert_eq!(timeline.blocks, initial.blocks);
        for id in [11, 22] {
            assert!(
                timeline
                    .blocks
                    .iter()
                    .any(|block| block.thread_id == Some(id))
            );
        }
        let flame = session
            .flame_graph(&query, ChartViewport::default())
            .unwrap();
        assert!(flame.blocks.iter().any(|block| block.label == selected));
        assert!(!flame.blocks.iter().any(|block| block.label == other));
    }
}
#[test]
fn thread_selection_does_not_clear_the_published_timeline() {
    let source = CPU_SOURCE;
    let selection = source
        .split("fn select_thread_filter(")
        .nth(1)
        .unwrap()
        .split("fn copy_symbol(")
        .next()
        .unwrap();
    assert!(!selection.contains("reset_results("));
    assert!(!selection.contains("self.timeline = None"));
    assert!(selection.contains("self.reload(cx)"));
    let refresh = source
        .split("fn refresh_shared(")
        .nth(1)
        .unwrap()
        .split("fn reload(")
        .next()
        .unwrap();
    assert!(!refresh.contains("self.timeline = None"));
    assert!(refresh.contains("let timeline_query = timeline_query(&query)"));
    assert!(refresh.contains("&timeline_query,"));
    let cycle = source
        .split("fn cycle_thread(")
        .nth(1)
        .unwrap()
        .split("fn cycle_event(")
        .next()
        .unwrap();
    assert!(cycle.contains("self.select_thread_filter(next, cx)"));
}
#[test]
fn call_tree_panel_scrolls_both_axes() {
    // The call tree used to share a scroll handle whose scroll container was
    // never wired, so neither wheel nor trackpad could move it. One horizontal
    // scroller now owns the header and rows together, the rows keep their own
    // vertical virtual list, and the content width is the longest row.
    let source = CPU_SOURCE;
    assert!(source.contains("cpu-call-tree-hscroll"));
    assert!(source.contains(".track_scroll(&ws.tree_h_scroll)"));
    assert!(source.contains("cpu-call-tree-scrollbar-vertical"));
    assert!(source.contains("cpu-call-tree-scrollbar-horizontal"));
    assert!(source.contains("min_w(px(content_width))"));
    assert!(source.contains("fn call_tree_content_width"));
    assert!(source.contains("restrict_scroll_to_axis"));
}
#[test]
fn unclassified_bytes_still_reach_the_engine_diagnostic_without_precheck() {
    // Documents why open_path classifies first: the engine only reports the
    // low-level magic failure, which says nothing about what to import.
    let fixture = Fixture::new();
    let path = fixture.root.join("not-a-profile");
    std::fs::write(&path, b"<!DOCTYPE html>").unwrap();
    let error = match load_cpu_source(&path, None, || false) {
        Ok(_) => panic!("unclassified bytes must not parse"),
        Err(error) => error,
    };
    assert_eq!(error.display(Language::English), "invalid SIMPLEPERF magic");
}
