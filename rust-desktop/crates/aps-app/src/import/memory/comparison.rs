//! Class-level snapshot comparison. Object IDs never cross snapshots.
//!
//! MemorySnapshotComparison.kt is the behavior oracle: A/B snapshot selection
//! from the open snapshot tabs, a Compare action, and a typed class table
//! (Class / A Count / B Count / Delta Count / A Retained / B Retained /
//! Delta Retained) sorted by absolute retained delta. Metrics the worker did
//! not publish stay an em dash; nothing is inferred across dumps.
use super::ImportWorkspace;
use super::dominators::{memory_heap_distribution, memory_summary_row};
use super::state::{ClassifierDelta, ComparisonReport, InspectorTab, MemoryTable, MemoryViewMode};
use super::widgets::{
    TABLE_FONT, TABLE_HEADER_HEIGHT, TABLE_LINE, TABLE_ROW_HEIGHT, header_cell, metric_cell,
    resizable_header, toolbar_button,
};
use crate::studio::{self, StudioColors};
use aps_memory::{ClassStats, ClassifierRow, MemorySnapshot};
use aps_ui_foundation::{Language, TextKey, typography};
use gpui_kit::{
    component::{
        Disableable,
        button::{Button, ButtonVariants},
        menu::{DropdownMenu, PopupMenuItem},
        scroll::{Scrollbar, ScrollbarAxis},
    },
    prelude::*,
    *,
};
use std::sync::Arc;

/// A callback must still point to the same tab and published HPROF projection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DrilldownSnapshot {
    tab: u64,
    source: String,
    mapping: Option<String>,
}

impl DrilldownSnapshot {
    pub(super) fn new(tab: u64, snapshot: &MemorySnapshot) -> Self {
        Self {
            tab,
            source: snapshot.source_digest.clone(),
            mapping: snapshot.mapping_digest.clone(),
        }
    }

    pub(super) fn matches(&self, tab: u64, snapshot: &MemorySnapshot) -> bool {
        self.tab == tab
            && self.source == snapshot.source_digest
            && self.mapping == snapshot.mapping_digest
    }
}

pub(in crate::import) struct DrilldownReturn {
    origin: DrilldownSnapshot,
    destination: DrilldownSnapshot,
    view: MemoryViewMode,
}

#[derive(Clone, Copy)]
enum ComparisonSide {
    A,
    B,
}

impl ComparisonSide {
    fn count(self, row: &ClassifierDelta) -> u64 {
        match self {
            Self::A => row.a_count,
            Self::B => row.b_count,
        }
    }
}

fn drilldown_class(stats: &ClassStats) -> ClassifierRow {
    // Compare's whole-snapshot class count can span several heaps. This is
    // not the first matching per-heap classifier leaf.
    ClassifierRow {
        id: format!("class:{}", stats.class_name),
        label: display_class_name(stats),
        class_name: Some(stats.class_name.clone()),
        total_count: stats.instance_count,
        shallow_size: stats.shallow_size,
        retained_size: stats.retained_size,
        ..ClassifierRow::default()
    }
}

impl ImportWorkspace {
    fn drilldown_snapshot(&self, tab: u64) -> Option<&MemorySnapshot> {
        if self.memory_snapshot_id == Some(tab) {
            return self.memory_state.snapshot.as_deref();
        }
        self.memory_snapshots
            .iter()
            .find(|snapshot| snapshot.id == tab)?
            .state
            .snapshot
            .as_deref()
    }

    fn drilldown_allowed(&self) -> bool {
        !self.busy
            && !self.export_busy
            && !self.memory_state.loading
            && !self.memory_capture.in_progress
    }

