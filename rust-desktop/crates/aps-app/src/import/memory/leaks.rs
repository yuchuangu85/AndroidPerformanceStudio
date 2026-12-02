//! Leak Analysis page.
//!
//! APS HPROF heuristics and imported offline LeakCanary/Shark reports are
//! separate from the opt-in live status and frozen producer reports.
use super::ImportWorkspace;
use super::comparison::{DrilldownSnapshot, row_background};
use super::state::{LeakTab, MemoryTable, MemoryViewMode};
use super::widgets::{
    TABLE_FONT, TABLE_HEADER_HEIGHT, TABLE_LINE, TABLE_ROW_HEIGHT, column_resize_overlay,
    header_cell, toolbar_button,
};
use crate::studio::{self, StudioColors};
use aps_memory::shark::{HprofBinding, SharkError, SharkReport, load_report};
use aps_memory::{ActivityLeak, LeakSuspect, LifecycleLeakObject, MemorySnapshot, ObjectReference};
use aps_ui_foundation::{Language, TextKey};
use gpui_kit::{
    component::scroll::{Scrollbar, ScrollbarAxis},
    prelude::*,
    *,
};
use std::rc::Rc;
use std::sync::Arc;

const LEAK_COUNT_WIDTH: f32 = 78.;
const LEAK_RETAINED_WIDTH: f32 = 96.;

const LEAK_TABS: [LeakTab; 3] = [LeakTab::Suspects, LeakTab::Activities, LeakTab::Lifecycle];

#[derive(Default)]
pub(in crate::import) struct OfflineSharkState {
    pub(in crate::import) report: Option<Arc<SharkReport>>,
    show_external: bool,
    busy: bool,
    error: Option<OfflineSharkError>,
    selected: usize,
    from_live_agent: bool,
}

impl OfflineSharkState {
    pub(super) fn external_selected(&self) -> bool {
        self.show_external
    }

    pub(super) fn active_report(&self) -> Option<&SharkReport> {
        (self.show_external && !self.busy && self.error.is_none())
            .then_some(())
            .and(self.report.as_deref())
    }
}

#[derive(Clone, Copy)]
enum OfflineSharkError {
    Picker,
    Report(SharkError),
}

fn localized<'a>(language: Language, en: &'a str, zh: &'a str) -> &'a str {
    if language.resolved() == Language::SimplifiedChinese {
        zh
    } else {
        en
    }
}

/// One bounded row of the active HPROF finding kind.
#[derive(Clone)]
enum LeakRowData {
    Suspect(LeakSuspect),
    Activity(ActivityLeak),
    Lifecycle(LifecycleLeakObject),
}

impl LeakRowData {
    fn drilldown(&self) -> (&str, Option<u64>) {
        match self {
            Self::Suspect(row) => (
                &row.class_name,
                representative_object(&row.reference_chain, &row.class_name),
            ),
            Self::Activity(row) => (
                &row.class_name,
                representative_object(&row.reference_chain, &row.class_name),
            ),
            Self::Lifecycle(row) => (&row.class_name, Some(row.object_id)),
        }
    }
}

fn representative_object(chain: &[ObjectReference], class: &str) -> Option<u64> {
    // The engine orders the representative chain from a GC root to the
    // candidate. If coverage omitted or truncated its terminal object, do
    // not pick an arbitrary same-class instance or an intermediate hop.
    let [root, ..] = chain else {
        return None;
    };
    let target = chain.last()?;
    (root.root_kind.is_some() && target.class_name == class && target.object_id != 0)
        .then_some(target.object_id)
}

