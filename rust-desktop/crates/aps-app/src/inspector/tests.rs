use super::*;
use aps_layout_inspector::{Bounds as NodeBounds, DisplayInfo, LayoutWindow, NodeKind};

#[::core::prelude::v1::test]
fn compose_toggle_label_preserves_clicks_for_preflight_and_archives() {
    let source = crate::inspector::INSPECTOR_SOURCE;
    let control = source
        .split_once("fn compose_agent_control(")
        .unwrap()
        .1
        .split_once("fn segmented_track(")
        .unwrap()
        .0;
    assert!(control.contains("Checkbox::new(\"inspector-compose-agent\")"));
    assert!(control.contains(".label(language.text(TextKey::InspectorComposeAgent))"));
    assert!(!control.contains("studio::selectable("));
    assert!(control.contains(".disabled(!enabled)"));
    assert!(control.contains("this.prepare_compose(cx)"));
    assert!(control.contains("available && this.compose_bridge.is_none()"));
}

#[::core::prelude::v1::test]
fn compose_confirmation_defers_capture_until_refresh() {
    let source = crate::inspector::INSPECTOR_SOURCE;
    let confirmation = source
        .split_once("let confirm_button = Button::new(\"inspector-compose-inspection-confirm\")")
        .unwrap()
        .1
        .split_once("div()")
        .unwrap()
        .0;
    assert!(confirmation.contains("this.compose_agent = true"));
    assert!(!confirmation.contains("this.capture_compose(cx)"));
    let refresh = source
        .split_once("pub fn refresh(")
        .unwrap()
        .1
        .split_once("fn prepare_compose(")
        .unwrap()
        .0;
    assert!(refresh.contains("if self.compose_agent"));
    assert!(refresh.contains("self.capture_compose(cx)"));
}

#[::core::prelude::v1::test]
fn system_composable_visibility_is_latched_only_when_a_frame_is_published() {
    let source = crate::inspector::INSPECTOR_SOURCE;
    let apply = source
        .split("pub fn apply_preferences(")
        .nth(1)
        .unwrap()
        .split("pub fn set_target(")
        .next()
        .unwrap();
    assert!(!apply.contains("self.frame_show_system_composables ="));
    let publish = source
        .split("fn publish_frame(")
        .nth(1)
        .unwrap()
        .split("fn display_timeline_frame(")
        .next()
        .unwrap();
    assert!(publish.contains("show_system_composables = self.preferences.show_system_composables"));
    let display = source
        .split("fn display_timeline_frame(")
        .nth(1)
        .unwrap()
        .split("pub fn analysis_request(")
        .next()
        .unwrap();
    assert!(display.contains("self.frame_show_system_composables"));
    let rows = source
        .split("fn hierarchy_snapshot(")
        .nth(1)
        .unwrap()
        .split("fn begin_pane_drag(")
        .next()
        .unwrap();
    assert!(rows.contains("self.frame_show_system_composables"));
    assert!(!rows.contains("self.preferences.show_system_composables"));
    let projection = include_str!("hierarchy.rs");
    assert!(projection.contains("super::hidden_system_composable("));
    assert!(source.contains("compose_node.system_created"));
}

#[::core::prelude::v1::test]
fn imported_archive_time_is_not_picker_wait_or_live_capture_time() {
    let source = crate::inspector::INSPECTOR_SOURCE;
    let picker = source
        .split("pub fn pick(")
        .nth(1)
        .unwrap()
        .split("pub(crate) fn open_debug_archive(")
        .next()
        .unwrap();
    assert!(!picker.contains("Instant::now()"));
    let import = source
        .split("fn open(&mut self,")
        .nth(1)
        .unwrap()
        .split("pub fn cycle_window(")
        .next()
        .unwrap();
    assert!(import.contains("Instant::now()"));
    assert!(
        import.find("if this.generation != generation").unwrap()
            < import
                .find("this.import_timing = ImportTiming::completed(started)")
                .unwrap()
    );
    let publish = source
        .split("pub fn publish_protocol_frame(")
        .nth(1)
        .unwrap()
        .split("pub fn analysis_request(")
        .next()
        .unwrap();
    assert!(publish.contains("self.import_timing.clear()"));
    let footer = source
        .split("fn status_bar(")
        .nth(1)
        .unwrap()
        .split("fn inherited_hidden(")
        .next()
        .unwrap();
    assert!(footer.contains("import_timing.text(language)"));
    assert!(footer.contains("compiler_reports.timing.text(language)"));
}