    pub(super) fn memory_open_evidence_drilldown(
        &mut self,
        target: DrilldownSnapshot,
        class_name: &str,
        object_id: Option<u64>,
        origin_view: MemoryViewMode,
        cx: &mut Context<Self>,
    ) {
        if self.memory_state.view_mode != origin_view || !self.drilldown_allowed() {
            return;
        }
        let (Some(origin_tab), Some(origin_snapshot)) = (
            self.memory_snapshot_id,
            self.memory_state.snapshot.as_deref(),
        ) else {
            return;
        };
        let origin = DrilldownSnapshot::new(origin_tab, origin_snapshot);
        // Findings never refer to a different tab, even if it loaded identical
        // file bytes and happens to contain the same object ID.
        if origin_view == MemoryViewMode::LeakAnalysis && origin != target {
            return;
        }
        let Some(snapshot) = self
            .drilldown_snapshot(target.tab)
            .filter(|snapshot| target.matches(target.tab, snapshot))
        else {
            return;
        };
        let class = snapshot
            .classes
            .iter()
            .find(|stats| stats.class_name == class_name)
            .map(drilldown_class);
        if class.is_none() && object_id.is_none() {
            self.memory_state.notice = Some(
                self.language
                    .text(TextKey::MemoryDiffDrilldownUnavailable)
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        self.select_memory_snapshot(target.tab, cx);
        if self.memory_snapshot_id != Some(target.tab) {
            return;
        }
        self.memory_set_view_mode(MemoryViewMode::Classes, cx);
        self.memory_drilldown_return = Some(DrilldownReturn {
            origin,
            destination: target,
            view: origin_view,
        });
        self.memory_apply_filter(aps_memory::MemoryFilter::default(), cx);
        if let Some(class) = class {
            self.memory_select_classifier(class, cx);
        }
        if let Some(id) = object_id {
            self.memory_open_drilldown_instance(id, cx);
        }
    }

    fn memory_open_comparison_drilldown(
        &mut self,
        report: &Arc<ComparisonReport>,
        side: ComparisonSide,
        class_name: &str,
        cx: &mut Context<Self>,
    ) {
        // A report can remain in a virtual row callback after the A/B dropdown
        // changes. Validate freshness before selecting the endpoint tab.
        if !self
            .memory_current_comparison()
            .is_ok_and(|current| Arc::ptr_eq(&current, report))
        {
            return;
        }
        let Some((a, b)) = self.memory_state.comparison_pair else {
            return;
        };
        let (tab, source, mapping) = match side {
            ComparisonSide::A => (a, &report.a_digest, &report.a_mapping_digest),
            ComparisonSide::B => (b, &report.b_digest, &report.b_mapping_digest),
        };
        self.memory_open_evidence_drilldown(
            DrilldownSnapshot {
                tab,
                source: source.clone(),
                mapping: mapping.clone(),
            },
            class_name,
            None,
            MemoryViewMode::Diff,
            cx,
        );
    }

    fn drilldown_return(&self) -> Option<&DrilldownReturn> {
        let route = self.memory_drilldown_return.as_ref()?;
        let destination = self.memory_state.snapshot.as_deref()?;
        let origin = self.drilldown_snapshot(route.origin.tab)?;
        (self.memory_state.view_mode == MemoryViewMode::Classes
            && self.memory_snapshot_id == Some(route.destination.tab)
            && route
                .destination
                .matches(route.destination.tab, destination)
            && route.origin.matches(route.origin.tab, origin))
        .then_some(route)
    }

    pub(super) fn memory_open_drilldown_instance(&mut self, id: u64, cx: &mut Context<Self>) {
        self.memory_select_instance(id, cx);
        if self.drilldown_return().is_some() {
            self.memory_set_inspector_tab(InspectorTab::References, cx);
            self.memory_set_nearest_root_only(true, cx);
        }
    }

    pub(super) fn drilldown_instance_is_current(
        &self,
        binding: &DrilldownSnapshot,
        id: u64,
    ) -> bool {
        self.memory_state.view_mode == MemoryViewMode::Classes
            && self
                .memory_snapshot_id
                .zip(self.memory_state.snapshot.as_deref())
                .is_some_and(|(tab, snapshot)| binding.matches(tab, snapshot))
            && self
                .memory_state
                .selected_class_instances()
                .iter()
                .any(|row| row.object_id == id)
    }

    pub(super) fn render_memory_drilldown_return(
        &self,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let route = self.drilldown_return()?;
        let label = self.language.text(if route.view == MemoryViewMode::Diff {
            TextKey::MemoryDiffBackToComparison
        } else {
            TextKey::MemoryDiffBackToFindings
        });
        Some(
            toolbar_button(
                "memory-drilldown-return",
                label,
                self.drilldown_allowed(),
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.drilldown_allowed() {
                    return;
                }
                let Some(route) = this.drilldown_return() else {
                    return;
                };
                let (tab, view) = (route.origin.tab, route.view);
                this.memory_drilldown_return = None;
                this.select_memory_snapshot(tab, cx);
                if this.memory_snapshot_id == Some(tab) {
                    this.memory_set_view_mode(view, cx);
                }
            }))
            .into_any_element(),
        )
    }
}

