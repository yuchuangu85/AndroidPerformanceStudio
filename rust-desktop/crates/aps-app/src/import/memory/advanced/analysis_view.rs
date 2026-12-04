//! Views over full-filter allocation evidence; no percentages from a page.
use super::*;
use crate::studio::{call_tree, flame_graph};
use aps_perfetto::heap_profile::{AllocationAnalysis, AllocationNode};
use aps_perfetto::memory_impact::{ImpactCoverage, ImpactKind, MemoryImpactReport};
use gpui_kit::component::{
    VirtualListScrollHandle,
    scroll::{Scrollbar, ScrollbarAxis},
    v_virtual_list,
};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
mod timeline;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum View {
    #[default]
    Hotspots,
    Tree,
    Flame,
    Snapshots,
    Impact,
}
type NodeKey = (u64, Option<String>, u64);
type TimelineKey = (SourceDigest, u64, i64, i64);
#[derive(Default)]
pub(super) struct AnalysisUi {
    view: View,
    expanded: BTreeSet<NodeKey>,
    tree: TreeUi,
    flame: FlameUi,
    zoom: Option<NodeKey>,
    scope: Option<(
        SourceDigest,
        AdvancedMemoryKind,
        Option<u64>,
        Option<HeapProfileWindow>,
    )>,
    timeline_key: Option<TimelineKey>,
    timeline: Option<Result<MemoryImpactReport, String>>,
    timeline_lane: Option<ImpactKind>,
    timeline_event: Option<usize>,
    timeline_page: usize,
    loading: bool,
    generation: u64,
    cancel: Option<CancellationToken>,
}
struct TreeUi {
    scroll: VirtualListScrollHandle,
    horizontal_scroll: ScrollHandle,
    selected: Option<NodeKey>,
}
impl Default for TreeUi {
    fn default() -> Self {
        Self {
            scroll: VirtualListScrollHandle::new(),
            horizontal_scroll: ScrollHandle::new(),
            selected: None,
        }
    }
}
struct FlameUi {
    scroll: ScrollHandle,
    reset_scroll: bool,
    hovered: Option<NodeKey>,
}
impl Default for FlameUi {
    fn default() -> Self {
        Self {
            scroll: ScrollHandle::new(),
            reset_scroll: true,
            hovered: None,
        }
    }
}
impl AnalysisUi {
    pub(super) fn invalidate(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        self.scope = None;
        self.timeline_key = None;
        self.timeline = None;
        self.timeline_lane = None;
        self.timeline_event = None;
        self.timeline_page = 0;
        self.loading = false;
        self.generation = self.generation.wrapping_add(1);
        self.expanded.clear();
        self.tree.selected = None;
        self.tree.scroll.set_offset(point(px(0.), px(0.)));
        self.tree
            .horizontal_scroll
            .set_offset(point(px(0.), px(0.)));
        self.zoom = None;
        self.flame.hovered = None;
        self.flame.reset_scroll = true;
        self.flame.scroll.set_offset(point(px(0.), px(0.)));
    }
}
impl Drop for AnalysisUi {
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
    }
}

fn key(n: &AllocationNode) -> NodeKey {
    (n.upid, n.heap.clone(), n.callsite)
}
fn bytes(n: u64) -> String {
    super::super::auxiliary::memory_bytes(n)
}
fn node_scope(n: &AllocationNode, lang: Language) -> String {
    lang.format(
        TextKey::MemoryAnalysisScope,
        &[
            ("upid", &n.upid),
            ("heap", &n.heap.as_deref().unwrap_or("—")),
        ],
    )
}
fn node_title(n: &AllocationNode, lang: Language) -> String {
    n.name
        .clone()
        .unwrap_or_else(|| lang.text(TextKey::MemoryAllocationUnresolved).to_owned())
}

fn allocation_tree_content_width(nodes: &[AllocationNode], language: Language) -> f32 {
    nodes
        .iter()
        .map(|node| {
            call_tree::row_content_width(
                node.depth,
                node_title(node, language).chars().count(),
                node.module.as_deref().unwrap_or("").chars().count(),
            )
        })
        .fold(0., f32::max)
}

fn allocation_tree_percent(value: u64, total: u64) -> String {
    if total == 0 {
        "0.0%".into()
    } else {
        format!("{:.1}%", value as f64 * 100. / total as f64)
    }
}

fn tree_parent_keys(nodes: &[AllocationNode]) -> BTreeSet<NodeKey> {
    nodes
        .iter()
        .filter_map(|node| {
            node.parent
                .map(|parent| (node.upid, node.heap.clone(), parent))
        })
        .collect()
}