impl ImportWorkspace {
    pub(super) fn render_memory_leak_analysis(
        &mut self,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let language = self.language;
        let source_tabs = self.render_leak_sources(colors, cx);
        if self.memory_live_agent.selected {
            return studio::page_fill(colors)
                .id("memory-leak-live-agent-page")
                .child(source_tabs)
                .child(self.render_memory_live_agent(colors, cx))
                .into_any_element();
        }
        if self.memory_shark.show_external {
            return studio::page_fill(colors)
                .id("memory-leak-analysis-page")
                .child(source_tabs)
                .child(self.render_offline_shark_report(colors, cx))
                .into_any_element();
        }
        let active = self.memory_state.leak_tab;
        let snapshot = self.memory_state.snapshot.clone();
        let binding = self
            .memory_snapshot_id
            .zip(snapshot.as_deref())
            .map(|(tab, snapshot)| DrilldownSnapshot::new(tab, snapshot));
        let totals = finding_totals(snapshot.as_deref());
        let total = match active {
            LeakTab::Suspects => totals[0],
            LeakTab::Activities => totals[1],
            LeakTab::Lifecycle => totals[2],
        };
        let rows: Rc<Vec<LeakRowData>> = Rc::new(rows_for(active, snapshot.as_deref()));
        let entity = cx.entity();
        let column_widths: &[f32] = match active {
            LeakTab::Suspects => &self.memory_state.leak_suspects_column_widths,
            LeakTab::Activities => &self.memory_state.leak_activities_column_widths,
            LeakTab::Lifecycle => &self.memory_state.leak_lifecycle_column_widths,
        };

        let summary = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(studio::section_title(
                language.text(TextKey::MemoryPageMemoryLeaks),
                colors,
            ))
            .child(
                div().flex_1().min_w_0().child(
                    studio::supporting(language.text(TextKey::MemoryPageMemoryLeaksDetail), colors)
                        .whitespace_nowrap()
                        .text_ellipsis(),
                ),
            );

        let notes = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(studio::supporting(
                language.text(TextKey::MemoryPageOfflineEvidence),
                colors,
            ))
            .child(
                div().flex_1().min_w_0().child(
                    studio::supporting(language.text(TextKey::MemoryPageEvidenceBoundary), colors)
                        .whitespace_nowrap()
                        .text_ellipsis(),
                ),
            );

        let mut tabs = div().w_full().flex().items_center().gap(px(4.));
        for (index, tab) in LEAK_TABS.into_iter().enumerate() {
            let label = format!("{} ({})", language.text(tab.label()), totals[index]);
            tabs = tabs.child(
                toolbar_button(
                    ("memory-leak-tab", index),
                    label,
                    true,
                    tab == active,
                    colors,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.memory_set_leak_tab(tab, cx))),
            );
        }
        let start = usize::from(!rows.is_empty());
        tabs = tabs.child(div().flex_1()).child(studio::supporting(
            language.format(
                TextKey::MemoryPageMemoryPageRange,
                &[("arg_1", &start), ("arg_2", &rows.len()), ("arg_3", &total)],
            ),
            colors,
        ));