// ---------------------------------------------------------------------------
// Shared dense-memory formatters (Compose MemoryFormatters.kt).
// ---------------------------------------------------------------------------

/// Unavailable metric. The comparison renders a missing retained size or delta
/// as an em dash so the numeric columns stay aligned; nothing is inferred.
pub(super) const UNAVAILABLE_DASH: &str = "\u{2014}";

/// formatBytes: 1 decimal MB / KB, whole bytes below 1 KiB (Locale.US shape).
pub(super) fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.;
    const MB: f64 = 1024. * 1024.;
    let value = bytes as f64;
    if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.1} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

/// integer: grouped decimal counts ("12,451") without a locale dependency.
pub(super) fn format_count(value: u64) -> String {
    let raw = value.to_string();
    let mut grouped = String::with_capacity(raw.len() + raw.len() / 3);
    for (index, digit) in raw.chars().enumerate() {
        if index > 0 && (raw.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// Signed count delta with Compose's signedCount shape.
pub(super) fn signed_count(value: i128) -> String {
    if value > 0 {
        format!("+{}", format_count(value.unsigned_abs() as u64))
    } else if value < 0 {
        format!("-{}", format_count(value.unsigned_abs() as u64))
    } else {
        "0".to_owned()
    }
}

/// Signed byte delta with Compose's signedMemoryBytes shape.
pub(super) fn signed_bytes(value: i128) -> String {
    if value > 0 {
        format!("+{}", format_bytes(value.unsigned_abs() as u64))
    } else if value < 0 {
        format!("-{}", format_bytes(value.unsigned_abs() as u64))
    } else {
        format_bytes(0)
    }
}

/// ClassStats display name: keeps the obfuscated name in parentheses.
pub(super) fn display_class_name(stats: &ClassStats) -> String {
    match stats.obfuscated_class_name.as_deref() {
        Some(obfuscated) => format!("{} ({})", stats.class_name, obfuscated),
        None => stats.class_name.clone(),
    }
}

/// Dense-table row surface. Compose's surfaceContainerLow and surface both map
/// to the workspace-style panel, so the oracle tables have no zebra striping.
pub(super) fn row_background(colors: &StudioColors, _index: usize) -> Rgba {
    colors.panel
}

// ---------------------------------------------------------------------------
// Pure comparison projection.
// ---------------------------------------------------------------------------

/// B - A instance-count delta (never fabricates a cross-dump identity).
pub(super) fn count_delta(row: &ClassifierDelta) -> i128 {
    i128::from(row.b_count) - i128::from(row.a_count)
}

/// B - A shallow-size delta. HPROF histogram rows always carry shallow size.
pub(super) fn shallow_delta(row: &ClassifierDelta) -> i128 {
    i128::from(row.b_shallow) - i128::from(row.a_shallow)
}

/// B - A retained-size delta; unknown when either side is unavailable.
pub(super) fn retained_delta(row: &ClassifierDelta) -> Option<i128> {
    Some(i128::from(row.b_retained?) - i128::from(row.a_retained?))
}

/// Merge two bounded class histograms by class name only. Sorted by absolute
/// retained delta (known deltas first), then class name, exactly the table the
/// Compose diff card shows. Pure so it can run on the background executor.
pub(super) fn compare(
    a: &MemorySnapshot,
    b: &MemorySnapshot,
    a_label: String,
    b_label: String,
) -> Result<ComparisonReport, aps_memory::SnapshotComparisonError> {
    aps_memory::compare_snapshots(a, b, a_label, b_label)
}

pub(super) fn comparison_error_text(
    language: Language,
    error: aps_memory::SnapshotComparisonError,
) -> String {
    use aps_memory::SnapshotComparisonError;
    language
        .text(match error {
            SnapshotComparisonError::SameSnapshot => TextKey::MemoryDiffSameSnapshot,
            SnapshotComparisonError::MappingMismatch => TextKey::MemoryDiffMappingMismatch,
            SnapshotComparisonError::InvalidIdentity => TextKey::MemoryDiffInvalidIdentity,
            SnapshotComparisonError::InvalidCoverage => TextKey::MemoryDiffQueryFailed,
        })
        .to_owned()
}

// ---------------------------------------------------------------------------
// View.
// ---------------------------------------------------------------------------

/// Compose's default selection: A is the newest inactive snapshot, B is the
/// active tab. Once a comparison ran, comparison_pair is authoritative.
fn default_pair(tabs: &[(u64, String, bool)]) -> Option<(u64, u64)> {
    let active = tabs
        .iter()
        .find(|(_, _, active)| *active)
        .map(|(id, _, _)| *id)?;
    let a = tabs
        .iter()
        .filter(|(id, _, _)| *id != active)
        .map(|(id, _, _)| *id)
        .max()?;
    Some((a, active))
}

/// Compose DropdownSelector control with the 13 px body label used by the diff
/// A/B pickers.
fn comparison_selector(
    id: &'static str,
    label: String,
    enabled: bool,
    colors: &StudioColors,
) -> Button {
    Button::new(id)
        .ghost()
        .h(px(26.))
        .px(px(8.))
        .rounded(px(4.))
        .bg(colors.section_background)
        .border_1()
        .border_color(colors.accent)
        .disabled(!enabled)
        .accessibility_label(label.clone())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(typography::BODY))
                        .line_height(px(16.))
                        .text_color(if enabled {
                            colors.accent
                        } else {
                            colors.accent.alpha(0.45)
                        })
                        .whitespace_nowrap()
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(colors.accent.alpha(if enabled { 1. } else { 0.45 }))
                        .child("\u{2304}"),
                ),
        )
}

