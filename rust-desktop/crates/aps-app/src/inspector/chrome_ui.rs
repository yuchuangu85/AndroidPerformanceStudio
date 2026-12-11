use super::*;

impl Render for InspectorWorkspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = StudioColors::from_theme(cx);
        let language = self.language;
        let archive = self.archive.clone();
        let window_data = archive
            .as_ref()
            .and_then(|archive| archive.windows.get(self.window));
        let node_count = window_data.map_or(0, |window| window.nodes.len());
        let hierarchy = self.hierarchy_snapshot(cx);
        let visible_nodes = hierarchy
            .as_ref()
            .map_or(0, |snapshot| snapshot.visible_nodes);
        let entity = cx.entity();
        let preview_nodes = archive
            .as_ref()
            .and_then(|archive| {
                self.preview_cache.get_with_isolation(
                    archive,
                    self.window,
                    &self.hidden,
                    &self.selected,
                    self.frame_show_system_composables,
                    self.isolation.root_id.as_deref(),
                )
            })
            .unwrap_or_default();

        let header_toolbar = self.header_toolbar(language, &colors, archive.as_ref(), cx);
        let status = status_bar(
            language,
            &colors,
            archive.as_ref(),
            self.window,
            node_count,
            visible_nodes,
            &self.hidden,
            self.compatible_capture,
            self.agent_capture,
            self.timeline
                .selected()
                .is_some_and(|frame| frame.source == timeline::Source::Compose),
            self.import_timing,
            &self.compiler_reports,
            cx,
        );

        let mut panes = div()
            .id("inspector-panes")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .flex()
            .flex_row();
        if self.show_hierarchy {
            panes = panes
                .child(hierarchy_pane(
                    language,
                    &colors,
                    hierarchy,
                    self.hierarchy_width,
                    &self.hidden,
                    &self.selected,
                    &self.collapsed,
                    self.isolation.root_id.as_deref(),
                    self.preferences,
                    entity.clone(),
                    self.search.clone(),
                    self.hierarchy_scroll.clone(),
                    cx,
                ))
                .child(vertical_splitter(
                    "inspector-splitter-hierarchy",
                    PaneDragKind::Hierarchy,
                    &colors,
                    cx,
                ));
        }
        let hidden_for_preview = self.hidden.clone();
        let isolation_for_preview = self.isolation.root_id.clone();
        panes = panes.child(self.preview_pane(
            language,
            &colors,
            archive.clone(),
            preview_nodes,
            &hidden_for_preview,
            isolation_for_preview.as_deref(),
            cx,
        ));
        if self.show_details {
            panes = panes
                .child(vertical_splitter(
                    "inspector-splitter-properties",
                    PaneDragKind::Properties,
                    &colors,
                    cx,
                ))
                .child(details_pane(
                    language,
                    &colors,
                    archive.as_ref(),
                    self.window,
                    self.properties_width,
                    self.selected_index(),
                    self.details_tab,
                    &self.selected,
                    self.compose_agent,
                    self.compiler_reports.report.as_deref(),
                    cx,
                ));
        }

        let mut workspace = div()
            .id("inspector-workspace-body")
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col();
        workspace = workspace.child(panes);
        if self.show_findings {
            workspace = workspace
                .child(horizontal_splitter(&colors, cx))
                .child(findings_pane(
                    language,
                    &colors,
                    self.findings_tone,
                    self.findings_height,
                    &archive,
                    self.window,
                    window_data,
                    &self.findings,
                    self.preferences.hide_invisible_findings,
                    self.selected_finding,
                    &mut self.findings_ui,
                    cx,
                ));
        }

        let timeline = self.timeline_strip(&colors, cx);
        div()
            .id("inspector-workspace")
            .size_full()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.update_pane_drag(event, cx);
                this.update_preview_pan_drag(event, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.end_pane_drag(cx);
                    this.end_preview_drag(cx);
                }),
            )
            .bg(colors.workspace)
            .text_color(colors.text)
            .text_size(px(studio::FONT_BODY))
            .child(header_toolbar)
            .children(
                (self.busy && (!self.capturing || self.export.active)).then(|| {
                    div()
                        .flex_shrink_0()
                        .px(px(10.))
                        .py(px(4.))
                        .text_size(px(studio::FONT_SUPPORTING))
                        .text_color(colors.muted_text)
                        .child(crate::studio::selectable(language.text(
                            if self.export.active {
                                TextKey::InspectorExportWorking
                            } else {
                                TextKey::InspectorValidatingArchive
                            },
                        )))
                }),
            )
            .child(workspace)
            .child(timeline)
            .child(status)
            .children(compiler_reports::result_dialog(
                language,
                &colors,
                &self.compiler_reports,
                entity.clone(),
            ))
            .children(export::confirmation_dialog(
                language,
                &colors,
                &self.export,
                entity.clone(),
            ))
            .children(self.compose_inspection_confirmation_pending.then(|| {
                compose_inspection_confirmation(
                    language,
                    &colors,
                    self.compose_bridge.as_deref(),
                    entity.clone(),
                )
            }))
    }
}