fn node(id: usize, parent: Option<usize>) -> LayoutNode {
    LayoutNode {
        id: id.to_string(),
        kind: NodeKind::View,
        class_name: "View".into(),
        parent_index: parent,
        depth: usize::from(parent.is_some()),
        bounds: NodeBounds {
            left: 0,
            top: 0,
            right: 10,
            bottom: 10,
        },
        visible: true,
        alpha: 1.0,
        resource_name: None,
        text: None,
        semantics_role: None,
        attributes: Default::default(),
    }
}
#[::core::prelude::v1::test]
fn ancestor_visibility_alpha_and_user_hidden_prune_descendants() {
    let mut nodes = vec![node(0, None), node(1, Some(0)), node(2, None)];
    for mode in 0..3 {
        nodes[0].visible = mode != 0;
        nodes[0].alpha = if mode == 1 { 0.0 } else { 1.0 };
        let hidden = if mode == 2 {
            BTreeSet::from(["0".into()])
        } else {
            BTreeSet::new()
        };
        let (visible, total) = canvas_nodes(&nodes, &hidden, None, 100, 100, None, true);
        assert_eq!(total, 1);
        assert_eq!(visible[0].0, 2);
    }
}
#[::core::prelude::v1::test]
fn invalid_bounds_do_not_prune_children_and_selected_survives_budget() {
    let mut nodes = vec![node(0, None), node(1, Some(0))];
    nodes[0].bounds.right = 0;
    let (visible, _) = canvas_nodes(&nodes, &BTreeSet::new(), None, 100, 100, None, true);
    assert_eq!(visible[0].0, 1);
    let nodes: Vec<_> = (0..=MAX_CANVAS_NODES).map(|i| node(i, None)).collect();
    let selected = MAX_CANVAS_NODES.to_string();
    let (visible, total) = canvas_nodes(
        &nodes,
        &BTreeSet::new(),
        Some(&selected),
        100,
        100,
        None,
        true,
    );
    assert_eq!(total, MAX_CANVAS_NODES + 1);
    assert_eq!(visible.len(), MAX_CANVAS_NODES);
    assert_eq!(visible.last().unwrap().0, MAX_CANVAS_NODES);
}
#[::core::prelude::v1::test]
fn hit_order_respects_smallest_area_and_reverse_paint_ties() {
    let mut small = node(1, None);
    small.bounds.right = 5;
    small.bounds.bottom = 5;
    let large = node(2, None);
    let nodes = vec![(0, small.clone()), (1, large)];
    assert_eq!(canvas_hit(&nodes, 2.0, 2.0, true).as_deref(), Some("1"));
    assert_eq!(canvas_hit(&nodes, 2.0, 2.0, false).as_deref(), Some("2"));
    let mut tied = small.clone();
    tied.id = "3".into();
    let nodes = vec![(0, small), (1, tied)];
    assert_eq!(canvas_hit(&nodes, 2.0, 2.0, true).as_deref(), Some("3"));
    assert_eq!(canvas_hit(&nodes, 5.0, 2.0, true), None);
    assert_eq!(canvas_hit(&nodes, f32::NAN, 2.0, true), None);
}

fn window_with_bounds(bounds: NodeBounds) -> LayoutWindow {
    LayoutWindow {
        id: "window-0".into(),
        title: None,
        kind: "app".into(),
        bounds,
        nodes: Vec::new(),
    }
}

fn test_display() -> DisplayInfo {
    DisplayInfo {
        width_px: 1080,
        height_px: 2400,
        density: 2.625,
    }
}

#[::core::prelude::v1::test]
fn preview_source_crops_to_app_bounds_only_when_app_only_is_on() {
    let display = test_display();
    let window = window_with_bounds(NodeBounds {
        left: 0,
        top: 120,
        right: 1080,
        bottom: 2200,
    });
    assert_eq!(
        preview_source(display, Some(&window), true),
        PreviewSource {
            left: 0,
            top: 120,
            width: 1080,
            height: 2080,
        }
    );
    assert_eq!(
        preview_source(display, Some(&window), false),
        PreviewSource {
            left: 0,
            top: 0,
            width: 1080,
            height: 2400,
        }
    );
    assert_eq!(
        preview_source(display, None, true),
        PreviewSource {
            left: 0,
            top: 0,
            width: 1080,
            height: 2400,
        }
    );
}

#[::core::prelude::v1::test]
fn preview_source_crops_to_isolated_root_when_app_only_is_on() {
    let display = test_display();
    let window = window_with_bounds(NodeBounds {
        left: 0,
        top: 0,
        right: 1080,
        bottom: 2400,
    });
    let mut root = node(1, None);
    root.bounds = NodeBounds {
        left: 120,
        top: 240,
        right: 900,
        bottom: 1800,
    };
    assert_eq!(
        preview_source_with_isolation(display, Some(&window), Some(&root), true),
        PreviewSource {
            left: 120,
            top: 240,
            width: 780,
            height: 1560,
        }
    );
    assert_eq!(
        preview_source_with_isolation(display, Some(&window), Some(&root), false),
        PreviewSource {
            left: 120,
            top: 240,
            width: 780,
            height: 1560,
        }
    );
}