/// 24 px section-surface header with the shared 1 px accent column grid.
fn comparison_header(
    language: Language,
    widths: &[f32; 10],
    colors: &StudioColors,
    cx: &mut Context<ImportWorkspace>,
) -> AnyElement {
    let labels = [
        (TextKey::MemoryPageDiffClass, false, false),
        (TextKey::MemoryPageMemoryBeforeCount, true, true),
        (TextKey::MemoryPageMemoryAfterCount, true, true),
        (TextKey::MemoryPageMemoryDeltaCount, true, true),
        (TextKey::MemoryDiffBeforeShallow, true, true),
        (TextKey::MemoryDiffAfterShallow, true, true),
        (TextKey::MemoryDiffDeltaShallow, true, true),
        (TextKey::MemoryPageMemoryBeforeRetained, true, true),
        (TextKey::MemoryPageMemoryAfterRetained, true, true),
        (TextKey::MemoryPageMemoryDeltaRetained, true, true),
    ];
    let mut header = div()
        .id("memory-comparison-header-row")
        .w_full()
        .h(px(TABLE_HEADER_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .bg(colors.section_background);
    for (index, (key, right, grid)) in labels.into_iter().enumerate() {
        header = header.child(resizable_header(
            header_cell(
                (index != 0).then_some(widths[index]),
                language.text(key),
                right,
                grid,
                colors,
            ),
            MemoryTable::Comparison,
            index,
            widths[index],
            cx,
        ));
    }
    header.into_any_element()
}

/// 20 px body-compact value cell with the continuous accent column grid.
fn value_cell(width: f32, text: String, color: Rgba, border: Rgba) -> Div {
    div()
        .w(px(width))
        .flex_shrink_0()
        .h_full()
        .flex()
        .items_center()
        .justify_end()
        .px(px(8.))
        .border_l_1()
        .border_color(border)
        .text_size(px(TABLE_FONT))
        .line_height(px(TABLE_LINE))
        .text_color(color)
        .text_align(TextAlign::Right)
        .whitespace_nowrap()
        .text_ellipsis()
        .child(crate::studio::selectable(text))
}

#[allow(clippy::too_many_arguments)]
fn comparison_row(
    index: usize,
    row: &ClassifierDelta,
    colors: &StudioColors,
    language: Language,
    widths: &[f32; 10],
    entity: &Entity<ImportWorkspace>,
    report: &Arc<ComparisonReport>,
    can_drill_down: bool,
) -> AnyElement {
    let count = count_delta(row);
    let retained = retained_delta(row);
    let missing = || UNAVAILABLE_DASH.to_owned();
    let endpoint = |side: ComparisonSide, tag, key| {
        let class_name = row.class_name.clone();
        let workspace = entity.downgrade();
        let report = report.clone();
        toolbar_button(
            (tag, index),
            language.text(key),
            can_drill_down && side.count(row) > 0,
            false,
            colors,
        )
        .h(px(TABLE_ROW_HEIGHT - 2.))
        .flex_shrink_0()
        .on_click(move |_, _, cx| {
            let _ = workspace.update(cx, |this, cx| {
                this.memory_open_comparison_drilldown(&report, side, &class_name, cx)
            });
        })
    };
    div()
        .id(("memory-comparison-row", index))
        .h(px(TABLE_ROW_HEIGHT))
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .bg(row_background(colors, index))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .text_size(px(TABLE_FONT))
                .line_height(px(TABLE_LINE))
                .text_color(colors.text)
                .whitespace_nowrap()
                .text_ellipsis()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(crate::studio::selectable(row.class_name.clone())),
                )
                .child(endpoint(
                    ComparisonSide::A,
                    "memory-diff-open-a",
                    TextKey::MemoryDiffOpenA,
                ))
                .child(endpoint(
                    ComparisonSide::B,
                    "memory-diff-open-b",
                    TextKey::MemoryDiffOpenB,
                )),
        )
        .child(metric_cell(
            Some(widths[1]),
            format_count(row.a_count),
            colors,
        ))
        .child(metric_cell(
            Some(widths[2]),
            format_count(row.b_count),
            colors,
        ))
        .child(value_cell(
            widths[3],
            signed_count(count),
            if count > 0 { colors.error } else { colors.text },
            colors.border,
        ))
        .child(metric_cell(
            Some(widths[4]),
            format_bytes(row.a_shallow),
            colors,
        ))
        .child(metric_cell(
            Some(widths[5]),
            format_bytes(row.b_shallow),
            colors,
        ))
        .child(value_cell(
            widths[6],
            signed_bytes(shallow_delta(row)),
            if shallow_delta(row) > 0 {
                colors.error
            } else {
                colors.text
            },
            colors.border,
        ))
        .child(metric_cell(
            Some(widths[7]),
            row.a_retained.map(format_bytes).unwrap_or_else(missing),
            colors,
        ))
        .child(metric_cell(
            Some(widths[8]),
            row.b_retained.map(format_bytes).unwrap_or_else(missing),
            colors,
        ))
        .child(value_cell(
            widths[9],
            retained.map(signed_bytes).unwrap_or_else(missing),
            if retained.is_some_and(|delta| delta > 0) {
                colors.error
            } else {
                colors.text
            },
            colors.border,
        ))
        .into_any_element()
}