pub(super) fn compose_inspection_confirmation(
    language: Language,
    colors: &StudioColors,
    bridge: Option<&aps_layout_inspector::ComposeBridge>,
    entity: Entity<InspectorWorkspace>,
) -> AnyElement {
    let receipt = bridge.map(|bridge| bridge.receipt());
    let identity = receipt.map(|receipt| &receipt["identity"]);
    let package = identity
        .and_then(|identity| identity["packageName"].as_str())
        .unwrap_or("—");
    let serial = identity
        .and_then(|identity| identity["serial"].as_str())
        .unwrap_or("—");
    let pid = identity
        .and_then(|identity| identity["pid"].as_u64())
        .map_or_else(|| "—".to_owned(), |value| value.to_string());
    let target = language.format(
        TextKey::InspectorComposeInspectionTarget,
        &[("serial", &serial), ("package", &package), ("pid", &pid)],
    );
    let message = receipt.map_or_else(String::new, |receipt| {
        let value = |key: &str| {
            receipt["identity"][key]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| receipt["identity"][key].to_string())
        };
        let version = value("composeVersion");
        let api = value("apiLevel");
        let abi = value("abi");
        let bundle = value("bundleFingerprint");
        let source = receipt["inspectorSource"].as_str().unwrap_or("?");
        let download = language.text(
            if receipt["inspectorDownloadRequired"]
                .as_bool()
                .unwrap_or(true)
            {
                TextKey::InspectorValueYes
            } else {
                TextKey::InspectorValueNo
            },
        );
        language.format(
            TextKey::InspectorComposePreflightDetails,
            &[
                ("version", &version),
                ("api", &api),
                ("abi", &abi),
                ("source", &source),
                ("download", &download),
                ("bundle", &bundle),
            ],
        )
    });
    let confirm = language.text(TextKey::InspectorComposeInspectionConfirm);
    let cancel = language.text(TextKey::InspectorComposeInspectionCancel);
    let close_entity = entity.clone();
    let cancel_button = Button::new("inspector-compose-inspection-cancel")
        .ghost()
        .label(cancel)
        .on_click(move |_, _, cx| {
            close_entity.update(cx, |this, cx| {
                this.compose_inspection_confirmation_pending = false;
                this.compose_bridge = None;
                this.resume_auto_scan_after_confirmation_pending = false;
                cx.notify();
            });
        });
    let confirm_entity = entity.clone();
    let backdrop_entity = entity;
    let confirm_button = Button::new("inspector-compose-inspection-confirm")
        .primary()
        .label(confirm)
        .on_click(move |_, _, cx| {
            confirm_entity.update(cx, |this, cx| {
                this.compose_inspection_confirmation_pending = false;
                // Confirmation only authorizes the live Compose session. The
                // first frame is intentionally deferred to the explicit Refresh action.
                this.compose_agent = true;
                if this.selected_is_compose() {
                    this.details_tab = DetailsTab::Compose;
                }
                this.resume_auto_scan_after_confirmation(cx);
                cx.notify();
            });
        });
    div()
        .id("inspector-compose-inspection-backdrop")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(0x00000052))
        .on_click(move |_, _, cx| {
            backdrop_entity.update(cx, |this, cx| {
                this.compose_inspection_confirmation_pending = false;
                this.compose_bridge = None;
                this.resume_auto_scan_after_confirmation_pending = false;
                cx.notify();
            });
        })
        .child(
            div()
                .id("inspector-compose-inspection-dialog")
                .w(px(460.))
                .p(px(12.))
                .bg(colors.dialog_background)
                .border_1()
                .border_color(colors.strong_border)
                .rounded(px(studio::metrics::CARD_RADIUS))
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(studio::FONT_BODY))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(colors.accent)
                                .child(crate::studio::selectable(
                                    language.text(TextKey::InspectorComposeInspectionTitle),
                                )),
                        )
                        .child(studio::divider(colors))
                        .child(crate::studio::selectable(target))
                        .child(crate::studio::selectable(message))
                        .child(studio::divider(colors))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(px(8.))
                                .child(cancel_button)
                                .child(confirm_button),
                        ),
                ),
        )
        .into_any_element()
}

/// Preview source rectangle in display pixels, mirroring Compose
/// `CanvasGeometry.sourceRect` / `CanvasWindowSource.sourceRect`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PreviewSource {
    pub(super) left: i32,
    pub(super) top: i32,
    pub(super) width: u32,
    pub(super) height: u32,
}

/// App-only crops to the active window bounds, clamped to the display. Invalid,
/// empty or unknown bounds fall back to the full display, as Compose does.
pub(super) fn preview_source(
    display: DisplayInfo,
    window: Option<&LayoutWindow>,
    app_only: bool,
) -> PreviewSource {
    preview_source_with_isolation(display, window, None, app_only)
}

pub(super) fn preview_source_with_isolation(
    display: DisplayInfo,
    window: Option<&LayoutWindow>,
    isolation_root: Option<&LayoutNode>,
    app_only: bool,
) -> PreviewSource {
    let full = PreviewSource {
        left: 0,
        top: 0,
        width: display.width_px,
        height: display.height_px,
    };
    let bounds = if let Some(node) = isolation_root {
        node.bounds
    } else if app_only {
        let Some(window) = window else {
            return full;
        };
        window.bounds
    } else {
        return full;
    };
    let width = i64::from(display.width_px);
    let height = i64::from(display.height_px);
    let left = i64::from(bounds.left).clamp(0, width);
    let top = i64::from(bounds.top).clamp(0, height);
    let right = i64::from(bounds.right).clamp(0, width);
    let bottom = i64::from(bounds.bottom).clamp(0, height);
    if right <= left || bottom <= top {
        return full;
    }
    PreviewSource {
        left: left as i32,
        top: top as i32,
        width: (right - left) as u32,
        height: (bottom - top) as u32,
    }
}