        let mut table = studio::card(colors)
            .flex_1()
            .min_h_0()
            .w_full()
            .p_0()
            .gap_0()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .p(px(8.))
                    .child(studio::section_title(
                        language.text(TextKey::MemoryPageLeakFindings),
                        colors,
                    ))
                    .child(studio::supporting(
                        language.format(TextKey::MemoryPageCountValue, &[("arg_1", &rows.len())]),
                        colors,
                    )),
            );
        if rows.is_empty() {
            table = table.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .p(px(8.))
                    .text_size(px(TABLE_FONT))
                    .line_height(px(TABLE_LINE))
                    .text_color(colors.secondary_text)
                    .child(crate::studio::selectable(
                        language.text(empty_key(snapshot.as_deref())).to_owned(),
                    )),
            );
        } else {
            table = table
                .child(leak_table_header(
                    active,
                    language,
                    column_widths,
                    colors,
                    cx,
                ))
                .child(studio::divider(colors));
            let colors_copy = *colors;
            let rows_for_list = rows.clone();
            let entity = entity.clone();
            let column_widths = column_widths.to_vec();
            let list = uniform_list("memory-leak-rows", rows_for_list.len(), {
                let rows = rows_for_list.clone();
                move |range, _, _| {
                    let mut items = Vec::with_capacity(range.len());
                    for index in range {
                        if let Some(row) = rows.get(index) {
                            items.push(leak_row(
                                index,
                                row,
                                entity.clone(),
                                language,
                                &colors_copy,
                                &column_widths,
                                binding.clone(),
                            ));
                        }
                    }
                    items
                }
            })
            .h_full()
            .w_full()
            .track_scroll(&self.memory_state.leaks_scroll);
            table = table.child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(list)
                    .child(vertical_scrollbar(
                        "memory-leak-rows-scrollbar",
                        &self.memory_state.leaks_scroll,
                    )),
            );
        }

        studio::page_fill(colors)
            .id("memory-leak-analysis-page")
            .child(source_tabs)
            .child(summary)
            .child(notes)
            .child(tabs)
            .child(table)
            .into_any_element()
    }
    fn render_leak_sources(&self, colors: &StudioColors, cx: &mut Context<Self>) -> AnyElement {
        let language = self.language;
        let live = self.memory_live_agent.selected;
        let external = !live && self.memory_shark.show_external;
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                toolbar_button(
                    "memory-leak-source-aps",
                    localized(language, "APS HPROF rules", "APS HPROF 规则"),
                    true,
                    !external && !live,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.stop_memory_live_agent(cx);
                    this.memory_live_agent.selected = false;
                    this.memory_shark.show_external = false;
                    cx.notify();
                })),
            )
            .child(
                toolbar_button(
                    "memory-leak-source-shark",
                    localized(
                        language,
                        "Offline LeakCanary / Shark",
                        "离线 LeakCanary / Shark",
                    ),
                    true,
                    external,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.stop_memory_live_agent(cx);
                    this.memory_live_agent.selected = false;
                    this.memory_shark.show_external = true;
                    cx.notify();
                })),
            )
            .child(
                toolbar_button(
                    "memory-leak-source-live",
                    localized(language, "Live Agent", "实时 Agent"),
                    true,
                    live,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| this.select_memory_live_agent(cx))),
            )
            .into_any_element()
    }

    pub(super) fn install_memory_live_shark_report(
        &mut self,
        report: &aps_memory::live_agent::LiveAgentReport,
        cx: &mut Context<Self>,
    ) {
        if self.memory_shark.busy
            || !self.memory_live_agent.selected
            || !self
                .memory_live_agent
                .has_report(&report.report.report_sha256)
        {
            return;
        }
        self.stop_memory_live_agent(cx);
        self.memory_live_agent.selected = false;
        self.memory_shark.show_external = true;
        self.memory_shark.report = Some(Arc::new(report.report.clone()));
        self.memory_shark.from_live_agent = true;
        self.memory_shark.selected = 0;
        self.memory_shark.error = None;
        cx.notify();
    }

    fn import_offline_shark_report(&mut self, cx: &mut Context<Self>) {
        if self.memory_shark.busy {
            return;
        }
        self.memory_shark.busy = true;
        self.memory_shark.error = None;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                localized(
                    self.language,
                    "Open an APS Shark JSON report",
                    "选择 APS Shark JSON 报告",
                )
                .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let result = match picker.await {
                Ok(Ok(Some(paths))) if paths.len() == 1 => {
                    let path = paths.into_iter().next().expect("one selected path");
                    Some(cx.background_executor().spawn(async move {
                        load_report(&path).map_err(OfflineSharkError::Report)
                    }).await)
                }
                Ok(Err(_)) => Some(Err(OfflineSharkError::Picker)),
                _ => None,
            };
            let _ = this.update(cx, |this, cx| {
                let state = &mut this.memory_shark;
                state.busy = false;
                match result {
                    Some(Ok(report)) => {
                        state.report = Some(Arc::new(report));
                        state.from_live_agent = false;
                        state.selected = 0;
                    }
                    Some(Err(error)) => state.error = Some(error),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn render_offline_shark_report(
        &self,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &self.memory_shark;
        let lang = self.language;
        let mut card = studio::card(colors).w_full().flex_1().min_h_0().child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(studio::section_title(
                    localized(lang, "External offline report", "外部离线报告"),
                    colors,
                ))
                .child(div().flex_1())
                .child(
                    toolbar_button(
                        "memory-shark-import",
                        if state.busy {
                            localized(lang, "Opening report…", "正在打开报告…")
                        } else {
                            localized(lang, "Import report", "导入报告")
                        },
                        !state.busy,
                        false,
                        colors,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.import_offline_shark_report(cx))),
                ),
        )
        .child(studio::supporting(
            localized(
                lang,
                "Accepts aps-shark-report v1 JSON only. External claims are not APS findings; live monitoring is disabled.",
                "仅支持 aps-shark-report v1 JSON。外部报告不等同于 APS 发现项；实时监听仍禁用。",
            ),
            colors,
        ));
        if let Some(error) = state.error {
            let msg = match error {
                OfflineSharkError::Picker => lang.text(TextKey::ImportUiFilePickerFailed),
                OfflineSharkError::Report(SharkError::Unreadable) => localized(
                    lang,
                    "Cannot read the selected report file.",
                    "无法读取所选报告文件。",
                ),
                OfflineSharkError::Report(SharkError::SizeLimit) => localized(
                    lang,
                    "Report exceeds the 1 MiB limit.",
                    "报告超过 1 MiB 限制。",
                ),
                OfflineSharkError::Report(SharkError::UnsupportedFormat) => localized(
                    lang,
                    "Only aps-shark-report v1 is supported.",
                    "仅支持 aps-shark-report v1。",
                ),
                OfflineSharkError::Report(SharkError::InvalidReport) => localized(
                    lang,
                    "Invalid report JSON, fields or coverage.",
                    "报告 JSON、字段或覆盖信息无效。",
                ),
            };
            card = card.child(studio::supporting(msg, colors));
        }
        let Some(report) = state.report.as_deref() else {
            return card.into_any_element();
        };
        if state.from_live_agent {
            card = card.child(studio::supporting(
                localized(
                    lang,
                    "Frozen from the live Agent; not an active connection.",
                    "来自实时 Agent 的冻结报告，当前不是实时连接。",
                ),
                colors,
            ));
        }
        if let Some(ai_report) = state.active_report()
            && let Ok(evidence) = aps_memory::diagnosis::automation::shark_summary(ai_report)
            && let Some(id) = evidence["evidenceId"].as_str()
        {
            card = card.child(studio::supporting(
                format!("{} · {id}", localized(lang, "AI evidence", "AI 证据")),
                colors,
            ));
        }
        let snapshot = self.memory_state.snapshot.as_deref();
        let active_digest = snapshot.map(|snapshot| snapshot.source_digest.as_str());
        let binding = report.hprof_binding(active_digest);
        let binding_note = match binding {
            HprofBinding::Unbound => localized(
                lang,
                "No HPROF binding; object navigation disabled.",
                "未绑定 HPROF；不支持对象跳转。",
            ),
            HprofBinding::NoActiveSnapshot => localized(
                lang,
                "Open the bound HPROF to navigate to objects.",
                "打开已绑定的 HPROF 后可跳转到对象。",
            ),
            HprofBinding::Mismatch => localized(
                lang,
                "Active HPROF SHA-256 does not match; object navigation disabled.",
                "当前 HPROF SHA-256 不匹配；不支持对象跳转。",
            ),
            HprofBinding::ExactMatch => localized(
                lang,
                "Active HPROF SHA-256 matches the report binding.",
                "当前 HPROF SHA-256 与报告绑定一致。",
            ),
        };
        let coverage = &report.coverage;
        let mut body = div()
            .id("memory-shark-report-body")
            .flex()
            .flex_col()
            .gap(px(6.))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(studio::supporting(
                format!(
                    "{} {} · {} {}/{} · {}",
                    report.producer.as_str(),
                    report.producer_version,
                    localized(lang, "Findings", "发现项"),
                    coverage.findings_included,
                    coverage.findings_total,
                    if coverage.chains_truncated {
                        localized(
                            lang,
                            "Producer reports truncated chains",
                            "报告声明引用链已截断",
                        )
                    } else {
                        localized(lang, "No chain truncation declared", "未声明引用链截断")
                    }
                ),
                colors,
            ))
            .child(studio::selectable(format!(
                "{} SHA-256: {}",
                localized(lang, "Report", "报告"),
                report.report_sha256
            )))
            .child(studio::supporting(binding_note, colors));
        if let Some(digest) = &report.hprof_sha256 {
            body = body.child(studio::selectable(format!("HPROF SHA-256: {digest}")));
        }
        let index = state.selected;
        let Some(finding) = report.findings.get(index) else {
            body = body.child(studio::supporting(
                localized(
                    lang,
                    "No findings included in this report.",
                    "报告未包含发现项。",
                ),
                colors,
            ));
            return card.child(body).into_any_element();
        };

        let mut controls = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                toolbar_button(
                    "memory-shark-prev",
                    localized(lang, "Previous", "上一项"),
                    index > 0,
                    false,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.memory_shark.selected = this.memory_shark.selected.saturating_sub(1);
                    cx.notify();
                })),
            )
            .child(studio::supporting(
                format!("{} / {}", index + 1, report.findings.len()),
                colors,
            ))
            .child(
                toolbar_button(
                    "memory-shark-next",
                    localized(lang, "Next", "下一项"),
                    index + 1 < report.findings.len(),
                    false,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.memory_shark.report.as_ref().is_some_and(|report| {
                        this.memory_shark.selected + 1 < report.findings.len()
                    }) {
                        this.memory_shark.selected += 1;
                        cx.notify();
                    }
                })),
            );
        if let (Some(object_id), Some((tab, snapshot))) = (
            report.linked_object(index, active_digest),
            self.memory_snapshot_id.zip(snapshot),
        ) {
            let target = DrilldownSnapshot::new(tab, snapshot);
            let report_digest = report.report_sha256.clone();
            let class_name = finding.class_name.clone();
            let can_open = !self.busy
                && !self.export_busy
                && !self.memory_state.loading
                && !self.memory_capture.in_progress;
            controls = controls.child(
                toolbar_button(
                    "memory-shark-open-object",
                    localized(lang, "Open HPROF object", "打开 HPROF 对象"),
                    can_open,
                    false,
                    colors,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let Some(report) = &this.memory_shark.report else {
                        return;
                    };
                    let active = this
                        .memory_state
                        .snapshot
                        .as_ref()
                        .map(|snapshot| snapshot.source_digest.as_str());
                    if !this.memory_shark.show_external
                        || index != this.memory_shark.selected
                        || report.report_sha256 != report_digest
                        || report.linked_object(index, active) != Some(object_id)
                    {
                        return;
                    }
                    this.memory_open_evidence_drilldown(
                        target.clone(),
                        &class_name,
                        Some(object_id),
                        MemoryViewMode::LeakAnalysis,
                        cx,
                    );
                })),
            );
        }

        body = body
            .child(controls)
            .child(studio::selectable(format!(
                "{} · {}",
                finding.class_name, finding.signature
            )))
            .child(studio::supporting(
                format!(
                    "{}: {}",
                    localized(lang, "Producer retained size", "报告保留大小"),
                    super::auxiliary::memory_optional_bytes(finding.retained_bytes)
                ),
                colors,
            ));
        if let Some(id) = finding.object_id {
            body = body.child(studio::supporting(
                format!(
                    "{}: 0x{id:x}",
                    localized(lang, "Reported object ID", "报告对象 ID")
                ),
                colors,
            ));
        }
        if finding.chain.is_empty() {
            body = body.child(studio::supporting(
                localized(
                    lang,
                    "No path nodes included for this finding.",
                    "此发现项未包含引用链节点。",
                ),
                colors,
            ));
        }
        for (i, node) in finding.chain.iter().enumerate() {
            let field = node.field_name.as_deref().unwrap_or("—");
            body = body.child(studio::selectable(format!(
                "{}. {} · {} · {}",
                i + 1,
                node.node_kind,
                node.class_name,
                field
            )));
        }
        card.child(body).into_any_element()
    }
}

