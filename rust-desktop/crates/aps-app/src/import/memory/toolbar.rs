//! Memory Profiler toolbar, snapshot tabs, evidence popover and status bar.
//!
//! Task navigation is separate from evidence views and contextual actions.
//! Snapshot tabs and operation status are separate rows.
use super::super::*;
use super::ImportWorkspace;
use super::state::{MemoryTask, MemoryViewMode};
use super::widgets::{self, toolbar_button};
use crate::studio::{self, StudioColors};
use aps_ui_foundation::{TextKey, typography};
use gpui_kit::{component::popover::Popover, prelude::*, *};

impl ImportWorkspace {
    pub(super) fn render_memory_toolbar(
        &mut self,
        _window: &mut Window,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let language = self.language;
        let current = self.memory_state.view_mode;
        let task = MemoryTask::for_view(current);
        let mut tasks = div()
            .id("memory-task-navigation")
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .overflow_x_scrollbar();
        for item in MemoryTask::ALL {
            tasks = tasks.child(
                toolbar_button(
                    ("memory-task", item as usize),
                    language.text(item.label()),
                    true,
                    task == item,
                    colors,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let mode = item.target(this.memory_state.view_mode);
                    this.memory_set_view_mode(mode, cx);
                })),
            );
        }
        let row = div()
            .id("memory-profiler-toolbar")
            .w_full()
            .h(px(40.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1()
            .px(px(8.))
            .bg(colors.toolbar)
            .child(tasks)
            .child(
                toolbar_button(
                    "memory-run-ai-analysis",
                    language.text(TextKey::FoundationAiAnalysis),
                    self.memory_ai_available(),
                    false,
                    colors,
                )
                .flex_shrink_0()
                .on_click(cx.listener(|_, _, _, cx| cx.emit(crate::evidence::AnalysisRequested))),
            );
        let mut root = div().flex_shrink_0().flex().flex_col().child(row);

        // Evidence views and contextual actions.
        let mut evidence = div()
            .id("memory-evidence-toolbar")
            .min_h(px(36.))
            .flex_shrink_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px(px(8.))
            .py(px(4.))
            .bg(colors.toolbar);
        if task == MemoryTask::HeapInvestigation {
            evidence = evidence.child(
                toolbar_button(
                    "memory-dump-heap",
                    language.text(TextKey::MemoryPageDumpHeap),
                    self.memory_capture_block_reason().is_none(),
                    false,
                    colors,
                )
                .border_color(colors.border)
                .tooltip(self.memory_capture_tooltip())
                .on_click(cx.listener(|this, _, _, cx| this.capture_memory_heap(cx))),
            );
        }
        if task.views().len() > 1 {
            for &mode in task.views() {
                let label = match mode {
                    MemoryViewMode::Diff => TextKey::MemorySnapshotComparison,
                    MemoryViewMode::NativeHeap => TextKey::MemoryEvidenceNativeSamples,
                    MemoryViewMode::SampledArt => TextKey::MemoryEvidenceArtSamples,
                    _ => mode.label(),
                };
                evidence = evidence.child(
                    toolbar_button(
                        ("memory-evidence-view", mode as usize),
                        language.text(label),
                        true,
                        current == mode,
                        colors,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.memory_set_view_mode(mode, cx);
                    })),
                );
            }
        }
        if task == MemoryTask::HeapInvestigation {
            evidence = evidence.child(
                toolbar_button(
                    "memory-mapping",
                    language.text(TextKey::MemoryPageMemoryMapping),
                    self.memory_mapping_enabled(),
                    false,
                    colors,
                )
                .ml(px(8.))
                .border_color(colors.border)
                .on_click(cx.listener(|this, _, _, cx| this.memory_pick_mapping(cx))),
            );
        }
        if matches!(
            task,
            MemoryTask::HeapInvestigation | MemoryTask::Diagnosis | MemoryTask::Allocations
        ) {
            root = root.child(studio::divider(colors)).child(evidence);
        }
        root.into_any_element()
    }

    pub(super) fn render_memory_snapshot_tabs(
        &mut self,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let language = self.language;
        let tabs = self.memory_snapshot_tabs();
        if tabs.is_empty() {
            return div().h(px(0.)).flex_shrink_0().into_any_element();
        }
        let mut row = div()
            .id("memory-snapshot-tabs")
            .h(px(32.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .bg(colors.toolbar)
            .overflow_x_scrollbar()
            .child(
                div()
                    .text_size(px(typography::BODY))
                    .line_height(px(16.))
                    .text_color(colors.secondary_text)
                    .child(language.text(TextKey::MemoryPageSnapshots)),
            );
        for (id, label, active) in tabs {
            let mut tab = div()
                .id(("memory-snapshot-tab", id))
                .h(px(28.))
                .min_w(px(120.))
                .max_w(px(260.))
                .flex()
                .items_center()
                .border_1()
                .border_color(colors.border)
                .rounded(px(0.))
                .bg(if active {
                    colors.selected_row
                } else {
                    colors.panel
                })
                .cursor_pointer()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(8.))
                        .text_size(px(typography::BODY))
                        .line_height(px(16.))
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(colors.text)
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(label),
                );
            tab = tab.child(
                widgets::icon_button(
                    ("memory-snapshot-close", id),
                    "×",
                    !self.memory_state.loading,
                    active,
                    colors,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.close_memory_snapshot(id, cx);
                })),
            );
            tab = tab
                .on_click(cx.listener(move |this, _, _, cx| this.select_memory_snapshot(id, cx)));
            row = row.child(tab);
        }
        row.into_any_element()
    }

    pub(super) fn render_memory_evidence_button(&self, colors: &StudioColors) -> AnyElement {
        let language = self.language;
        let button = toolbar_button(
            "memory-evidence-button",
            language.text(TextKey::MemoryPageMemoryEvidence),
            self.memory_state.snapshot.is_some(),
            false,
            colors,
        );
        let Some(snapshot) = &self.memory_state.snapshot else {
            return button.into_any_element();
        };
        let mut lines = vec![self.memory_state.snapshot_label.clone()];
        lines.extend(evidence_lines(
            snapshot,
            self.memory_state.mapping_loaded,
            self.memory_state.mapping_entries,
            language,
        ));
        let text = lines.join("\n");
        let copy_text = text.clone();
        let colors = *colors;
        Popover::new("memory-evidence-popover")
            .anchor(Anchor::TopRight)
            .trigger(button)
            .content(move |_, _, _| {
                let copy_text = copy_text.clone();
                div()
                    .id("memory-evidence-details")
                    .w(px(440.))
                    .max_h(px(360.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(studio::section_title(
                                language.text(TextKey::MemoryPageMemoryEvidence),
                                &colors,
                            ))
                            .child(
                                toolbar_button(
                                    "memory-evidence-copy",
                                    language.text(TextKey::ShellNotificationCopyAll),
                                    true,
                                    false,
                                    &colors,
                                )
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_text.clone(),
                                    ));
                                }),
                            ),
                    )
                    .child(
                        div()
                            .id("memory-evidence-scroll")
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .text_size(px(typography::SUPPORTING))
                            .line_height(px(16.))
                            .text_color(colors.secondary_text)
                            .child(studio::selectable(text.clone())),
                    )
            })
            .into_any_element()
    }

    pub(super) fn render_memory_status(
        &mut self,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let language = self.language;
        let loading = self.memory_state.loading || self.busy;
        let live_status = (self.memory_state.view_mode == MemoryViewMode::LiveCompare)
            .then(|| self.memory_compare_status_text())
            .flatten();
        let error = self
            .memory_state
            .error
            .clone()
            .or_else(|| self.error.as_ref().map(|error| error.render(self.language)));
        let notice = self.memory_state.notice.clone().or_else(|| {
            self.notice
                .as_ref()
                .map(|notice| notice.render(self.language))
        });
        // The footer is permanent chrome: it anchors the workspace bottom edge
        // and keeps the snapshot identity visible while no task is running.
        let mut row = div()
            .id("memory-profiler-status-bar")
            .h(px(29.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .px(px(16.))
            .border_t_1()
            .border_color(colors.border)
            .bg(colors.toolbar)
            .overflow_x_scrollbar();
        if let Some(status) = &live_status {
            row = row.child(
                studio::supporting(status.clone(), colors)
                    .flex_shrink_0()
                    .whitespace_nowrap(),
            );
        }
        if loading {
            row = row
                .child(
                    div()
                        .text_size(px(typography::SUPPORTING))
                        .text_color(colors.secondary_text)
                        .child(format!(
                            "{}…",
                            self.memory_state
                                .loading_message
                                .clone()
                                .unwrap_or_else(|| {
                                    language.text(TextKey::MemoryPageWorking).to_owned()
                                })
                        )),
                )
                .child(
                    toolbar_button(
                        "memory-cancel-load",
                        language.text(TextKey::ImportCancelOperation),
                        true,
                        false,
                        colors,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_work(cx))),
                );
        }
        if let Some(error) = &error {
            row = row.child(
                div()
                    .text_size(px(typography::SUPPORTING))
                    .text_color(colors.error)
                    .child(error.clone()),
            );
        }
        if let Some(notice) = &notice {
            row = row.child(
                div()
                    .text_size(px(typography::SUPPORTING))
                    .text_color(colors.warning)
                    .child(notice.clone()),
            );
        }
        if !loading && error.is_none() && notice.is_none() && live_status.is_none() {
            let idle = match self.memory_state.snapshot.as_ref() {
                Some(snapshot) => {
                    let counts = language.format(
                        TextKey::MemoryPageSnapshotCounts,
                        &[
                            ("arg_1", &snapshot.metadata.class_count),
                            ("arg_2", &snapshot.metadata.instance_count),
                            ("arg_3", &snapshot.metadata.warnings.len()),
                        ],
                    );
                    match self.memory_state.snapshot_label.as_str() {
                        "" => counts,
                        label => format!("{label} · {counts}"),
                    }
                }
                None => language
                    .text(TextKey::MemoryPageMemoryNoSnapshot)
                    .to_owned(),
            };
            row = row.child(
                div()
                    .text_size(px(typography::SUPPORTING))
                    .text_color(colors.muted_text)
                    .child(idle),
            );
        }
        row.child(div().flex_1())
            .children(self.import_duration_text().map(|value| {
                studio::supporting(value, colors)
                    .flex_shrink_0()
                    .whitespace_nowrap()
            }))
            .into_any_element()
    }
}