/// Preorder ancestry is validated by the archive adapter. Visibility and alpha
/// prune descendants, but invalid/offscreen bounds do not prune their children.
pub(super) fn canvas_nodes(
    nodes: &[LayoutNode],
    hidden: &BTreeSet<String>,
    selected: Option<&str>,
    display_width: u32,
    display_height: u32,
    compose: Option<&ComposeEvidence>,
    show_system_composables: bool,
) -> (Vec<(usize, LayoutNode)>, usize) {
    canvas_nodes_with_isolation(
        nodes,
        hidden,
        selected,
        display_width,
        display_height,
        compose,
        show_system_composables,
        None,
    )
}

pub(super) fn canvas_nodes_with_isolation(
    nodes: &[LayoutNode],
    hidden: &BTreeSet<String>,
    selected: Option<&str>,
    display_width: u32,
    display_height: u32,
    compose: Option<&ComposeEvidence>,
    show_system_composables: bool,
    isolation_root: Option<&str>,
) -> (Vec<(usize, LayoutNode)>, usize) {
    let mut alpha = vec![0.0; nodes.len()];
    let mut eligible = Vec::new();
    let isolation = hierarchy::IsolationState {
        root_id: isolation_root.map(str::to_owned),
    };
    let range = isolation.range(nodes);
    let (start_index, end_index) = range.map_or((0, nodes.len()), |(start, end, _)| (start, end));
    for (index, node) in nodes.iter().enumerate() {
        if index < start_index {
            continue;
        }
        if index >= end_index {
            break;
        }
        let ancestor_alpha = if range.is_some_and(|(start, _, _)| index == start) {
            1.0
        } else {
            node.parent_index.map_or(
                1.0,
                |parent| {
                    if parent < index { alpha[parent] } else { 0.0 }
                },
            )
        };
        alpha[index] = if node.visible && !hidden.contains(&node.id) {
            ancestor_alpha * node.alpha
        } else {
            0.0
        };
        let b = node.bounds;
        if alpha[index] > 0.0
            && !hidden_system_composable(node, compose, show_system_composables)
            && b.right > b.left
            && b.bottom > b.top
            && b.right > 0
            && b.bottom > 0
            && (b.left as i64) < display_width as i64
            && (b.top as i64) < display_height as i64
        {
            eligible.push(index);
        }
    }
    let total = eligible.len();
    let selected_index = eligible
        .iter()
        .copied()
        .find(|&i| Some(nodes[i].id.as_str()) == selected);
    eligible.truncate(MAX_CANVAS_NODES);
    if let Some(index) = selected_index
        && !eligible.contains(&index)
    {
        eligible.pop();
        eligible.push(index);
        eligible.sort_unstable();
    }
    (
        eligible
            .into_iter()
            .map(|i| (i, nodes[i].clone()))
            .collect(),
        total,
    )
}

/// Candidate ties resolve by reverse paint order, both for Z-order mode and
/// equally-sized bounds in smallest-area mode. No candidate identity is guessed.
pub(super) fn canvas_hit(
    nodes: &[(usize, LayoutNode)],
    x: f32,
    y: f32,
    smallest: bool,
) -> Option<String> {
    let candidates = nodes.iter().rev().filter(|(_, node)| {
        x >= node.bounds.left as f32
            && x < node.bounds.right as f32
            && y >= node.bounds.top as f32
            && y < node.bounds.bottom as f32
    });
    if smallest {
        candidates
            .min_by_key(|(index, node)| {
                let b = node.bounds;
                let area = (i64::from(b.right) - i64::from(b.left)) as u64
                    * (i64::from(b.bottom) - i64::from(b.top)) as u64;
                (area, std::cmp::Reverse(*index))
            })
            .map(|(_, node)| node.id.clone())
    } else {
        candidates
            .into_iter()
            .next()
            .map(|(_, node)| node.id.clone())
    }
}

/// Compose InspectorPresenter.appendRows: the number is depth-index
/// with a per-depth preorder counter, the label is the simple class name
/// and show_ids adds id/{last resource segment}. Numbers are computed over
/// the full preorder, so filters keep the original number.
pub(super) fn hierarchy_label(
    node: &LayoutNode,
    number: &str,
    preferences: LayoutPreferences,
) -> String {
    let mut parts = Vec::with_capacity(3);
    if !preferences.hide_indices {
        parts.push(number.to_owned());
    }
    if preferences.show_ids
        && let Some(resource) = node.resource_name.as_deref()
    {
        let segment = resource.rsplit('/').next().unwrap_or(resource);
        if !segment.is_empty() {
            parts.push(format!("id/{segment}"));
        }
    }
    parts.push(
        node.class_name
            .rsplit('.')
            .next()
            .unwrap_or(&node.class_name)
            .to_owned(),
    );
    parts.join("  ")
}

pub(super) fn hierarchy_numbers(nodes: &[LayoutNode]) -> Vec<String> {
    let mut next_by_depth: std::collections::HashMap<usize, usize> =
        std::collections::HashMap::new();
    nodes
        .iter()
        .map(|node| {
            let index = next_by_depth.entry(node.depth).or_insert(0);
            let number = format!("{}-{}", node.depth, *index);
            *index += 1;
            number
        })
        .collect()
}