fn finding_totals(snapshot: Option<&MemorySnapshot>) -> [u64; 3] {
    snapshot.map_or([0; 3], |snapshot| {
        [
            snapshot.findings.leak_suspects.total,
            snapshot.findings.activities.total,
            snapshot.findings.lifecycle.total,
        ]
    })
}

fn rows_for(tab: LeakTab, snapshot: Option<&MemorySnapshot>) -> Vec<LeakRowData> {
    let Some(snapshot) = snapshot else {
        return Vec::new();
    };
    match tab {
        LeakTab::Suspects => snapshot
            .findings
            .leak_suspects
            .rows
            .iter()
            .cloned()
            .map(LeakRowData::Suspect)
            .collect(),
        LeakTab::Activities => snapshot
            .findings
            .activities
            .rows
            .iter()
            .cloned()
            .map(LeakRowData::Activity)
            .collect(),
        LeakTab::Lifecycle => snapshot
            .findings
            .lifecycle
            .rows
            .iter()
            .cloned()
            .map(LeakRowData::Lifecycle)
            .collect(),
    }
}

fn empty_key(snapshot: Option<&MemorySnapshot>) -> TextKey {
    let Some(snapshot) = snapshot else {
        return TextKey::MemoryPageMemoryLeaksNoHeap;
    };
    if snapshot.findings.leak_suspects.total == 0
        && snapshot.findings.activities.total == 0
        && snapshot.findings.lifecycle.total == 0
    {
        return TextKey::MemoryPageMemoryLeaksNoCandidates;
    }
    TextKey::MemoryPageLeakNoMatchingFindings
}