fn visible_tree(nodes: &[AllocationNode], expanded: &BTreeSet<NodeKey>) -> Vec<usize> {
    let mut children = BTreeMap::<Option<NodeKey>, Vec<usize>>::new();
    for (i, n) in nodes.iter().enumerate() {
        children
            .entry(n.parent.map(|p| (n.upid, n.heap.clone(), p)))
            .or_default()
            .push(i);
    }
    for list in children.values_mut() {
        list.sort_by_key(|&i| std::cmp::Reverse(nodes[i].bytes));
    }
    let mut pending: Vec<_> = children
        .get(&None)
        .into_iter()
        .flatten()
        .rev()
        .copied()
        .collect();
    let mut out = Vec::new();
    while let Some(i) = pending.pop() {
        out.push(i);
        if expanded.contains(&key(&nodes[i]))
            && let Some(list) = children.get(&Some(key(&nodes[i])))
        {
            pending.extend(list.iter().rev().copied());
        }
    }
    out
}

/// Layout uses callsite identity under one UPID/heap and inclusive positive weights.
fn flame_layout(nodes: &[AllocationNode], zoom: Option<&NodeKey>) -> Vec<(usize, f32, f32, usize)> {
    let mut children = BTreeMap::<Option<NodeKey>, Vec<usize>>::new();
    for (i, n) in nodes.iter().enumerate() {
        children
            .entry(n.parent.map(|p| (n.upid, n.heap.clone(), p)))
            .or_default()
            .push(i);
    }
    let roots = zoom
        .and_then(|k| nodes.iter().position(|n| key(n) == *k))
        .map(|i| vec![i])
        .unwrap_or_else(|| children.get(&None).cloned().unwrap_or_default());
    let total = roots.iter().map(|&i| nodes[i].bytes as u128).sum::<u128>();
    if total == 0 {
        return Vec::new();
    }
    let mut pending = Vec::new();
    let mut x = 0.;
    for i in roots {
        let w = (nodes[i].bytes as f64 / total as f64) as f32;
        pending.push((i, x, w, 0));
        x += w;
    }
    let mut out = Vec::new();
    while let Some((i, x, w, depth)) = pending.pop() {
        out.push((i, x, w, depth));
        let mut next = x;
        if let Some(list) = children.get(&Some(key(&nodes[i]))) {
            for &child in list {
                if nodes[i].bytes > 0 && nodes[child].bytes > 0 {
                    let cw = w * (nodes[child].bytes as f64 / nodes[i].bytes as f64) as f32;
                    pending.push((child, next, cw, depth + 1));
                    next += cw;
                }
            }
        }
    }
    out
}