pub(super) fn hierarchy_display_depths(
    nodes: &[LayoutNode],
    compose: Option<&ComposeEvidence>,
    show_system_composables: bool,
) -> Vec<usize> {
    let mut display_depths = Vec::with_capacity(nodes.len());
    let mut hidden_ancestor_counts = Vec::with_capacity(nodes.len());
    for node in nodes {
        let hidden_system = hidden_system_composable(node, compose, show_system_composables);
        // Omitted system wrappers promote their children in the display tree,
        // without changing the captured depth or parent relationships.
        let hidden_ancestors = node
            .parent_index
            .and_then(|parent| hidden_ancestor_counts.get(parent))
            .copied()
            .unwrap_or(0);
        display_depths.push(node.depth.saturating_sub(hidden_ancestors));
        hidden_ancestor_counts.push(hidden_ancestors + usize::from(hidden_system));
    }
    display_depths
}

pub(super) fn hierarchy_indent(display_depth: usize) -> f32 {
    8.0 + display_depth.min(40) as f32 * HIERARCHY_INDENT
}

pub(super) fn hidden_system_composable(
    node: &LayoutNode,
    compose: Option<&ComposeEvidence>,
    show_system_composables: bool,
) -> bool {
    !show_system_composables
        && node.kind == NodeKind::Compose
        && compose_node_id(&node.id)
            .and_then(|id| compose?.nodes.get(&id))
            .is_some_and(|compose_node| compose_node.system_created)
}

pub(super) fn hierarchy_label_bounds(
    node: &LayoutNode,
    number: &str,
    display_depth: usize,
    preferences: LayoutPreferences,
) -> (f32, f32) {
    let label = hierarchy_label(node, number, preferences);
    let name = node
        .class_name
        .rsplit('.')
        .next()
        .unwrap_or(&node.class_name);
    let prefix = label.strip_suffix(name).unwrap_or("");
    let controls = 16.0
        + if preferences.show_layer_buttons {
            24.0
        } else {
            0.0
        };
    let left = hierarchy_indent(display_depth) + controls + prefix.chars().count() as f32 * 7.2;
    (left, left + name.chars().count() as f32 * 7.2)
}

pub(super) fn hierarchy_content_width(
    nodes: &[LayoutNode],
    rows: &[usize],
    display_depths: &[usize],
    preferences: LayoutPreferences,
) -> f32 {
    let mut maximum = 0.0f32;
    for &index in rows {
        let node = &nodes[index];
        let label = hierarchy_label(node, "0-0", preferences);
        let mut row = hierarchy_indent(display_depths[index]) + 12.0 + 4.0 + 8.0;
        if preferences.show_layer_buttons {
            row += 20.0 + 4.0;
        }
        row += label.chars().count() as f32 * 7.2;
        row += 32.0;
        maximum = maximum.max(row);
    }
    maximum
}

pub(super) fn canvas_dimensions(
    display_width: u32,
    display_height: u32,
    viewport_width: f32,
    viewport_height: f32,
) -> (f32, f32, f32) {
    let scale = (viewport_width.max(0.0) / display_width.max(1) as f32)
        .min(viewport_height.max(0.0) / display_height.max(1) as f32);
    (
        display_width.max(1) as f32 * scale,
        display_height.max(1) as f32 * scale,
        scale,
    )
}

pub(super) fn row_matches(node: &LayoutNode, query: &str) -> bool {
    node.class_name.to_lowercase().contains(query)
        || node.id.to_lowercase().contains(query)
        || node
            .resource_name
            .as_deref()
            .is_some_and(|resource| resource.to_lowercase().contains(query))
}

pub(super) fn divider(colors: &StudioColors) -> Div {
    div().w_full().h(px(1.)).flex_shrink_0().bg(colors.border)
}

pub(super) fn vertical_splitter(
    id: &'static str,
    kind: PaneDragKind,
    colors: &StudioColors,
    cx: &mut Context<InspectorWorkspace>,
) -> AnyElement {
    div()
        .id(id)
        .w(px(SPLITTER))
        .cursor(CursorStyle::ResizeLeftRight)
        .h_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                this.begin_pane_drag(kind, event, window, cx);
            }),
        )
        .child(div().w(px(1.)).h_full().bg(colors.border))
        .into_any_element()
}

pub(super) fn horizontal_splitter(
    colors: &StudioColors,
    cx: &mut Context<InspectorWorkspace>,
) -> AnyElement {
    div()
        .id("inspector-splitter-findings")
        .h(px(SPLITTER))
        .cursor(CursorStyle::ResizeUpDown)
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                this.begin_pane_drag(PaneDragKind::Findings, event, window, cx);
            }),
        )
        .child(div().w_full().h(px(1.)).bg(colors.border))
        .into_any_element()
}

pub(super) fn header_divider(colors: &StudioColors) -> Div {
    div().w(px(1.)).h(px(14.)).flex_shrink_0().bg(colors.border)
}