#[::core::prelude::v1::test]
fn preview_source_clamps_app_bounds_and_falls_back_when_empty() {
    let display = test_display();
    let clamped = window_with_bounds(NodeBounds {
        left: -50,
        top: -10,
        right: 900,
        bottom: 2000,
    });
    assert_eq!(
        preview_source(display, Some(&clamped), true),
        PreviewSource {
            left: 0,
            top: 0,
            width: 900,
            height: 2000,
        }
    );
    let empty = window_with_bounds(NodeBounds {
        left: 500,
        top: 500,
        right: 400,
        bottom: 400,
    });
    assert_eq!(
        preview_source(display, Some(&empty), true),
        PreviewSource {
            left: 0,
            top: 0,
            width: 1080,
            height: 2400,
        }
    );
}

#[::core::prelude::v1::test]
fn preview_header_exposes_canvas_mode_and_hit_order_chips() {
    let source = crate::inspector::INSPECTOR_SOURCE;
    assert!(source.contains("\"inspector-app-only\""));
    assert!(source.contains("\"inspector-hit-order\""));
    assert!(source.contains("fn preview_source("));
}

#[::core::prelude::v1::test]
fn preview_zoom_controls_click_everywhere_and_reset_from_the_scale_label() {
    let source = crate::inspector::INSPECTOR_SOURCE;
    // Exclude the test module so an assertion cannot satisfy itself.
    let ui = source.split("mod tests").next().unwrap_or(source);
    // The minus/plus glyphs used to be selectable runs, which swallowed the
    // button click and left only the 24px padding active.
    assert!(ui.contains(r#".child("−")"#));
    assert!(!ui.contains(r#"selectable("−")"#));
    assert!(!ui.contains(r#"selectable("+")"#));
    assert!(ui.contains("inspector-zoom-reset"));
    assert!(ui.contains("fn set_zoom("));
    assert!(ui.contains("this.zoom_reset(cx)"));
    // Wheel and pinch gestures share the same clamped 50%-250% range.
    assert!(ui.contains(".on_pinch("));
    assert!(ui.contains("fn zoom_by("));
}

#[::core::prelude::v1::test]
fn hierarchy_preferences_hide_indices_and_resource_ids_not_evidence() {
    let mut sample = node(0, None);
    sample.resource_name = Some("app:id/content".into());
    let mut preferences = LayoutPreferences::default();
    assert_eq!(
        hierarchy_label(&sample, "2-3", preferences),
        "2-3  id/content  View"
    );
    preferences.hide_indices = true;
    assert_eq!(
        hierarchy_label(&sample, "2-3", preferences),
        "id/content  View"
    );
    preferences.show_ids = false;
    assert_eq!(hierarchy_label(&sample, "2-3", preferences), "View");
    assert_eq!(sample.id, "0");
    assert_eq!(sample.resource_name.as_deref(), Some("app:id/content"));
}

#[::core::prelude::v1::test]
fn hierarchy_numbers_use_per_depth_preorder() {
    let mut nodes = vec![
        node(0, None),
        node(1, Some(0)),
        node(2, Some(0)),
        node(3, Some(1)),
        node(4, Some(2)),
    ];
    nodes[0].depth = 0;
    nodes[1].depth = 1;
    nodes[2].depth = 1;
    nodes[3].depth = 2;
    nodes[4].depth = 2;
    assert_eq!(
        hierarchy_numbers(&nodes),
        vec!["0-0", "1-0", "1-1", "2-0", "2-1"]
    );
}

#[::core::prelude::v1::test]
fn preview_pan_clamps_to_content_overflow() {
    // Content that fits is always centred.
    assert_eq!(
        preview_clamp_pan((50.0, -50.0), 100.0, 100.0, 200.0, 200.0),
        (0.0, 0.0)
    );
    // Content 400x300 in a 200x200 viewport allows +-100/+ -50 pans.
    assert_eq!(
        preview_clamp_pan((1000.0, -1000.0), 400.0, 300.0, 200.0, 200.0),
        (100.0, -50.0)
    );
    assert_eq!(
        preview_pan_limits(400.0, 300.0, 200.0, 200.0),
        (100.0, 50.0)
    );
}

#[::core::prelude::v1::test]
fn tall_display_is_scaled_not_cropped() {
    let (width, height, scale) = canvas_dimensions(100, 10_000, 440.0, 500.0);
    assert!(width <= 440.0 && height <= 500.0);
    assert!((height - 10_000.0 * scale).abs() < 0.01);
}

#[::core::prelude::v1::test]
fn canvas_fits_portrait_landscape_and_zero_sized_viewports() {
    for (display_width, display_height) in [(1080, 2400), (2400, 1080)] {
        for (viewport_width, viewport_height) in [(160.0, 300.0), (640.0, 480.0), (0.0, 0.0)] {
            let (width, height, scale) = canvas_dimensions(
                display_width,
                display_height,
                viewport_width,
                viewport_height,
            );
            assert!(width >= 0.0 && width <= viewport_width + 0.01);
            assert!(height >= 0.0 && height <= viewport_height + 0.01);
            assert!(scale.is_finite());
        }
    }
}

#[::core::prelude::v1::test]
fn inspector_empty_state_keeps_all_workspace_panes() {
    let source = crate::inspector::INSPECTOR_SOURCE;
    let render = source
        .split("impl Render for InspectorWorkspace")
        .nth(1)
        .unwrap()
        .split("/// Preorder ancestry")
        .next()
        .unwrap();
    for component in [
        "hierarchy_pane(",
        "self.preview_pane(",
        "details_pane(",
        "status_bar(",
    ] {
        assert!(
            render.contains(component),
            "Missing workspace component: {component}"
        );
    }
    assert!(
        !render.contains("return content"),
        "Empty/error states must not bypass the workspace"
    );
}

#[::core::prelude::v1::test]
fn inspector_has_header_toolbar_without_duplicate_import_or_title_rows() {
    let source = crate::inspector::INSPECTOR_SOURCE;
    let render = source
        .split("impl Render for InspectorWorkspace")
        .nth(1)
        .unwrap()
        .split("/// Preorder ancestry")
        .next()
        .unwrap();
    assert!(render.contains(".child(header_toolbar)"));
    assert!(!source.contains(".id(\"inspector-toolbar\")"));
    assert!(source.contains(".id(\"inspector-header-toolbar\")"));
    let header = source
        .split("fn header_toolbar(")
        .nth(1)
        .unwrap()
        .split("fn toggle_hidden(")
        .next()
        .unwrap();
    assert!(!header.contains("inspector-import"));
    assert!(header.contains("inspector-toggle-hierarchy"));
    assert!(header.contains("inspector-toggle-findings"));
    assert!(header.contains("inspector-toggle-details"));
    assert!(header.contains("inspector-run-ai"));
    assert!(header.contains("self.archive.is_some() && !self.busy"));
    assert!(header.contains("PrepareCurrentAi"));
    assert!(!header.contains("studio.prepare_ai"));
    let ai = header.find("inspector-run-ai").unwrap();
    let details = header.find("inspector-toggle-details").unwrap();
    assert!(details < ai);
    let findings = source
        .split("fn findings_pane(")
        .nth(1)
        .unwrap()
        .split("fn ")
        .next()
        .unwrap();
    assert!(!findings.contains("inspector-run-ai"));
    let source_label = header.find("TextKey::InspectorCompatibleView").unwrap();
    let capture_progress = header.find(".id(\"inspector-capture-progress\")").unwrap();
    let trailing_controls = header.find(".child(compose_agent_control(").unwrap();
    assert!(source_label < capture_progress && capture_progress < trailing_controls);
    assert!(header.contains("self.busy && self.capturing && !self.export.active"));
    assert!(header.contains("TextKey::InspectorCapturingCompatible"));
    assert!(!render.contains("TextKey::InspectorCapturingCompatible"));
    assert!(render.contains("self.busy && (!self.capturing || self.export.active)"));
    let shell = crate::shell::SHELL_SOURCE;
    assert!(shell.contains("selected != Destination::LayoutInspector"));
    // The menu strip is drawn inside the window and the shell publishes the
    // inspector commands; the page itself owns no menu code anymore.
    assert!(shell.contains("fn route_menu_build("));
    assert!(shell.contains("fn inspector_menu_groups("));
    assert!(shell.contains("TextKey::InspectorToggleHierarchy"));
    assert!(shell.contains("TextKey::InspectorToggleFindings"));
    assert!(shell.contains("TextKey::InspectorToggleDetails"));
    let app = include_str!("../main.rs");
    assert!(
        !app.contains("cx.set_menus("),
        "The shell module owns the application menu"
    );
}

#[::core::prelude::v1::test]
fn refresh_toolbar_does_not_render_a_cancel_button() {
    let source = crate::inspector::INSPECTOR_SOURCE;
    let scan_control = source
        .split("fn scan_mode_control(")
        .nth(1)
        .unwrap()
        .split("/// Compose `PanelToggleButton")
        .next()
        .unwrap();
    assert!(scan_control.contains("inspector-refresh"));
    assert!(!scan_control.contains("inspector-cancel"));
    assert!(!scan_control.contains("CommonCancel"));
}