fn snapshot_selector(
    id: &'static str,
    role: TextKey,
    is_a: bool,
    selected: Option<u64>,
    pair: Option<(u64, u64)>,
    tabs: &[(u64, String, bool)],
    language: Language,
    colors: &StudioColors,
    entity: &Entity<ImportWorkspace>,
) -> AnyElement {
    let other = pair.map(|(a, b)| if is_a { b } else { a });
    let label = selected
        .and_then(|id| tabs.iter().find(|tab| tab.0 == id).map(|tab| tab.1.clone()))
        .unwrap_or_else(|| language.text(role).to_owned());
    let menu_entity = entity.clone().downgrade();
    let tabs = tabs.to_vec();
    let button = comparison_selector(id, label, !tabs.is_empty(), colors).dropdown_menu(
        move |menu, _, _| {
            let mut menu = menu.min_w(px(220.));
            for (tab_id, tab_label, _) in &tabs {
                let workspace = menu_entity.clone();
                let tab_id = *tab_id;
                let label = if selected == Some(tab_id) {
                    format!("\u{2713} {tab_label}")
                } else {
                    tab_label.clone()
                };
                let new_pair = if is_a {
                    (tab_id, other.unwrap_or(tab_id))
                } else {
                    (other.unwrap_or(tab_id), tab_id)
                };
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    let _ = workspace.update(cx, |this, cx| {
                        this.memory_select_comparison_pair(new_pair.0, new_pair.1, cx);
                    });
                }));
            }
            menu
        },
    );
    button.into_any_element()
}