pub(super) fn panel_header(
    language: Language,
    title: TextKey,
    label: TextKey,
    trailing: impl IntoElement,
    colors: &StudioColors,
) -> Div {
    div()
        .h(px(PANEL_HEADER_HEIGHT))
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(12.))
        .border_b_1()
        .border_color(colors.border)
        .child(
            div()
                .text_size(px(studio::FONT_SUPPORTING))
                .font_weight(FontWeight::BOLD)
                .text_color(colors.secondary_text)
                .child(crate::studio::selectable(language.text(title))),
        )
        .child(
            div()
                .text_size(px(studio::FONT_SUPPORTING - 1.0))
                .text_color(colors.muted_text)
                .child(crate::studio::selectable(language.text(label))),
        )
        .child(div().flex_1())
        .child(trailing)
}

pub(super) fn toolbar_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    primary: bool,
    colors: &StudioColors,
) -> Button {
    let label: SharedString = label.into();
    let container = if primary { colors.accent } else { colors.panel };
    let content = if primary {
        colors.accent_text
    } else {
        colors.accent
    };
    let (container, content) = if enabled {
        (container, content)
    } else {
        (container.alpha(0.55), content.alpha(0.48))
    };
    Button::new(id)
        .ghost()
        .h(px(TOOLBAR_BUTTON_HEIGHT))
        .px(px(8.))
        .rounded(px(TOOLBAR_BUTTON_RADIUS))
        .bg(container)
        .border_1()
        .border_color(colors.accent)
        .text_color(content)
        .disabled(!enabled)
        .accessibility_label(label.clone())
        .child(
            div()
                .text_size(px(studio::FONT_SUPPORTING))
                .whitespace_nowrap()
                .text_ellipsis()
                .child(crate::studio::selectable(label)),
        )
}

pub(super) fn toolbar_icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    tooltip: impl Into<SharedString>,
    selected: bool,
    enabled: bool,
    colors: &StudioColors,
) -> Button {
    Button::new(id)
        .ghost()
        .h(px(TOOLBAR_BUTTON_HEIGHT))
        .w(px(26.))
        .rounded(px(TOOLBAR_BUTTON_RADIUS))
        .bg(if selected {
            colors.accent.alpha(0.18)
        } else {
            colors.panel
        })
        .border_1()
        .border_color(if selected {
            colors.accent
        } else {
            colors.border
        })
        .text_color(if selected {
            colors.accent
        } else {
            colors.secondary_text
        })
        .disabled(!enabled)
        .icon(icon)
        .tooltip(tooltip)
}

/// Compose `DropdownSelector`: accent outline, accent label, and a trailing
/// expand chevron over the section surface.
pub(super) fn capture_target_control(
    language: Language,
    colors: &StudioColors,
    current: CaptureTargetMode,
    cx: &mut Context<InspectorWorkspace>,
) -> AnyElement {
    let prefix = language.text(TextKey::InspectorCaptureTarget);
    let label = format!("{prefix}: {}", current.label(language));
    let entity = cx.entity().downgrade();
    Button::new("inspector-capture-target")
        .ghost()
        .h(px(TOOLBAR_BUTTON_HEIGHT))
        .px(px(8.))
        .flex_shrink_0()
        .rounded(px(TOOLBAR_BUTTON_RADIUS))
        .bg(colors.section_background)
        .border_1()
        .border_color(colors.accent)
        .text_color(colors.accent)
        .accessibility_label(label.clone())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(studio::FONT_SUPPORTING))
                .whitespace_nowrap()
                .child(crate::studio::selectable(label))
                .child(IconName::ChevronDown),
        )
        .dropdown_menu(move |menu, _, _| {
            let mut menu = menu.min_w(px(160.));
            for mode in CaptureTargetMode::ALL {
                let entity = entity.clone();
                menu = menu.item(
                    PopupMenuItem::new(mode.label(language))
                        .checked(mode == current)
                        .on_click(move |_, _, cx| {
                            entity
                                .update(cx, |this, cx| this.set_capture_target(mode, cx))
                                .ok();
                        }),
                );
            }
            menu
        })
        .into_any_element()
}

/// One checkbox owns both its caption and indicator. Live enablement still
/// requires preflight and confirmation; offline sidecars are presentation-only.
pub(super) fn compose_agent_control(
    language: Language,
    colors: &StudioColors,
    available: bool,
    checked: bool,
    enabled: bool,
    cx: &mut Context<InspectorWorkspace>,
) -> AnyElement {
    Checkbox::new("inspector-compose-agent")
        .with_size(px(14.))
        .flex_shrink_0()
        .checked(checked)
        .disabled(!enabled)
        .label(language.text(TextKey::InspectorComposeAgent))
        .text_size(px(studio::FONT_SUPPORTING))
        .text_color(if enabled {
            colors.text
        } else {
            colors.muted_text
        })
        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
            this.pause_auto_scan();
            if !*checked {
                this.resume_auto_scan_after_confirmation_pending = false;
                this.compose_agent = false;
                this.compose_bridge = None;
                this.compose_inspection_confirmation_pending = false;
            } else if available && this.compose_bridge.is_none() {
                this.compose_agent = true;
                if this.selected_is_compose() {
                    this.details_tab = DetailsTab::Compose;
                }
            } else {
                this.prepare_compose(cx);
            }
            cx.notify();
        }))
        .into_any_element()
}