impl ImportWorkspace {
    pub(super) fn allocation_hotspots_visible(&self) -> bool {
        self.memory_advanced.analysis_ui.view == View::Hotspots
    }
    pub(super) fn allocation_analysis_controls(
        &mut self,
        kind: AdvancedMemoryKind,
        data: &HeapDataset,
        colors: &studio::StudioColors,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = self.language;
        let ui = &mut self.memory_advanced.analysis_ui;
        let scope = (data.page.source_digest, kind, data.upid, data.page.window);
        if ui.scope != Some(scope) {
            ui.invalidate();
            ui.scope = Some(scope);
            #[cfg(debug_assertions)]
            if let Ok(view) = std::env::var("APS_ALLOCATION_VIEW") {
                ui.view = match view.as_str() {
                    "tree" => View::Tree,
                    "flame" => View::Flame,
                    "snapshots" => View::Snapshots,
                    "impact" => View::Impact,
                    _ => View::Hotspots,
                };
            }
        }
        let current = ui.view;
        let native = kind == AdvancedMemoryKind::Native;
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .when(native, |row| {
                row.flex_shrink_0()
                    .gap(px(6.))
                    .pb(px(4.))
                    .border_b_1()
                    .border_color(colors.border)
            });
        for (view, label) in [
            (View::Hotspots, TextKey::MemoryAllocationHotspots),
            (View::Tree, TextKey::MemoryAnalysisTree),
            (View::Flame, TextKey::MemoryAnalysisFlame),
            (View::Snapshots, TextKey::MemoryAnalysisSnapshots),
            (View::Impact, TextKey::MemoryAnalysisImpact),
        ] {
            row = row.child(
                (if native {
                    studio::tab_button(
                        ("allocation-analysis-view", view as usize),
                        lang.text(label),
                        current == view,
                        colors,
                    )
                } else {
                    toolbar_button(
                        ("allocation-analysis-view", view as usize),
                        lang.text(label),
                        true,
                        current == view,
                        colors,
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.memory_advanced.analysis_ui.view = view;
                    if view == View::Impact {
                        this.load_allocation_timeline(kind, false, cx);
                    }
                    cx.notify();
                })),
            );
        }
        if current == View::Impact {
            row = row.child(
                toolbar_button(
                    "allocation-impact-refresh",
                    lang.text(TextKey::MemoryAnalysisRefresh),
                    !self.memory_advanced.analysis_ui.loading,
                    false,
                    colors,
                )
                .when(native, |button| {
                    super::presentation::action(
                        button,
                        !self.memory_advanced.analysis_ui.loading,
                        false,
                        colors,
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.load_allocation_timeline(kind, true, cx);
                    cx.notify();
                })),
            );
        }
        if data.page.window.is_some() || data.upid.is_some() {
            row = row.child(
                toolbar_button(
                    "allocation-scope-reset",
                    lang.text(TextKey::MemoryPageReset),
                    !self.busy,
                    false,
                    colors,
                )
                .when(native, |button| {
                    super::presentation::action(button, !self.busy, false, colors)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.query_advanced_memory(kind, 0, None, None, cx)
                })),
            );
        }
        row
    }

    pub(super) fn render_allocation_analysis(
        &mut self,
        kind: AdvancedMemoryKind,
        data: &HeapDataset,
        colors: &studio::StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lang = self.language;
        let view = self.memory_advanced.analysis_ui.view;
        let mut body = div().flex_1().min_h_0().min_w_0().flex().flex_col().gap_1();
        if let Ok(report) = &data.analysis {
            let m = &report.metrics;
            if kind != AdvancedMemoryKind::Native {
                body = body.child(studio::supporting(
                    lang.format(
                        TextKey::MemoryAnalysisSummary,
                        &[
                            ("bytes", &bytes(m.allocated_bytes)),
                            ("count", &m.allocated_count),
                            ("records", &m.sample_records),
                            ("sites", &m.callsites),
                        ],
                    ),
                    colors,
                ));
            }
            if report.detected_loss {
                body = body.child(studio::supporting(
                    lang.text(TextKey::MemoryAnalysisLoss),
                    colors,
                ));
            }
        }
        if view == View::Hotspots {
            return body
                .child(self.render_allocation_workspace(kind, data, colors, cx))
                .into_any_element();
        }
        if view == View::Impact {
            self.load_allocation_timeline(kind, false, cx);
            return body
                .child(self.allocation_timeline(data, colors, cx))
                .into_any_element();
        }
        let report = match &data.analysis {
            Ok(r) => r,
            Err(e) => {
                return body
                    .child(studio::supporting(e.clone(), colors))
                    .into_any_element();
            }
        };
        let mut rows = div()
            .id(("allocation-analysis-scroll", view as usize))
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .flex()
            .flex_col()
            .gap_1();
        if view == View::Snapshots {
            rows = rows.child(studio::supporting(
                lang.text(TextKey::MemoryAnalysisDumpColumns),
                colors,
            ));
            if report.snapshots_incomplete {
                rows = rows.child(studio::supporting(
                    lang.text(TextKey::MemoryAnalysisDumpLimit),
                    colors,
                ));
            }
            for (i, s) in report.snapshots.iter().enumerate() {
                let ts = s.ts;
                let upid = s.upid;
                let bounds = data.bounds;
                rows = rows.child(
                    toolbar_button(
                        ("allocation-dump", i),
                        format!(
                            "{} · {} · {} · {}",
                            lang.format(
                                TextKey::MemoryAnalysisScope,
                                &[
                                    ("upid", &s.upid),
                                    ("heap", &s.heap.as_deref().unwrap_or("—"))
                                ]
                            ),
                            ts,
                            bytes(s.metrics.allocated_bytes),
                            callstack::allocation_bytes(s.metrics.net_bytes)
                        ),
                        !self.busy,
                        false,
                        colors,
                    )
                    .when(kind == AdvancedMemoryKind::Native, |button| {
                        super::presentation::action(button, !self.busy, false, colors)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(bounds) = bounds {
                            let end = ts.checked_add(1);
                            if let Some(end) = end {
                                this.query_advanced_memory(
                                    kind,
                                    0,
                                    Some(upid),
                                    Some(HeapProfileWindow {
                                        start_ns: ts.max(bounds.start_ns),
                                        end_ns: end,
                                    }),
                                    cx,
                                );
                            }
                        }
                    })),
                );
            }
        } else if report.tree_incomplete {
            rows = rows.child(studio::supporting(
                lang.text(TextKey::MemoryAnalysisIncomplete),
                colors,
            ));
        } else if view == View::Tree {
            return body
                .child(self.render_allocation_tree(kind, report, colors, cx))
                .into_any_element();
        } else {
            return body
                .child(self.allocation_flame(kind, report, colors, cx))
                .into_any_element();
        }
        body.child(rows).into_any_element()
    }

    fn render_allocation_tree(
        &mut self,
        kind: AdvancedMemoryKind,
        report: &Arc<AllocationAnalysis>,
        colors: &studio::StudioColors,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = self.language;
        let expanded = self.memory_advanced.analysis_ui.expanded.clone();
        let visible = visible_tree(&report.nodes, &expanded);
        let child_keys = tree_parent_keys(&report.nodes);
        let toolbar = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .h(px(24.))
            .child(
                studio::compact_text_button(
                    ("allocation-tree-expand", kind as usize),
                    lang.text(TextKey::CpuWorkspaceExpandAll),
                    !self.busy,
                    false,
                    colors,
                )
                .when(kind == AdvancedMemoryKind::Native, |button| {
                    super::presentation::action(button, !self.busy, false, colors)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    let Some(data) = this.memory_advanced.heap(kind) else {
                        return;
                    };
                    let Ok(report) = &data.analysis else {
                        return;
                    };
                    this.memory_advanced.analysis_ui.expanded = tree_parent_keys(&report.nodes);
                    cx.notify();
                })),
            )
            .child(
                studio::compact_text_button(
                    ("allocation-tree-collapse", kind as usize),
                    lang.text(TextKey::CpuWorkspaceCollapseAll),
                    !self.busy,
                    false,
                    colors,
                )
                .when(kind == AdvancedMemoryKind::Native, |button| {
                    super::presentation::action(button, !self.busy, false, colors)
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.memory_advanced.analysis_ui.expanded.clear();
                    this.memory_advanced
                        .analysis_ui
                        .tree
                        .scroll
                        .set_offset(point(px(0.), px(0.)));
                    cx.notify();
                })),
            )
            .child(div().flex_1())
            .child(studio::dense_label(
                format!("{} / {}", visible.len(), report.nodes.len()),
                colors.secondary_text,
            ));
        let header = call_tree::header(
            [
                lang.text(TextKey::MemoryAnalysisTotal).into(),
                lang.text(TextKey::MemoryAllocationBytes).into(),
                lang.text(TextKey::MemoryAnalysisSelf).into(),
                lang.text(TextKey::MemoryAnalysisAllocations).into(),
                lang.text(TextKey::MemoryAllocationFunction).into(),
            ],
            colors,
        );
        let content_width = allocation_tree_content_width(&report.nodes, lang);
        let sizes = Rc::new(vec![size(px(1.), px(call_tree::ROW_HEIGHT)); visible.len()]);
        let report = report.clone();
        let list = v_virtual_list(
            cx.entity(),
            ("allocation-tree-rows", kind as usize),
            sizes,
            move |this, range, _, cx| {
                this.allocation_tree_rows(&report, &visible, &child_keys, &expanded, range, cx)
            },
        )
        .track_scroll(&self.memory_advanced.analysis_ui.tree.scroll);
        let tree = &self.memory_advanced.analysis_ui.tree;
        let panel = call_tree::panel(colors)
            .id(("allocation-tree", kind as usize))
            .child(
                div()
                    .id(("allocation-tree-hscroll", kind as usize))
                    .absolute()
                    .inset_0()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .track_scroll(&tree.horizontal_scroll)
                    .child(
                        div()
                            .h_full()
                            .w_full()
                            .min_w(px(content_width))
                            .flex()
                            .flex_col()
                            .child(header)
                            .child(div().flex_1().min_h_0().w_full().child(list)),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top(px(call_tree::HEADER_HEIGHT))
                    .bottom(px(0.))
                    .right(px(0.))
                    .child(
                        Scrollbar::new(&tree.scroll)
                            .id(("allocation-tree-scrollbar-vertical", kind as usize))
                            .axis(ScrollbarAxis::Vertical)
                            .viewport_from_layout(),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(0.))
                    .left(px(0.))
                    .right(px(0.))
                    .child(
                        Scrollbar::new(&tree.horizontal_scroll)
                            .id(("allocation-tree-scrollbar-horizontal", kind as usize))
                            .axis(ScrollbarAxis::Horizontal)
                            .viewport_from_layout(),
                    ),
            );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(toolbar)
            .child(panel)
    }

    fn allocation_tree_rows(
        &mut self,
        report: &AllocationAnalysis,
        visible: &[usize],
        child_keys: &BTreeSet<NodeKey>,
        expanded: &BTreeSet<NodeKey>,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let lang = self.language;
        let colors = studio::StudioColors::from_theme(cx);
        let total = report.metrics.allocated_bytes;
        let mut rows = Vec::with_capacity(range.len());
        for visible_index in range {
            let Some(&index) = visible.get(visible_index) else {
                continue;
            };
            let node = &report.nodes[index];
            let node_key = key(node);
            let node_has_children = child_keys.contains(&node_key);
            let selected =
                self.memory_advanced.analysis_ui.tree.selected.as_ref() == Some(&node_key);
            let foreground = if selected {
                colors.accent_text
            } else {
                colors.text
            };
            let secondary = if selected {
                colors.accent_text
            } else {
                colors.secondary_text
            };
            let title = node_title(node, lang);
            let module = node.module.clone().unwrap_or_default();
            let text = format!(
                "{} · {} / {} · {}",
                title,
                bytes(node.bytes),
                bytes(node.self_bytes),
                node_scope(node, lang)
            );
            let function = call_tree::function(node.depth)
                .child(
                    div()
                        .w(px(18.))
                        .flex_shrink_0()
                        .text_size(px(studio::FONT_SUPPORTING))
                        .text_color(secondary)
                        .child(if node_has_children {
                            if expanded.contains(&node_key) {
                                "▾"
                            } else {
                                "▸"
                            }
                        } else {
                            ""
                        }),
                )
                .child(call_tree::category_swatch(colors.dark, &title, &module))
                .child(
                    div()
                        .text_size(px(studio::FONT_SUPPORTING))
                        .text_color(foreground)
                        .whitespace_nowrap()
                        .child(crate::studio::selectable(title)),
                )
                .when(!module.is_empty(), |this| {
                    this.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pl(px(10.))
                            .text_size(px(studio::FONT_SUPPORTING))
                            .text_color(secondary)
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(module),
                    )
                });
            let row = call_tree::row(&colors, visible_index, selected)
                .id(("allocation-tree-row", index))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.memory_advanced.analysis_ui.tree.selected = Some(node_key.clone());
                    if !node_has_children {
                        cx.notify();
                        return;
                    }
                    let expanded = &mut this.memory_advanced.analysis_ui.expanded;
                    if !expanded.remove(&node_key) {
                        expanded.insert(node_key.clone());
                    }
                    cx.notify();
                }))
                .aria_label(text.clone())
                .child(call_tree::value(
                    allocation_tree_percent(node.bytes, total),
                    call_tree::COLUMN_WIDTHS[0],
                    foreground,
                ))
                .child(call_tree::value(
                    bytes(node.bytes),
                    call_tree::COLUMN_WIDTHS[1],
                    foreground,
                ))
                .child(call_tree::value(
                    bytes(node.self_bytes),
                    call_tree::COLUMN_WIDTHS[2],
                    foreground,
                ))
                .child(call_tree::value(
                    node.count.to_string(),
                    call_tree::COLUMN_WIDTHS[3],
                    foreground,
                ))
                .child(function);
            rows.push(row.into_any_element());
        }

        rows
    }

    fn allocation_flame(
        &self,
        kind: AdvancedMemoryKind,
        report: &AllocationAnalysis,
        colors: &studio::StudioColors,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = self.language;
        let layout = flame_layout(
            &report.nodes,
            self.memory_advanced.analysis_ui.zoom.as_ref(),
        );
        let mut page = div().flex_1().min_h_0().flex().flex_col().gap_1().child(
            toolbar_button(
                "allocation-flame-reset",
                lang.text(TextKey::MemoryAnalysisZoomOut),
                self.memory_advanced.analysis_ui.zoom.is_some(),
                false,
                colors,
            )
            .when(kind == AdvancedMemoryKind::Native, |button| {
                super::presentation::action(
                    button,
                    self.memory_advanced.analysis_ui.zoom.is_some(),
                    false,
                    colors,
                )
                .w(px(120.))
            })
            .on_click(cx.listener(|this, _, _, cx| {
                let ui = &mut this.memory_advanced.analysis_ui;
                ui.zoom = None;
                ui.flame.hovered = None;
                ui.flame.reset_scroll = true;
                cx.notify();
            })),
        );
        page = page.child(studio::supporting(
            lang.text(TextKey::MemoryAnalysisMetric),
            colors,
        ));
        if layout.is_empty() {
            return page.child(studio::supporting(
                lang.text(TextKey::MemoryAnalysisZero),
                colors,
            ));
        }
        let nodes = report.nodes.clone();
        let colors = *colors;
        let workspace = cx.entity();
        let graph_height =
            (layout.iter().map(|r| r.3).max().unwrap_or(0) + 1) as f32 * flame_graph::ROW_HEIGHT;
        // Like CPU, size and initialize scrolling in prepaint so the root is
        // already at the bottom on the first frame, including deep projections.
        let graph = canvas(
            move |bounds, window, cx| {
                let dimensions = flame_graph::content_size(bounds.size, graph_height);
                let scale = window.scale_factor();
                let mut scroller = workspace.update(cx, |this, cx| {
                    let ui = &mut this.memory_advanced.analysis_ui;
                    if std::mem::take(&mut ui.flame.reset_scroll) {
                        ui.flame
                            .scroll
                            .set_offset(flame_graph::initial_offset(dimensions, bounds.size));
                    }
                    let scroll = ui.flame.scroll.clone();
                    let hovered = ui.flame.hovered.clone();
                    let zoom = ui.zoom.clone();
                    let mut graph = div()
                        .relative()
                        .w(dimensions.width)
                        .h(dimensions.height)
                        .bg(flame_graph::background(colors.dark));
                    for &(index, x, width, depth) in &layout {
                        if width * f32::from(dimensions.width) < 1. {
                            continue;
                        }
                        let node = &nodes[index];
                        let node_key = key(node);
                        let title = node_title(node, lang);
                        let resource = node.module.as_deref().unwrap_or("");
                        let highlighted =
                            hovered.as_ref() == Some(&node_key) || zoom.as_ref() == Some(&node_key);
                        let foreground =
                            flame_graph::text_color(colors.dark, &title, resource, highlighted);
                        let fill =
                            flame_graph::function_color(colors.dark, &title, resource, highlighted);
                        let (left, top, block_width, block_height) = flame_graph::box_rect(
                            Bounds {
                                origin: point(x, depth as f32 * flame_graph::ROW_HEIGHT),
                                size: size(width, flame_graph::ROW_HEIGHT),
                            },
                            1.,
                            f32::from(dimensions.width),
                            f32::from(dimensions.height),
                            graph_height,
                            scale,
                        );
                        if block_width <= 0. {
                            continue;
                        }
                        let tooltip = format!(
                            "{}\n{}\n{} · {}",
                            title,
                            node_scope(node, lang),
                            bytes(node.bytes),
                            node.module.as_deref().unwrap_or("—")
                        );
                        let hover_key = node_key.clone();
                        let exit_key = node_key.clone();
                        let block = Button::new(("allocation-flame", index))
                            // Keep the CPU fill exact; Button custom variants mix
                            // their normal background with theme transparency.
                            .ghost()
                            .bg(fill)
                            .text_color(foreground)
                            .absolute()
                            .left(px(left))
                            .top(px(top))
                            .w(px(block_width))
                            .h(px(block_height))
                            .p_0()
                            .border_0()
                            .rounded(px(0.))
                            .accessibility_label(tooltip.clone())
                            .tooltip(tooltip)
                            .when(
                                width * f32::from(dimensions.width) >= flame_graph::MIN_LABEL_WIDTH,
                                |button| {
                                    button.child(flame_graph::label(
                                        title,
                                        (0., 0., block_width, flame_graph::ROW_HEIGHT),
                                        foreground,
                                    ))
                                },
                            )
                            // Managed tooltips own Button's sole hover listener.
                            // Track color/text state through pointer events instead.
                            .on_mouse_move(cx.listener(move |this, _: &MouseMoveEvent, _, cx| {
                                let ui = &mut this.memory_advanced.analysis_ui.flame;
                                if ui.hovered.as_ref() != Some(&hover_key) {
                                    ui.hovered = Some(hover_key.clone());
                                    cx.notify();
                                }
                            }))
                            .on_mouse_exit(cx.listener(move |this, _, _, cx| {
                                let ui = &mut this.memory_advanced.analysis_ui.flame;
                                if ui.hovered.as_ref() == Some(&exit_key) {
                                    ui.hovered = None;
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let ui = &mut this.memory_advanced.analysis_ui;
                                ui.zoom = Some(node_key.clone());
                                ui.flame.hovered = None;
                                ui.flame.reset_scroll = true;
                                cx.notify();
                            }));
                        graph = graph.child(block);
                    }
                    div()
                        .id("allocation-flame-scroll")
                        .w(bounds.size.width)
                        .h(bounds.size.height)
                        .overflow_scroll()
                        .track_scroll(&scroll)
                        .vertical_scrollbar(&scroll)
                        .bg(flame_graph::background(colors.dark))
                        .child(graph)
                        .into_any_element()
                });
                scroller.prepaint_as_root(
                    bounds.origin,
                    bounds.size.map(AvailableSpace::Definite),
                    window,
                    cx,
                );
                scroller
            },
            |_, mut scroller, window, cx| scroller.paint(window, cx),
        )
        .size_full();
        page.child(div().relative().flex_1().min_h_0().w_full().child(graph))
    }

    fn load_allocation_timeline(
        &mut self,
        kind: AdvancedMemoryKind,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        let Some(data) = self.memory_advanced.heap(kind).cloned() else {
            return;
        };
        let report = data.analysis.as_ref().ok();
        let upids: BTreeSet<_> = data
            .analysis
            .as_ref()
            .ok()
            .into_iter()
            .flat_map(|r| r.snapshots.iter().map(|s| s.upid))
            .collect();
        let Some(upid) = data.upid.or_else(|| {
            if upids.len() == 1 && report.is_some_and(|r| !r.snapshots_incomplete) {
                upids.first().copied()
            } else {
                None
            }
        }) else {
            return;
        };
        let Some(bounds) = data.bounds else {
            return;
        };
        let selected = data.page.window.unwrap_or(bounds);
        let start = selected.start_ns.max(bounds.start_ns);
        let end = selected.end_ns.min(bounds.end_ns);
        if start >= end {
            return;
        }
        let key = (data.page.source_digest, upid, start, end);
        let ui = &mut self.memory_advanced.analysis_ui;
        if ui.loading || (!force && ui.timeline_key == Some(key)) {
            return;
        }
        ui.timeline_key = Some(key);
        ui.timeline = None;
        ui.timeline_lane = None;
        ui.timeline_event = None;
        ui.timeline_page = 0;
        ui.loading = true;
        ui.generation = ui.generation.wrapping_add(1);
        let generation = ui.generation;
        if let Some(cancel) = ui.cancel.take() {
            cancel.cancel();
        }
        let cancel = CancellationToken::new();
        ui.cancel = Some(cancel.clone());
        let task = cx.background_executor().spawn(async move {
            data.session
                .memory_impact(upid, start, end, &cancel)
                .map_err(|e| e.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.memory_advanced.analysis_ui;
                if ui.generation == generation && ui.timeline_key == Some(key) {
                    ui.loading = false;
                    ui.timeline = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn allocation_tree_metrics_use_full_filter_total_and_preserve_zero() {
        assert_eq!(allocation_tree_percent(25, 200), "12.5%");
        assert_eq!(allocation_tree_percent(0, 200), "0.0%");
        assert_eq!(allocation_tree_percent(0, 0), "0.0%");
    }

    #[::core::prelude::v1::test]
    fn allocation_tree_expansion_is_heap_scoped_and_siblings_keep_byte_order() {
        let node = |heap: &str, callsite, parent, depth, bytes| AllocationNode {
            upid: 1,
            heap: Some(heap.into()),
            callsite,
            parent,
            depth,
            name: None,
            module: None,
            bytes,
            count: 1,
            self_bytes: 0,
        };
        let nodes = vec![
            node("malloc", 1, None, 0, 100),
            node("malloc", 2, Some(1), 1, 20),
            node("malloc", 3, Some(1), 1, 80),
            node("other", 1, None, 0, 50),
            node("other", 2, Some(1), 1, 50),
        ];
        assert_eq!(visible_tree(&nodes, &BTreeSet::new()), vec![0, 3]);
        assert_eq!(
            visible_tree(&nodes, &BTreeSet::from([key(&nodes[0])])),
            vec![0, 2, 1, 3]
        );
        assert_eq!(
            tree_parent_keys(&nodes),
            BTreeSet::from([key(&nodes[0]), key(&nodes[3])])
        );
        assert_eq!(
            visible_tree(&nodes, &tree_parent_keys(&nodes)),
            vec![0, 2, 1, 3, 4]
        );
    }

    #[::core::prelude::v1::test]
    fn allocation_tree_reuses_cpu_presentation_and_virtual_scrolling() {
        let source = include_str!("analysis_view.rs");
        let renderer = source
            .split("    fn render_allocation_tree(")
            .nth(1)
            .unwrap()
            .split("    fn allocation_flame(")
            .next()
            .unwrap();
        for shared in [
            "call_tree::header(",
            "call_tree::panel(",
            "call_tree::row(",
            "call_tree::function(",
            "call_tree::category_swatch(",
            "call_tree::value(",
        ] {
            assert!(
                renderer.contains(shared),
                "missing shared CPU style: {shared}"
            );
        }
        assert!(renderer.contains("v_virtual_list("));
        assert!(renderer.contains("allocation-tree-scrollbar-vertical"));
        assert!(renderer.contains("allocation-tree-scrollbar-horizontal"));
        assert!(renderer.contains(".track_scroll(&tree.horizontal_scroll)"));
        assert!(renderer.contains("allocation_tree_percent(node.bytes, total)"));
        assert!(renderer.contains("let total = report.metrics.allocated_bytes;"));
    }

    #[::core::prelude::v1::test]
    fn scope_invalidation_cancels_pending_timeline_and_clears_selection() {
        let token = CancellationToken::new();
        let mut ui = AnalysisUi::default();
        ui.cancel = Some(token.clone());
        ui.loading = true;
        ui.timeline_key = Some((SourceDigest::from_bytes([1; 32]), 1, 1, 2));
        ui.zoom = Some((1, None, 1));
        ui.flame.hovered = Some((1, None, 1));
        ui.flame.reset_scroll = false;
        ui.flame.scroll.set_offset(point(px(0.), px(-100.)));
        ui.expanded.insert((1, None, 1));
        ui.tree.selected = Some((1, None, 1));
        ui.tree.scroll.set_offset(point(px(0.), px(-160.)));
        ui.tree
            .horizontal_scroll
            .set_offset(point(px(-300.), px(0.)));
        let generation = ui.generation;
        ui.invalidate();
        assert!(token.is_cancelled());
        assert!(!ui.loading);
        assert!(ui.timeline_key.is_none());
        assert!(ui.expanded.is_empty());
        assert!(ui.tree.selected.is_none());
        assert_eq!(ui.tree.scroll.offset(), point(px(0.), px(0.)));
        assert_eq!(ui.tree.horizontal_scroll.offset(), point(px(0.), px(0.)));
        assert!(ui.zoom.is_none());
        assert!(ui.flame.hovered.is_none());
        assert!(ui.flame.reset_scroll);
        assert_eq!(ui.flame.scroll.offset(), point(px(0.), px(0.)));
        assert_ne!(ui.generation, generation);
    }
    #[::core::prelude::v1::test]
    fn flame_preserves_parent_weight_and_separate_scopes() {
        let n = |upid, callsite, parent, depth, bytes| AllocationNode {
            upid,
            heap: Some("heap".into()),
            callsite,
            parent,
            depth,
            name: None,
            module: None,
            bytes,
            count: 1,
            self_bytes: 0,
        };
        let nodes = vec![
            n(1, 1, None, 0, 100),
            n(1, 2, Some(1), 1, 60),
            n(1, 3, Some(1), 1, 40),
            n(2, 1, None, 0, 100),
        ];
        let layout = flame_layout(&nodes, None);
        let roots: Vec<_> = layout.iter().filter(|x| x.3 == 0).collect();
        assert_eq!(roots.len(), 2);
        assert!((roots.iter().map(|r| r.2).sum::<f32>() - 1.).abs() < 0.0001);
        let zoom = flame_layout(&nodes, Some(&key(&nodes[0])));
        assert_eq!(zoom.len(), 3);
        assert!(zoom.iter().any(|r| r.0 == 1 && (r.2 - 0.6).abs() < 0.0001));
        assert_eq!(visible_tree(&nodes, &BTreeSet::new()), vec![0, 3]);
        assert_eq!(
            visible_tree(&nodes, &BTreeSet::from([key(&nodes[0])])),
            vec![0, 1, 2, 3]
        );
    }

    #[::core::prelude::v1::test]
    fn allocation_flame_uses_cpu_style_and_initializes_scroll_before_first_paint() {
        let renderer = include_str!("analysis_view.rs")
            .split("    fn allocation_flame(")
            .nth(1)
            .unwrap()
            .split("    fn load_allocation_timeline(")
            .next()
            .unwrap();
        for shared in [
            "flame_graph::ROW_HEIGHT",
            "flame_graph::content_size(",
            "flame_graph::initial_offset(",
            "flame_graph::box_rect(",
            "flame_graph::background(",
            "flame_graph::function_color(",
            "flame_graph::text_color(",
            "flame_graph::label(",
        ] {
            assert!(
                renderer.contains(shared),
                "missing CPU presentation: {shared}"
            );
        }
        let once = renderer
            .find("std::mem::take(&mut ui.flame.reset_scroll)")
            .unwrap();
        assert!(once < renderer.find("scroller.prepaint_as_root(").unwrap());
        assert!(!renderer.contains("scroll_to_bottom("));
        assert!(
            !renderer.contains(".on_hover("),
            "managed tooltips already own the Button hover listener"
        );
        assert!(!renderer.contains("depth.is_multiple_of(2)"));
        assert!(
            renderer.contains(".bg(fill)"),
            "CPU fill must bypass Button semantic opacity mixing"
        );
        assert!(renderer.contains("ui.zoom = Some(node_key.clone())"));
        assert!(renderer.contains("ui.zoom = None"));
    }

    #[::core::prelude::v1::test]
    fn allocation_flame_zoom_keeps_heap_identity_and_zero_weight_stays_empty() {
        let node = |heap: &str, callsite, parent, depth, bytes| AllocationNode {
            upid: 1,
            heap: Some(heap.into()),
            callsite,
            parent,
            depth,
            name: None,
            module: None,
            bytes,
            count: 1,
            self_bytes: bytes,
        };
        let nodes = vec![
            node("a", 1, None, 0, 100),
            node("a", 2, Some(1), 1, 60),
            node("b", 1, None, 0, 200),
            node("b", 2, Some(1), 1, 200),
        ];
        let zoom = flame_layout(&nodes, Some(&key(&nodes[0])));
        assert_eq!(zoom.len(), 2);
        assert!(
            zoom.iter()
                .all(|entry| nodes[entry.0].heap.as_deref() == Some("a"))
        );
        assert!(
            zoom.iter()
                .any(|entry| entry.0 == 1 && (entry.2 - 0.6).abs() < 0.0001)
        );
        assert!(flame_layout(&[node("a", 1, None, 0, 0)], None).is_empty());
    }
}
