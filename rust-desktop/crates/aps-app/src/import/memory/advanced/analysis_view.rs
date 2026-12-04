//! Views over full-filter allocation evidence; no percentages from a page.
use super::*;
use aps_perfetto::heap_profile::{AllocationAnalysis, AllocationNode};
use aps_perfetto::memory_impact::{ImpactCoverage, ImpactKind, MemoryImpactReport};
use std::collections::{BTreeMap, BTreeSet};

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
    zoom: Option<NodeKey>,
    scope: Option<(
        SourceDigest,
        AdvancedMemoryKind,
        Option<u64>,
        Option<HeapProfileWindow>,
    )>,
    timeline_key: Option<TimelineKey>,
    timeline: Option<Result<MemoryImpactReport, String>>,
    loading: bool,
    generation: u64,
    cancel: Option<CancellationToken>,
}
impl AnalysisUi {
    pub(super) fn invalidate(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        self.scope = None;
        self.timeline_key = None;
        self.timeline = None;
        self.loading = false;
        self.generation = self.generation.wrapping_add(1);
        self.expanded.clear();
        self.zoom = None;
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
            rows = rows.child(studio::supporting(
                lang.text(TextKey::MemoryAnalysisInclusive),
                colors,
            ));
            let expanded = self.memory_advanced.analysis_ui.expanded.clone();
            for index in visible_tree(&report.nodes, &expanded) {
                let n = &report.nodes[index];
                let k = key(n);
                let has_children = report
                    .nodes
                    .iter()
                    .any(|c| c.upid == n.upid && c.heap == n.heap && c.parent == Some(n.callsite));
                let text = format!(
                    "{} · {} / {} · {}",
                    node_title(n, lang),
                    bytes(n.bytes),
                    bytes(n.self_bytes),
                    node_scope(n, lang)
                );
                rows = rows.child(
                    Button::new(("allocation-tree", index))
                        .ghost()
                        .w_full()
                        .h(px(28.))
                        .px(px(8.))
                        .rounded(px(0.))
                        .bg(if index.is_multiple_of(2) {
                            colors.panel
                        } else {
                            colors.section_background
                        })
                        .text_color(colors.text)
                        .accessibility_label(text.clone())
                        .tooltip(format!("{}\n{}", text, n.module.as_deref().unwrap_or("—")))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .text_size(px(typography::BODY))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .pl(px((n.depth.min(32) * 12) as f32))
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(format!(
                                            "{} {}",
                                            if has_children {
                                                if expanded.contains(&k) { "−" } else { "+" }
                                            } else {
                                                ""
                                            },
                                            node_title(n, lang)
                                        )),
                                )
                                .child(
                                    div()
                                        .w(px(104.))
                                        .flex_shrink_0()
                                        .text_right()
                                        .child(bytes(n.bytes)),
                                )
                                .child(
                                    div()
                                        .w(px(104.))
                                        .flex_shrink_0()
                                        .text_right()
                                        .child(bytes(n.self_bytes)),
                                ),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !has_children {
                                return;
                            }
                            let expanded = &mut this.memory_advanced.analysis_ui.expanded;
                            if !expanded.remove(&k) {
                                expanded.insert(k.clone());
                            }
                            cx.notify();
                        })),
                );
            }
        } else {
            return body
                .child(self.allocation_flame(kind, report, colors, cx))
                .into_any_element();
        }
        body.child(rows).into_any_element()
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
                this.memory_advanced.analysis_ui.zoom = None;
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
        let entity = cx.entity();
        let levels = layout.iter().map(|r| r.3).max().unwrap_or(0) + 1;
        let graph = container_query(move |size, _, _| {
            let width = f32::from(size.width).max(1.);
            let mut graph = div().w_full().h(px((levels * 26) as f32)).relative();
            for &(i, x, w, depth) in &layout {
                if w * width < 1. {
                    continue;
                }
                let n = &nodes[i];
                let k = key(n);
                let entity = entity.clone();
                let title = node_title(n, lang);
                let tooltip = format!(
                    "{}\n{}\n{} · {}",
                    title,
                    node_scope(n, lang),
                    bytes(n.bytes),
                    n.module.as_deref().unwrap_or("—")
                );
                graph = graph.child(
                    Button::new(("allocation-flame", i))
                        .ghost()
                        .absolute()
                        .left(px(x * width))
                        .top(px((depth * 26) as f32))
                        .w(px((w * width).min(width - x * width).max(1.)))
                        .h(px(25.))
                        .px(px(4.))
                        .rounded(px(0.))
                        .bg(if depth.is_multiple_of(2) {
                            colors.selected_row
                        } else {
                            colors.section_background
                        })
                        .border_1()
                        .border_color(colors.border)
                        .accessibility_label(tooltip.clone())
                        .tooltip(tooltip)
                        .child(
                            div()
                                .min_w_0()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(title),
                        )
                        .on_click(move |_, _, cx| {
                            entity.update(cx, |this, cx| {
                                this.memory_advanced.analysis_ui.zoom = Some(k.clone());
                                cx.notify();
                            });
                        }),
                );
            }
            graph
        })
        .w_full()
        .h(px((levels * 26) as f32));
        page = page.child(
            div()
                .id("allocation-flame-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .child(graph),
        );
        page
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

    fn allocation_timeline(
        &self,
        data: &HeapDataset,
        colors: &studio::StudioColors,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let lang = self.language;
        let ui = &self.memory_advanced.analysis_ui;
        let mut page = div()
            .id("allocation-impact-timeline")
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .flex()
            .flex_col()
            .gap_2();
        if ui.loading {
            return page
                .child(studio::supporting(
                    lang.text(TextKey::MemoryAnalysisLoading),
                    colors,
                ))
                .into_any_element();
        }
        let report = match &ui.timeline {
            Some(Ok(r)) => r,
            Some(Err(e)) => {
                return page
                    .child(studio::supporting(e.clone(), colors))
                    .into_any_element();
            }
            None => {
                return page
                    .child(studio::supporting(
                        lang.text(TextKey::MemoryAnalysisProcess),
                        colors,
                    ))
                    .into_any_element();
            }
        };
        page = page.child(studio::supporting(
            lang.text(TextKey::MemoryAnalysisClock),
            colors,
        ));
        let duration = report.end_ns - report.start_ns;
        page =
            page.child(div().ml(px(180.)).flex().justify_between().children(
                [0., 0.25, 0.5, 0.75, 1.].map(|t| {
                    studio::supporting(format!("{:.3}", duration as f64 * t / 1e6), colors)
                }),
            ));
        if let Ok(analysis) = &data.analysis {
            if analysis.snapshots_incomplete {
                page = page.child(studio::supporting(
                    lang.text(TextKey::MemoryAnalysisDumpLimit),
                    colors,
                ));
            }
            let dumps: Vec<_> = analysis
                .snapshots
                .iter()
                .filter(|s| {
                    s.upid == report.upid && s.ts >= report.start_ns && s.ts <= report.end_ns
                })
                .map(|s| {
                    (
                        (s.ts - report.start_ns) as f64 / duration as f64,
                        s.metrics.allocated_bytes,
                    )
                })
                .collect();
            let max = dumps.iter().map(|d| d.1).max().unwrap_or(0).max(1);
            let color = colors.accent;
            page = page.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        studio::supporting(lang.text(TextKey::MemoryAnalysisSnapshots), colors)
                            .w(px(172.))
                            .flex_shrink_0(),
                    )
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                for &(x, weight) in &dumps {
                                    let h = px(18. * weight as f32 / max as f32).max(px(1.));
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(
                                                bounds.origin.x + bounds.size.width * x as f32,
                                                bounds.origin.y + px(20.) - h,
                                            ),
                                            size(px(2.), h),
                                        ),
                                        color,
                                    ));
                                }
                            },
                        )
                        .h(px(20.))
                        .flex_1()
                        .min_w_0(),
                    ),
            );
        }
        for (kind, label) in [
            (ImpactKind::GarbageCollection, TextKey::MemoryAnalysisGc),
            (ImpactKind::MainRunning, TextKey::MemoryAnalysisRunning),
            (ImpactKind::Runnable, TextKey::MemoryAnalysisRunnable),
            (ImpactKind::ActualFrame, TextKey::MemoryAnalysisFrames),
        ] {
            let Some(signal) = report.signals.iter().find(|s| s.kind == kind) else {
                continue;
            };
            let events = signal.events.clone();
            let start = report.start_ns;
            let colors = *colors;
            let mut lane = div().flex().items_center().gap_2().child(
                studio::supporting(lang.text(label), &colors)
                    .w(px(172.))
                    .flex_shrink_0(),
            );
            let bar = canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    window.paint_quad(fill(bounds, colors.section_background));
                    for event in &events {
                        let a = (event.start_ns - start) as f64 / duration as f64;
                        let b = (event.end_ns - start) as f64 / duration as f64;
                        let x = bounds.origin.x + bounds.size.width * a as f32;
                        let width = (bounds.size.width * (b - a) as f32).max(px(1.));
                        window.paint_quad(fill(
                            Bounds::new(point(x, bounds.origin.y + px(3.)), size(width, px(14.))),
                            colors.accent,
                        ));
                    }
                },
            )
            .flex_1()
            .min_w_0()
            .h(px(20.));
            lane = lane.child(bar);
            page = page.child(lane);
            page = page.child(studio::supporting(
                format!("{}: {}", lang.text(label), signal.events.len()),
                &colors,
            ));
            let status = match signal.coverage {
                ImpactCoverage::Unavailable => Some(TextKey::MemoryAnalysisMissing),
                ImpactCoverage::NoEventsInWindow => Some(TextKey::MemoryAnalysisNone),
                ImpactCoverage::Truncated | ImpactCoverage::Incomplete => {
                    Some(TextKey::MemoryAnalysisClipped)
                }
                ImpactCoverage::Observed => None,
            };
            if let Some(status) = status {
                page = page.child(studio::supporting(lang.text(status), &colors));
            }
            if kind == ImpactKind::ActualFrame && !signal.events.is_empty() {
                let durations: Vec<_> = signal
                    .events
                    .iter()
                    .map(|e| e.end_ns - e.start_ns)
                    .collect();
                page = page.child(studio::supporting(
                    lang.format(
                        TextKey::MemoryAnalysisFramesDuration,
                        &[
                            (
                                "min",
                                &format!("{:.3}", *durations.iter().min().unwrap() as f64 / 1e6),
                            ),
                            (
                                "max",
                                &format!("{:.3}", *durations.iter().max().unwrap() as f64 / 1e6),
                            ),
                            ("count", &durations.len()),
                        ],
                    ),
                    &colors,
                ));
            }
            for e in signal.events.iter().take(8) {
                page = page.child(studio::supporting(
                    format!(
                        "{:.3}–{:.3} ms · {}",
                        (e.start_ns - report.start_ns) as f64 / 1e6,
                        (e.end_ns - report.start_ns) as f64 / 1e6,
                        e.label.as_deref().unwrap_or("—")
                    ),
                    &colors,
                ));
            }
            if signal.events.len() > 8 {
                page = page.child(studio::supporting(
                    lang.text(TextKey::MemoryAnalysisEventPreview),
                    &colors,
                ));
            }
        }
        page.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn scope_invalidation_cancels_pending_timeline_and_clears_selection() {
        let token = CancellationToken::new();
        let mut ui = AnalysisUi::default();
        ui.cancel = Some(token.clone());
        ui.loading = true;
        ui.timeline_key = Some((SourceDigest::from_bytes([1; 32]), 1, 1, 2));
        ui.zoom = Some((1, None, 1));
        ui.expanded.insert((1, None, 1));
        let generation = ui.generation;
        ui.invalidate();
        assert!(token.is_cancelled());
        assert!(!ui.loading);
        assert!(ui.timeline_key.is_none());
        assert!(ui.expanded.is_empty());
        assert!(ui.zoom.is_none());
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
}