/// Compose `SegmentedSelector(SegmentedSelectorStyle.COMPACT_OUTLINED)` track:
/// 24 dp high, 4 dp radius, 1 px accent outline and accent hairlines between
/// items. Shared by the header scan control and the properties category tabs.
pub(super) fn segmented_track(id: impl Into<ElementId>, colors: &StudioColors) -> Stateful<Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .h(px(TOOLBAR_BUTTON_HEIGHT))
        .flex()
        .items_center()
        .rounded(px(TOOLBAR_BUTTON_RADIUS))
        .border_1()
        .border_color(colors.accent)
        .overflow_hidden()
}

pub(super) fn segmented_divider(colors: &StudioColors) -> Div {
    div().w(px(1.)).h_full().flex_shrink_0().bg(colors.accent)
}

pub(super) fn segmented_item(
    id: impl Into<ElementId>,
    label: &'static str,
    selected: bool,
    enabled: bool,
    colors: &StudioColors,
) -> Button {
    let content = if selected {
        colors.accent_text
    } else {
        colors.accent
    };
    Button::new(id)
        .ghost()
        .h_full()
        .px(px(8.))
        .rounded_none()
        .bg(if selected {
            colors.accent
        } else {
            rgba(0x00000000)
        })
        .text_color(if enabled {
            content
        } else {
            content.alpha(0.48)
        })
        .disabled(!enabled)
        .accessibility_label(label)
        .child(
            div()
                .text_size(px(studio::FONT_SUPPORTING))
                .whitespace_nowrap()
                .child(crate::studio::selectable(label)),
        )
}

pub(super) fn scan_mode_control(
    language: Language,
    colors: &StudioColors,
    enabled: bool,
    auto_scan: bool,
    cx: &mut Context<InspectorWorkspace>,
) -> AnyElement {
    segmented_track("inspector-scan-mode", colors)
        .child(
            segmented_item(
                "inspector-refresh",
                language.text(TextKey::InspectorRefresh),
                !auto_scan,
                enabled,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
        )
        .child(segmented_divider(colors))
        .child(
            segmented_item(
                "inspector-auto-scan",
                language.text(TextKey::InspectorAutoScan),
                auto_scan,
                enabled || auto_scan,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.toggle_auto_scan(cx))),
        )
        .into_any_element()
}

/// Compose `PanelToggleButton`: 26 x 21, accent-tinted when the pane is
/// visible, no outline.
/// Compose canvas-header chip: bold accent label on a translucent accent
/// surface (18%/8% for the app-only on/off states, 14% for hit order).
pub(super) fn canvas_chip(
    id: impl Into<ElementId>,
    label: &'static str,
    tint: f32,
    colors: &StudioColors,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .rounded(px(4.))
        .bg(colors.accent.alpha(tint))
        .px(px(8.))
        .py(px(4.))
        .cursor_pointer()
        .text_size(px(studio::FONT_SUPPORTING))
        .font_weight(FontWeight::BOLD)
        .text_color(colors.accent)
        .whitespace_nowrap()
        .child(crate::studio::selectable(label))
}

pub(super) fn panel_toggle_button(
    id: impl Into<ElementId>,
    icon: IconName,
    tooltip: impl Into<SharedString>,
    visible: bool,
    colors: &StudioColors,
) -> Button {
    Button::new(id)
        .ghost()
        .h(px(21.))
        .w(px(26.))
        .rounded(px(3.))
        .bg(if visible {
            colors.accent.alpha(0.18)
        } else {
            rgba(0x00000000)
        })
        .text_color(colors.accent)
        .icon(icon)
        .tooltip(tooltip)
}

pub(super) fn status_value(
    label: &'static str,
    value: impl Into<SharedString>,
    mono: bool,
    colors: &StudioColors,
) -> Div {
    let value: SharedString = value.into();
    let value_div = div()
        .text_size(px(studio::FONT_SUPPORTING))
        .text_color(colors.text)
        .whitespace_nowrap()
        .when(mono, |value_div| value_div.font_family("monospace"))
        .child(crate::studio::selectable(value));
    div()
        .flex()
        .items_center()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(studio::FONT_SUPPORTING))
                .text_color(colors.muted_text)
                .whitespace_nowrap()
                .child(crate::studio::selectable(label)),
        )
        .child(value_div)
}