/// 24 px section-surface header with the shared 1 px accent column grid.
fn leak_table_header(
    tab: LeakTab,
    language: Language,
    widths: &[f32],
    colors: &StudioColors,
    cx: &mut Context<ImportWorkspace>,
) -> AnyElement {
    let mut header = div()
        .id("memory-leak-table-header")
        .w_full()
        .h(px(TABLE_HEADER_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .bg(colors.section_background);
    match tab {
        LeakTab::Suspects => {
            header = header
                .child(
                    header_cell(
                        None,
                        language.text(TextKey::MemoryPageClassName),
                        false,
                        false,
                        colors,
                    )
                    .pl(px(8.)),
                )
                .child(header_cell(
                    Some(widths[1]),
                    language.text(TextKey::ImportUiReason),
                    true,
                    true,
                    colors,
                ))
                .child(header_cell(
                    Some(widths.get(2).copied().unwrap_or(LEAK_COUNT_WIDTH)),
                    language.text(TextKey::MemoryPageInstances),
                    true,
                    true,
                    colors,
                ))
                .child(header_cell(
                    Some(widths.last().copied().unwrap_or(LEAK_RETAINED_WIDTH)),
                    language.text(TextKey::MemoryPageRetained),
                    true,
                    true,
                    colors,
                ));
        }
        LeakTab::Activities => {
            header = header
                .child(
                    header_cell(
                        None,
                        language.text(TextKey::MemoryPageClassName),
                        false,
                        false,
                        colors,
                    )
                    .pl(px(8.)),
                )
                .child(header_cell(
                    Some(widths[1]),
                    language.text(TextKey::MemoryPageActivityFragmentLeak),
                    true,
                    true,
                    colors,
                ))
                .child(header_cell(
                    Some(widths.get(2).copied().unwrap_or(LEAK_COUNT_WIDTH)),
                    language.text(TextKey::MemoryPageLiveInstances),
                    true,
                    true,
                    colors,
                ))
                .child(header_cell(
                    Some(widths[3]),
                    language.text(TextKey::MemoryPageDestroyedInstances),
                    true,
                    true,
                    colors,
                ))
                .child(header_cell(
                    Some(widths.last().copied().unwrap_or(LEAK_RETAINED_WIDTH)),
                    language.text(TextKey::MemoryPageRetained),
                    true,
                    true,
                    colors,
                ));
        }
        LeakTab::Lifecycle => {
            header = header
                .child(
                    header_cell(
                        None,
                        language.text(TextKey::MemoryPageObjectId),
                        false,
                        false,
                        colors,
                    )
                    .pl(px(8.)),
                )
                .child(header_cell(
                    Some(widths[1]),
                    language.text(TextKey::MemoryPageClassName),
                    true,
                    true,
                    colors,
                ))
                .child(header_cell(
                    Some(widths.get(2).copied().unwrap_or(LEAK_COUNT_WIDTH)),
                    language.text(TextKey::MemoryPageHeap),
                    true,
                    true,
                    colors,
                ));
        }
    }
    header
        .relative()
        .child(column_resize_overlay(
            match tab {
                LeakTab::Suspects => MemoryTable::LeakSuspects,
                LeakTab::Activities => MemoryTable::LeakActivities,
                LeakTab::Lifecycle => MemoryTable::LeakLifecycle,
            },
            widths,
            cx,
        ))
        .into_any_element()
}

/// 20 px / 13 px body cell with the continuous accent column grid.
fn cell(
    width: Option<f32>,
    text: impl Into<SharedString>,
    color: Rgba,
    right: bool,
    grid: bool,
    colors: &StudioColors,
) -> Div {
    let mut cell = div()
        .h_full()
        .flex()
        .items_center()
        .px(px(8.))
        .text_size(px(TABLE_FONT))
        .line_height(px(TABLE_LINE))
        .text_color(color)
        .whitespace_nowrap()
        .text_ellipsis()
        .when(right, |cell| {
            cell.justify_end().text_align(TextAlign::Right)
        })
        .when(grid, |cell| cell.border_l_1().border_color(colors.border));
    if let Some(width) = width {
        cell = cell.w(px(width)).flex_shrink_0();
    } else {
        cell = cell.flex_1().min_w_0();
    }
    cell.child(crate::studio::selectable(text.into()))
}

fn leak_row(
    index: usize,
    row: &LeakRowData,
    entity: Entity<ImportWorkspace>,
    language: Language,
    colors: &StudioColors,
    widths: &[f32],
    binding: Option<DrilldownSnapshot>,
) -> AnyElement {
    let background = row_background(colors, index);
    let mut element = div()
        .id(("memory-leak-row", index))
        .h(px(TABLE_ROW_HEIGHT))
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .bg(background)
        .cursor_pointer();
    let (class_name, exact_object) = row.drilldown();
    let class_name = class_name.to_owned();
    if let Some(binding) = binding {
        element = element.on_click(move |_, _, cx| {
            let binding = binding.clone();
            let _ = entity.update(cx, |this, cx| {
                this.memory_open_evidence_drilldown(
                    binding,
                    &class_name,
                    exact_object,
                    MemoryViewMode::LeakAnalysis,
                    cx,
                )
            });
        });
    }
    match row {
        LeakRowData::Suspect(suspect) => {
            let class_name = suspect.class_name.clone();
            element = element
                .child(cell(None, class_name, colors.text, false, false, colors))
                .child(cell(
                    Some(widths[1]),
                    suspect.reason.clone(),
                    colors.secondary_text,
                    true,
                    true,
                    colors,
                ))
                .child(cell(
                    Some(widths.get(2).copied().unwrap_or(LEAK_COUNT_WIDTH)),
                    suspect.instance_count.to_string(),
                    colors.text,
                    true,
                    true,
                    colors,
                ))
                .child(cell(
                    Some(widths.last().copied().unwrap_or(LEAK_RETAINED_WIDTH)),
                    super::auxiliary::memory_optional_bytes(suspect.retained_size),
                    colors.text,
                    true,
                    true,
                    colors,
                ));
        }
        LeakRowData::Activity(activity) => {
            let class_name = activity.class_name.clone();
            element = element
                .child(cell(None, class_name, colors.text, false, false, colors))
                .child(cell(
                    Some(widths[1]),
                    language.text(TextKey::MemoryPageActivityFragmentLeak),
                    colors.secondary_text,
                    true,
                    true,
                    colors,
                ))
                .child(cell(
                    Some(widths.get(2).copied().unwrap_or(LEAK_COUNT_WIDTH)),
                    activity.live_instance_count.to_string(),
                    colors.text,
                    true,
                    true,
                    colors,
                ))
                .child(cell(
                    Some(widths[3]),
                    activity.destroyed_instance_count.to_string(),
                    colors.text,
                    true,
                    true,
                    colors,
                ))
                .child(cell(
                    Some(widths.last().copied().unwrap_or(LEAK_RETAINED_WIDTH)),
                    super::auxiliary::memory_optional_bytes(activity.retained_size),
                    colors.text,
                    true,
                    true,
                    colors,
                ));
        }
        LeakRowData::Lifecycle(object) => {
            let object_id = object.object_id;
            element = element
                .child(cell(
                    None,
                    format!("0x{object_id:x}"),
                    colors.secondary_text,
                    false,
                    false,
                    colors,
                ))
                .child(cell(
                    Some(widths[1]),
                    object.class_name.clone(),
                    colors.text,
                    true,
                    true,
                    colors,
                ))
                .child(cell(
                    Some(widths.get(2).copied().unwrap_or(LEAK_COUNT_WIDTH)),
                    object
                        .heap_name
                        .clone()
                        .unwrap_or_else(|| "\u{2014}".to_owned()),
                    colors.text,
                    true,
                    true,
                    colors,
                ));
        }
    }
    element.into_any_element()
}

fn vertical_scrollbar(id: &'static str, handle: &UniformListScrollHandle) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .child(
            Scrollbar::new(handle)
                .id(id)
                .axis(ScrollbarAxis::Vertical)
                .viewport_from_layout(),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn leak_table_cells_use_flexible_first_column_and_right_aligned_values() {
        let colors = StudioColors::light();
        let mut first = cell(None, "class", colors.text, false, false, &colors);
        assert_eq!(first.style().flex_grow, Some(1.));
        assert_eq!(first.style().flex_shrink, Some(1.));

        let mut value = cell(Some(220.), "reason", colors.text, true, true, &colors);
        assert_eq!(value.style().flex_shrink, Some(0.));
        assert_eq!(value.style().justify_content, Some(JustifyContent::End));
    }

    #[::core::prelude::v1::test]
    fn leak_drilldown_uses_only_the_representative_terminal_object() {
        let root = ObjectReference {
            object_id: 11,
            root_kind: Some("JNI Global".to_owned()),
            class_name: "com.example.Root".to_owned(),
            ..ObjectReference::default()
        };
        let candidate = ObjectReference {
            object_id: 99,
            field_name: Some("listener".to_owned()),
            class_name: "com.example.Leak".to_owned(),
            ..ObjectReference::default()
        };
        assert_eq!(
            representative_object(&[root.clone(), candidate.clone()], "com.example.Leak"),
            Some(99)
        );
        assert_eq!(
            representative_object(&[root.clone()], "com.example.Leak"),
            None
        );
        assert_eq!(
            representative_object(&[candidate], "com.example.Leak"),
            None
        );
        assert_eq!(representative_object(&[root], "com.example.Other"), None);
        assert_eq!(representative_object(&[], "com.example.Leak"), None);
    }

    #[::core::prelude::v1::test]
    fn empty_state_distinguishes_missing_snapshot_from_no_candidates() {
        assert_eq!(empty_key(None), TextKey::MemoryPageMemoryLeaksNoHeap);
        let snapshot = MemorySnapshot::default();
        assert_eq!(
            empty_key(Some(&snapshot)),
            TextKey::MemoryPageMemoryLeaksNoCandidates
        );
    }
}