fn evidence_lines(
    snapshot: &aps_memory::MemorySnapshot,
    mapping_loaded: bool,
    mapping_entries: usize,
    language: aps_ui_foundation::Language,
) -> Vec<String> {
    let mut lines = vec![
        format!(
            "{}: {}",
            language.text(TextKey::MemoryPageEvidenceIdentity),
            snapshot.source_digest
        ),
        format!(
            "{}: {} classes · {} objects · {} arrays",
            language.text(TextKey::MemoryPageEvidenceCounts),
            snapshot.metadata.class_count,
            snapshot.metadata.instance_count,
            snapshot.metadata.object_array_count + snapshot.metadata.primitive_array_count
        ),
        format!(
            "{}: {}",
            language.text(TextKey::MemoryPageEvidenceHeaps),
            snapshot.metadata.heaps.join(", ")
        ),
        format!(
            "{}: {}",
            language.text(TextKey::MemoryPageEvidenceEngine),
            snapshot.metadata.format
        ),
        language
            .text(TextKey::MemoryPageEvidenceBoundary)
            .to_owned(),
    ];
    for warning in &snapshot.metadata.warnings {
        lines.push(format!(
            "{}: {warning}",
            language.text(TextKey::MemoryPageWarning)
        ));
    }
    if mapping_loaded {
        lines.push(format!(
            "{}: {} ({} entries)",
            language.text(TextKey::MemoryPageMemoryMapping),
            language.text(TextKey::MemoryPageMappingLoadedNote),
            mapping_entries
        ));
    } else {
        lines.push(format!(
            "{}: {}",
            language.text(TextKey::MemoryPageMemoryMapping),
            language.text(TextKey::MemoryAppMappingNotLoadedHint)
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::evidence_lines;
    use aps_memory::MemorySnapshot;
    use aps_ui_foundation::Language;

    #[test]
    fn live_compare_uses_the_existing_status_bar_without_snapshot_idle_text() {
        let source = include_str!("toolbar.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let footer = source.split_once("fn render_memory_status(").unwrap().1;
        assert!(footer.contains("self.memory_state.view_mode == MemoryViewMode::LiveCompare"));
        assert!(footer.contains(".then(|| self.memory_compare_status_text())"));
        assert!(footer.contains("if let Some(status) = &live_status"));
        assert!(footer.contains("notice.is_none() && live_status.is_none()"));
        assert!(footer.contains("self.import_duration_text()"));
        let view = include_str!("live_compare/view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        assert!(!view.contains("TextKey::MemoryCompareRunning"));
        assert!(!view.contains("TextKey::MemoryCompareStopped"));
        assert!(!view.contains("TextKey::MemoryCompareElapsed"));
    }

    #[test]
    fn task_navigation_is_separate_from_evidence_and_actions() {
        let (_, toolbar) = include_str!("toolbar.rs")
            .split_once("fn render_memory_toolbar(")
            .unwrap();
        let (toolbar, _) = toolbar
            .split_once("fn render_memory_snapshot_tabs(")
            .unwrap();
        let (navigation, evidence) = toolbar
            .split_once("// Evidence views and contextual actions.")
            .unwrap();
        assert!(navigation.contains("MemoryTask::ALL"));
        assert!(!navigation.contains("capture_memory_heap"));
        assert!(!navigation.contains("capture_advanced_memory"));
        assert!(evidence.contains("task.views()"));
        assert!(evidence.contains("MemoryTask::HeapInvestigation"));
        assert!(evidence.contains("this.capture_memory_heap(cx)"));
        assert!(evidence.contains("this.memory_pick_mapping(cx)"));
        assert!(!evidence.contains("MemoryEvidenceJavaHeap"));
        assert_eq!(evidence.matches("\"memory-dump-heap\"").count(), 1);
        assert!(
            evidence.find("\"memory-dump-heap\"").unwrap()
                < evidence.find("for &mode in task.views()").unwrap()
        );
        assert!(
            evidence.find("for &mode in task.views()").unwrap()
                < evidence.find("\"memory-mapping\"").unwrap()
        );
        assert!(navigation.contains("\"memory-run-ai-analysis\""));
        assert!(navigation.contains("self.memory_ai_available()"));
        let (tasks, pinned_actions) = navigation.split_once("let row = div()").unwrap();
        assert!(tasks.contains(".flex_1()"));
        assert!(tasks.contains(".min_w_0()"));
        assert!(tasks.contains(".overflow_x_scrollbar()"));
        assert!(pinned_actions.contains(".child(tasks)"));
        assert!(pinned_actions.contains("\"memory-run-ai-analysis\""));
        assert!(pinned_actions.contains(".flex_shrink_0()"));
        assert!(!pinned_actions.contains(".overflow_x_scrollbar()"));
        assert!(!evidence.contains("AnalysisRequested"));
        assert!(!toolbar.contains("MemoryPageImportHprof"));
        assert!(!toolbar.contains("this.pick(cx)"));
        assert!(!toolbar.contains("\"memory-record-art-samples\""));
        assert!(!toolbar.contains("\"memory-live-agent\""));
        // Agent remains a real source within leak analysis, not a second task.
        assert!(include_str!("leaks.rs").contains("\"memory-leak-source-live\""));
        let workspace = include_str!("../memory.rs");
        let snapshots = workspace
            .split("let content = match")
            .next()
            .unwrap()
            .rsplit("if matches!(")
            .next()
            .unwrap();
        assert!(snapshots.contains("MemoryViewMode::Diff"));
        assert!(!snapshots.contains("MemoryViewMode::NativeHeap"));
        assert!(!snapshots.contains("MemoryViewMode::SampledArt"));
        assert!(!snapshots.contains("MemoryViewMode::BitmapDump"));
    }

    #[test]
    fn evidence_keeps_all_warnings_and_mapping_status() {
        let mut snapshot = MemorySnapshot::default();
        snapshot.source_digest = "digest".into();
        snapshot.metadata.warnings = (0..12).map(|index| format!("warning-{index}")).collect();

        let lines = evidence_lines(&snapshot, true, 42, Language::English);
        for index in 0..12 {
            assert!(
                lines
                    .iter()
                    .any(|line| line.contains(&format!("warning-{index}")))
            );
        }
        assert!(lines.iter().any(|line| line.contains("digest")));
        assert!(lines.iter().any(|line| line.contains("42")));
    }

    #[test]
    fn navigation_view_names_are_not_repeated_as_page_headers() {
        for (file, forbidden) in [
            (include_str!("dashboard.rs"), "MemoryPageOverview"),
            (include_str!("comparison.rs"), "MemoryPageComparisonTitle"),
            (include_str!("diagnosis.rs"), "MemoryDiagnosisTitle"),
            (include_str!("advanced.rs"), "kind.title()"),
            (include_str!("advanced.rs"), "MemoryAppBitmapDumpView"),
            (include_str!("history.rs"), "MemoryHistoryTitle"),
            (
                include_str!("leaks.rs"),
                "language.text(TextKey::MemoryPageMemoryLeaks)",
            ),
            (include_str!("live_agent.rs"), "Live LeakCanary Agent"),
            (include_str!("leaks.rs"), "External offline report"),
        ] {
            assert!(
                !file.contains(forbidden),
                "navigation title was reintroduced as a page header: {forbidden}"
            );
        }
        let auxiliary = include_str!("auxiliary.rs");
        assert!(auxiliary.contains("fn page_actions("));
        assert!(!auxiliary.contains("fn page_title("));
        assert!(!auxiliary.contains("MemoryAppBitmapDumpView"));
        // Content headings still identify the sections within each view.
        assert!(include_str!("dashboard.rs").contains("MemoryPageClassHistogram"));
        assert!(include_str!("leaks.rs").contains("MemoryPageLeakFindings"));
        assert!(include_str!("advanced.rs").contains("MemoryPageBitmapDumpComparison"));
    }
}