pub(super) fn status_bar(
    language: Language,
    colors: &StudioColors,
    archive: Option<&Arc<InspectorArchive>>,
    window_index: usize,
    node_count: usize,
    visible_count: usize,
    hidden: &BTreeSet<String>,
    compatible_capture: bool,
    agent_capture: bool,
    full_compose_capture: bool,
    import_timing: ImportTiming,
    compiler_reports: &compiler_reports::CompilerReportUi,
    cx: &mut Context<InspectorWorkspace>,
) -> AnyElement {
    let package = archive.map_or_else(
        || language.text(TextKey::InspectorNoArchive).to_owned(),
        |archive| archive.frame.package_name.clone(),
    );
    let window = windows::selected_label(archive, window_index, language);
    let metrics = language.format(
        TextKey::InspectorStatusNodes,
        &[("count", &node_count), ("visible", &visible_count)],
    );
    let hidden_text = language.format(TextKey::InspectorHiddenSummary, &[("count", &hidden.len())]);
    let mut bar = div()
        .id("inspector-status")
        .h(px(STATUS_HEIGHT))
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(16.))
        .border_1()
        .border_color(colors.border)
        .overflow_x_scroll()
        .child(status_value(
            language.text(TextKey::InspectorStatusPackage),
            package,
            true,
            colors,
        ))
        .child(header_divider(colors))
        .child(status_value(
            language.text(TextKey::InspectorStatusWindow),
            window,
            true,
            colors,
        ))
        .child(header_divider(colors))
        .child(status_value(
            language.text(TextKey::InspectorStatusMetrics),
            metrics,
            false,
            colors,
        ));
    if !hidden.is_empty() {
        bar = bar.child(header_divider(colors)).child(status_value(
            language.text(TextKey::InspectorShowAll),
            hidden_text,
            false,
            colors,
        ));
    }
    bar.child(div().flex_1())
        .children(import_timing.text(language).map(|text| {
            studio::supporting(text, colors)
                .flex_shrink_0()
                .whitespace_nowrap()
        }))
        .child(compiler_reports::import_control(
            language,
            colors,
            compiler_reports,
            cx,
        ))
        .children(compiler_reports.report.as_ref().map(|report| {
            let summary = compiler_reports::summary(language, report);
            Button::new("inspector-compiler-report-summary")
                .ghost()
                .h(px(TOOLBAR_BUTTON_HEIGHT))
                .px(px(4.))
                .flex_shrink_0()
                .text_color(colors.secondary_text)
                .accessibility_label(summary.clone())
                .child(div().text_size(px(studio::FONT_SUPPORTING)).child(summary))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(report) = &this.compiler_reports.report {
                        this.compiler_reports.result = Some(Ok(report.clone()));
                        cx.notify();
                    }
                }))
        }))
        .children(compiler_reports.timing.text(language).map(|text| {
            studio::supporting(
                format!(
                    "{} · {text}",
                    language.text(TextKey::ComposeReportsCompiler)
                ),
                colors,
            )
            .flex_shrink_0()
            .whitespace_nowrap()
        }))
        .child(header_divider(colors))
        .child(status_value(
            language.text(TextKey::InspectorStatusSource),
            language
                .text(if agent_capture {
                    TextKey::InspectorAgentView
                } else if compatible_capture {
                    TextKey::InspectorCompatibleView
                } else if full_compose_capture {
                    TextKey::InspectorComposeAgent
                } else {
                    TextKey::InspectorOfflineArchive
                })
                .to_owned(),
            false,
            colors,
        ))
        .into_any_element()
}

pub(super) fn inherited_hidden(
    nodes: &[LayoutNode],
    index: usize,
    hidden: &BTreeSet<String>,
) -> bool {
    let mut current = nodes.get(index).and_then(|node| node.parent_index);
    while let Some(parent) = current {
        let Some(node) = nodes.get(parent) else {
            break;
        };
        if hidden.contains(&node.id) {
            return true;
        }
        current = node.parent_index;
    }
    false
}

pub(super) fn hierarchy_pane(
    language: Language,
    colors: &StudioColors,
    snapshot: Option<Arc<hierarchy::HierarchySnapshot>>,
    width: f32,
    hidden: &BTreeSet<String>,
    selected: &Option<String>,
    collapsed: &BTreeSet<String>,
    isolation_root: Option<&str>,
    preferences: LayoutPreferences,
    entity: Entity<InspectorWorkspace>,
    search: Entity<InputState>,
    scroll: UniformListScrollHandle,
    cx: &mut Context<InspectorWorkspace>,
) -> AnyElement {
    let count = snapshot.as_ref().map_or(0, |snapshot| snapshot.rows.len());

    let isolate_entity = entity.clone();
    let mut actions = div()
        .flex()
        .items_center()
        .gap(px(4.))
        .child(crate::studio::selectable(count.to_string()))
        .child(
            toolbar_button(
                "inspector-isolate-subtree",
                language.text(TextKey::InspectorIsolateSubtree),
                selected.is_some(),
                false,
                colors,
            )
            .on_click(move |_, _, cx| {
                isolate_entity.update(cx, |this, cx| this.isolate_selected(cx));
            }),
        );
    if isolation_root.is_some() {
        let parent_entity = entity.clone();
        let clear_entity = entity.clone();
        actions = actions
            .child(
                toolbar_button(
                    "inspector-isolate-parent",
                    language.text(TextKey::InspectorIsolateParent),
                    true,
                    false,
                    colors,
                )
                .on_click(move |_, _, cx| {
                    parent_entity.update(cx, |this, cx| this.isolate_parent(cx));
                }),
            )
            .child(
                toolbar_button(
                    "inspector-clear-isolation",
                    language.text(TextKey::InspectorClearIsolation),
                    true,
                    false,
                    colors,
                )
                .on_click(move |_, _, cx| {
                    clear_entity.update(cx, |this, cx| this.clear_isolation(cx));
                }),
            );
    }

    let header = panel_header(
        language,
        TextKey::InspectorHierarchyTitle,
        TextKey::InspectorHierarchyLabel,
        actions,
        colors,
    );

    let search_row = div()
        .h(px(28.))
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .px(px(8.))
        .border_b_1()
        .border_color(colors.border)
        .child(div().w_full().child(Input::new(&search).h(px(22.))));

    let mut body = div()
        .id("inspector-hierarchy-body")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_hidden()
        .flex()
        .flex_col();
    if count == 0 {
        body = body.child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .p(px(12.))
                .text_color(colors.muted_text)
                .text_size(px(studio::FONT_SUPPORTING))
                .child(crate::studio::selectable(
                    language.text(TextKey::InspectorNoHierarchy),
                )),
        );
    } else if let Some(snapshot) = snapshot {
        body = body.child(hierarchy_list::render(
            snapshot,
            width,
            hidden,
            collapsed,
            selected,
            preferences,
            entity,
            language,
            *colors,
            scroll,
        ));
    }

    let pane = div()
        .id("inspector-hierarchy-pane")
        .w(px(width))
        .h_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .min_h_0()
        .overflow_hidden()
        .bg(colors.panel)
        .child(header)
        .child(search_row)
        .child(body);
    let _ = cx;
    pane.into_any_element()
}