fn hint(text: String, color: Rgba) -> AnyElement {
    div()
        .py(px(12.))
        .text_size(px(TABLE_FONT))
        .line_height(px(TABLE_LINE))
        .text_color(color)
        .child(crate::studio::selectable(text))
        .into_any_element()
}

impl ImportWorkspace {
    pub(super) fn render_memory_comparison(
        &mut self,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let language = self.language;
        let column_widths = self.memory_state.comparison_column_widths;
        let loaded = self.memory_state.snapshot.is_some();
        let tabs = self.memory_snapshot_tabs();
        let pair = self
            .memory_state
            .comparison_pair
            .or_else(|| default_pair(&tabs));
        let report = self.memory_current_comparison().ok();
        let loading = self.memory_state.comparison_loading;
        let error = self.memory_state.comparison_error.clone();
        let entity = cx.entity();
        let snapshot_summary = self.memory_state.summary_metrics();
        let leak_suspects = self.memory_state.leak_suspect_count();
        let distribution = self.memory_state.snapshot.as_ref().and_then(|snapshot| {
            (snapshot
                .summary
                .heap_segments
                .iter()
                .any(|segment| segment.size_bytes > 0)
                || !snapshot.classes.is_empty())
            .then(|| {
                memory_heap_distribution(
                    "memory-comparison-distribution",
                    snapshot,
                    colors,
                    language,
                )
            })
        });

        let can_compare = pair.is_some_and(|(a, b)| a != b) && !loading;
        let compare_pair = pair;
        let header = div()
            .id("memory-comparison-header")
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(8.))
            .py(px(4.))
            .child(studio::section_title(
                language.text(TextKey::MemoryPageComparisonTitle),
                colors,
            ))
            .child(snapshot_selector(
                "memory-comparison-select-a",
                TextKey::MemoryPageMemoryCompareA,
                true,
                pair.map(|(a, _)| a),
                pair,
                &tabs,
                language,
                colors,
                &entity,
            ))
            .child(snapshot_selector(
                "memory-comparison-select-b",
                TextKey::MemoryPageMemoryCompareB,
                false,
                pair.map(|(_, b)| b),
                pair,
                &tabs,
                language,
                colors,
                &entity,
            ))
            .child(
                toolbar_button(
                    "memory-comparison-run",
                    language.text(TextKey::MemoryPageMemoryCompare),
                    can_compare,
                    false,
                    colors,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some((a, b)) = compare_pair {
                        this.memory_set_comparison_pair(a, b, cx);
                    }
                })),
            );

        let mut body = div()
            .id("memory-comparison-body")
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(studio::supporting(
                language.text(TextKey::MemoryPageMemoryCompareLimit),
                colors,
            ));

        if loading {
            body = body.child(hint(
                language.text(TextKey::MemoryPageWorking).to_owned(),
                colors.secondary_text,
            ));
        } else if let Some(error) = error {
            body = body.child(hint(error, colors.error));
        } else if let Some(report) = report {
            let summary = format!(
                "{}: {}  |  {}: {}",
                language.text(TextKey::MemoryPageMemoryCompareA),
                report.a_label,
                language.text(TextKey::MemoryPageMemoryCompareB),
                report.b_label
            );
            body = body.child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .pb(px(4.))
                    .child(studio::dense_label(summary, colors.secondary_text))
                    .child(studio::dense_label(
                        language
                            .format(TextKey::MemoryPageClasses, &[("arg_1", &report.rows.len())]),
                        colors.secondary_text,
                    )),
            );
            let mut table = studio::card(colors)
                .id("memory-comparison-table")
                .flex_1()
                .min_h_0()
                .w_full()
                .p_0()
                .gap_0()
                .child(comparison_header(language, &column_widths, colors, cx))
                .child(studio::divider(colors));
            if report.rows.is_empty() {
                table = table.child(hint(
                    language.text(TextKey::MemoryPageMemoryNoGrowth).to_owned(),
                    colors.secondary_text,
                ));
                body = body.child(table);
            } else {
                let scroll_handle = self.memory_state.comparison_scroll.clone();
                let report_for_list = report.clone();
                let colors_copy = *colors;
                let can_drill_down = self.drilldown_allowed();
                let list = uniform_list("memory-comparison-rows", report.rows.len(), {
                    let report = report_for_list;
                    move |range, _, _| {
                        let mut items = Vec::with_capacity(range.len());
                        for index in range {
                            if let Some(row) = report.rows.get(index) {
                                items.push(comparison_row(
                                    index,
                                    row,
                                    &colors_copy,
                                    language,
                                    &column_widths,
                                    &entity,
                                    &report,
                                    can_drill_down,
                                ));
                            }
                        }
                        items
                    }
                })
                .h_full()
                .w_full()
                .track_scroll(&scroll_handle);
                table = table.child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(list)
                        .child(
                            div().absolute().inset_0().child(
                                Scrollbar::new(&scroll_handle)
                                    .id("memory-comparison-scrollbar")
                                    .axis(ScrollbarAxis::Vertical)
                                    .viewport_from_layout(),
                            ),
                        ),
                );
                body = body.child(table);
            }
        } else {
            body = body.child(hint(
                language
                    .text(if pair.is_some() {
                        TextKey::MemoryDiffNotPublished
                    } else {
                        TextKey::MemoryPageDiffUnavailable
                    })
                    .to_owned(),
                colors.secondary_text,
            ));
        }

        let mut root = div()
            .id("memory-comparison")
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(4.))
            // Compose wraps Diff in MemoryInvestigationWorkspace: the whole
            // snapshot metrics and heap distribution stay visible above the
            // class-level comparison.
            .child(
                div()
                    .id("memory-comparison-kpis")
                    .w_full()
                    .h(px(44.))
                    .flex_shrink_0()
                    .child(memory_summary_row(
                        "memory-comparison-summary",
                        &snapshot_summary,
                        leak_suspects,
                        loaded,
                        language,
                        colors,
                    )),
            );
        if let Some(distribution) = distribution {
            root = root.child(distribution);
        }
        root.child(header)
            .child(studio::divider(colors))
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aps_memory::ClassStats;

    fn class(name: &str, count: u64, retained: Option<u64>) -> ClassStats {
        ClassStats {
            class_name: name.to_owned(),
            instance_count: count,
            retained_size: retained,
            ..ClassStats::default()
        }
    }

    #[::core::prelude::v1::test]
    fn drilldown_rejects_different_tab_source_and_mapping_even_with_same_class() {
        let dump = MemorySnapshot {
            source_digest: "a".repeat(64),
            classes: vec![class("example.Same", 1, None)],
            ..MemorySnapshot::default()
        };
        let anchor = DrilldownSnapshot::new(7, &dump);
        assert!(anchor.matches(7, &dump));
        assert!(!anchor.matches(9, &dump));
        let mut changed = dump;
        changed.mapping_digest = Some("b".repeat(64));
        assert!(!anchor.matches(7, &changed));
        changed.mapping_digest = None;
        changed.source_digest = "c".repeat(64);
        assert!(!anchor.matches(7, &changed));
    }

    #[::core::prelude::v1::test]
    fn diff_class_drilldown_keeps_whole_snapshot_scope_and_side_specific_counts() {
        let mut stats = class("example.Same", 12, Some(100));
        stats.heap_names = vec!["app".to_owned(), "zygote".to_owned()];
        let row = drilldown_class(&stats);
        assert!(row.is_leaf());
        assert_eq!(row.total_count, 12);
        assert_eq!(row.heap_name, None);
        assert_eq!(row.class_name.as_deref(), Some("example.Same"));
        let delta = ClassifierDelta {
            a_count: 12,
            b_count: 0,
            ..ClassifierDelta::default()
        };
        assert_eq!(ComparisonSide::A.count(&delta), 12);
        assert_eq!(ComparisonSide::B.count(&delta), 0);
    }

    #[::core::prelude::v1::test]
    fn formatters_match_compose_memory_formatters() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(32), "32 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(6 * 1024 * 1024), "6.0 MB");
        assert_eq!(format_count(12451), "12,451");
        assert_eq!(format_count(384), "384");
        assert_eq!(signed_count(2), "+2");
        assert_eq!(signed_count(-3), "-3");
        assert_eq!(signed_count(0), "0");
        assert_eq!(signed_bytes(2048), "+2.0 KB");
        assert_eq!(signed_bytes(-1024), "-1.0 KB");
        assert_eq!(signed_bytes(0), "0 B");
    }

    #[::core::prelude::v1::test]
    fn compare_merges_by_name_sorts_by_absolute_retained_delta_and_keeps_unknown() {
        let a = MemorySnapshot {
            source_digest: "a".repeat(64),
            classes: vec![
                class("example.Same", 2, Some(100)),
                class("example.Grown", 1, Some(10)),
                class("example.Unknown", 3, None),
            ],
            ..MemorySnapshot::default()
        };
        let b = MemorySnapshot {
            source_digest: "b".repeat(64),
            classes: vec![
                class("example.Same", 2, Some(100)),
                class("example.Grown", 1, Some(1000)),
                class("example.Unknown", 4, Some(7)),
            ],
            ..MemorySnapshot::default()
        };
        let mut a = a;
        let mut b = b;
        a.metadata.class_count = a.classes.len() as u64;
        b.metadata.class_count = b.classes.len() as u64;
        let report = compare(&a, &b, "a.hprof".into(), "b.hprof".into()).unwrap();
        assert_eq!(report.rows.len(), 3);
        assert_eq!(report.rows[0].class_name, "example.Grown");
        assert_eq!(retained_delta(&report.rows[0]), Some(990));
        assert_eq!(shallow_delta(&report.rows[0]), 0);
        assert_eq!(count_delta(&report.rows[0]), 0);
        let unknown = report
            .rows
            .iter()
            .find(|row| row.class_name == "example.Unknown")
            .unwrap();
        assert_eq!(retained_delta(unknown), None);
        assert_eq!(shallow_delta(unknown), 0);
        assert_eq!(count_delta(unknown), 1);
        assert_eq!(report.rows.last().unwrap().class_name, "example.Unknown");
    }
}