pub(super) fn hierarchy_row(
    row_index: usize,
    global_index: usize,
    number: &str,
    content_width: f32,
    node: &LayoutNode,
    nodes: &[LayoutNode],
    colors: &StudioColors,
    hidden: &BTreeSet<String>,
    collapsed: &BTreeSet<String>,
    selected: &Option<String>,
    preferences: LayoutPreferences,
    display_depth: usize,
    entity: &Entity<InspectorWorkspace>,
    language: Language,
    cx: &mut App,
) -> AnyElement {
    let id = node.id.clone();
    let class_name = node.class_name.clone();
    let has_children = nodes
        .get(global_index + 1)
        .is_some_and(|next| next.parent_index == Some(global_index));
    let is_collapsed = collapsed.contains(&id);
    let is_selected = selected.as_deref() == Some(id.as_str());
    let hidden_direct = hidden.contains(&id);
    let hidden_inherited = !hidden_direct && inherited_hidden(nodes, global_index, hidden);
    let muted = hidden_direct || hidden_inherited || !node.visible;
    let text_color = if muted {
        colors.muted_text
    } else {
        colors.text
    };
    let background = if is_selected {
        colors.selected_row
    } else {
        colors.panel
    };

    let indent = hierarchy_indent(display_depth);
    let chevron = if !has_children {
        IconName::Minus
    } else if is_collapsed {
        IconName::ChevronRight
    } else {
        IconName::ChevronDown
    };
    let click_id = id.clone();
    let click_entity = entity.clone();
    let collapse_id = id.clone();
    let collapse_entity = entity.clone();
    let hide_id = id.clone();
    let hide_entity = entity.clone();
    let mut row = div()
        .id(("inspector-hierarchy-row", row_index))
        .h(px(HIERARCHY_ROW_HEIGHT))
        .w(px(content_width))
        .flex()
        .items_center()
        .bg(background)
        .pl(px(indent))
        .pr(px(8.));
    if has_children {
        row = row.child(
            Button::new(("inspector-hierarchy-disclosure", row_index))
                .ghost()
                .h(px(16.))
                .w(px(12.))
                .p(px(0.))
                .icon(chevron)
                .tooltip(node.class_name.clone())
                .on_click(move |_, _, cx| {
                    collapse_entity.update(cx, |this, cx| {
                        this.toggle_collapsed(collapse_id.clone(), cx)
                    });
                }),
        );
    } else {
        row = row.child(div().w(px(12.)));
    }
    row = row.child(div().w(px(4.)));
    if preferences.show_layer_buttons {
        row = row.child(
            Button::new(("inspector-hierarchy-visibility", row_index))
                .ghost()
                .h(px(16.))
                .w(px(20.))
                .p(px(0.))
                .icon(if hidden_direct {
                    IconName::EyeOff
                } else {
                    IconName::Eye
                })
                .tooltip(class_name.clone())
                .disabled(hidden_inherited)
                .on_click(move |_, _, cx| {
                    hide_entity.update(cx, |this, cx| this.toggle_hidden(hide_id.clone(), cx));
                }),
        );
        row = row.child(div().w(px(4.)));
    }
    let label = hierarchy_label(node, number, preferences);
    row = row
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(studio::FONT_SUPPORTING))
                .text_color(text_color)
                .whitespace_nowrap()
                .child(crate::studio::selectable(label)),
        )
        .on_click(move |_, _, cx| {
            let id = click_id.clone();
            click_entity.update(cx, |this, cx| {
                this.selected = Some(id);
                cx.notify();
            });
        });
    if hidden_inherited {
        row = row.child(
            div()
                .flex_shrink_0()
                .ml(px(4.))
                .text_size(px(studio::FONT_SUPPORTING - 1.0))
                .text_color(colors.muted_text)
                .whitespace_nowrap()
                .child(crate::studio::selectable(
                    language.text(TextKey::InspectorHiddenInherited),
                )),
        );
    }
    let _ = cx;
    row.into_any_element()
}

/// Decodes the integrity-checked archive PNG into a GPUI render image once per
/// published frame. Decode failures stay layout-only rather than showing a
/// placeholder pixel buffer.
pub(super) fn decode_screenshot(bytes: &[u8], cx: &mut App) -> Option<Arc<RenderImage>> {
    Image::from_bytes(ImageFormat::Png, bytes.to_vec())
        .to_image_data(cx.svg_renderer())
        .ok()
}

pub(super) fn preview_surface_color(dark: bool) -> Rgba {
    if dark {
        rgb(PREVIEW_SURFACE_DARK)
    } else {
        rgb(PREVIEW_SURFACE_LIGHT)
    }
}
