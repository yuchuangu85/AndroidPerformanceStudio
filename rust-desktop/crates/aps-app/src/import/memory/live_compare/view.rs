//! Presentation for the session-owned, per-device live memory comparison.

use super::super::widgets::toolbar_button;
use super::analysis::{self, DisplayMode, PairIssue, TimeRange};
use super::axis::SignedAxisScale;
use super::detail::{self, DetailGroup};
#[path = "interaction.rs"]
mod interaction;
use super::meminfo::MetricUnit;
use super::{
    DeviceRow, HISTORY_WINDOW, ImportWorkspace, MetricKey, MetricSection, Series, Session,
};
use crate::studio::{self, StudioColors, metrics};
use aps_adb::AndroidApplicationProcess;
use aps_ui_foundation::{Language, TextKey};
use gpui_kit::{
    component::{
        ActiveTheme,
        combobox::{Combobox, ComboboxEvent, ComboboxState},
        scroll::ScrollableElement,
        searchable_list::{SearchableListItem, SearchableVec},
    },
    prelude::*,
    *,
};
use interaction::{cursor_step, interval_at_cursor, pointer_time, selected_interval};
use std::{collections::BTreeSet, time::Duration};

const SECTIONS: [(MetricSection, TextKey); 5] = [
    (MetricSection::Summary, TextKey::MemoryCompareSummary),
    (MetricSection::Detail, TextKey::MemoryCompareDetail),
    (MetricSection::Objects, TextKey::MemoryCompareObjects),
    (MetricSection::Sql, TextKey::MemoryCompareSql),
    (MetricSection::Budget, TextKey::MemoryCompareBudget),
];
const RAW_PREVIEW_BYTES: usize = 16 * 1024;
const CHARTS_PER_ROW: usize = 3;
const COMPARISON_LABEL_WIDTH: f32 = 132.;
const COMPARISON_DEVICE_WIDTH: f32 = 128.;
const OVERALL_CELL_PADDING_Y: f32 = 2.;
const CHART_HEIGHT: f32 = 104.;
const CHART_INSET_X: f32 = 3.;
const CHART_INSET_Y: f32 = 8.;
const RECORDING_ROW_HEIGHT: f32 = 168.;
const RECORDING_ROW_MIN_HEIGHT: f32 = 132.;
const DEVICE_ROW_MIN_HEIGHT: f32 = 260.;

type ProcessList = SearchableVec<ProcessOption>;
type ComparisonRows = Vec<(String, Vec<String>)>;

#[derive(Clone)]
struct ProcessOption {
    process: AndroidApplicationProcess,
    label: SharedString,
}

impl SearchableListItem for ProcessOption {
    type Value = u32;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &u32 {
        &self.process.pid
    }

    fn render(&self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .child(div().truncate().child(self.label.clone()))
            .when(self.process.package_name != self.process.name, |row| {
                row.child(
                    div()
                        .truncate()
                        .text_size(px(studio::FONT_SUPPORTING))
                        .text_color(cx.theme().muted_foreground)
                        .child(self.process.package_name.clone()),
                )
            })
    }

    fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_ascii_lowercase();
        self.process.name.to_ascii_lowercase().contains(&query)
            || self
                .process
                .package_name
                .to_ascii_lowercase()
                .contains(&query)
            || self.process.pid.to_string().contains(&query)
    }
}

struct DevicePicker {
    combo: Entity<ComboboxState<ProcessList>>,
    processes: Vec<AndroidApplicationProcess>,
    language: Language,
    _selection: Subscription,
}

#[derive(Default)]
enum ReportTab {
    #[default]
    Metrics,
    Capture,
    Growth,
    AppInfo,
    Notes,
}

#[derive(Default)]
struct ReportControls {
    chose_section: bool,
    tab: ReportTab,
    detail_group: Option<DetailGroup>,
}

impl ImportWorkspace {
    pub(in crate::import::memory) fn render_memory_live_compare(
        &mut self,
        window: &mut Window,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let scenario = super::archive::prepare_scenario(self, window, cx);
        let language = self.language;
        let state = &self.memory_compare;
        let running = state.running();
        let can_select = state.targets_editable();
        let selected_count = state.selected_targets().len();
        let controls = window.use_keyed_state(
            (
                "memory-compare-report-controls",
                state
                    .session
                    .as_ref()
                    .map_or(0, |session| session.id.wrapping_add(1)),
            ),
            cx,
            |_, _| ReportControls::default(),
        );
        let showing_notes = matches!(controls.read(cx).tab, ReportTab::Notes);
        let showing_app_info = matches!(controls.read(cx).tab, ReportTab::AppInfo);
        let showing_capture = matches!(controls.read(cx).tab, ReportTab::Capture);
        let showing_growth = matches!(controls.read(cx).tab, ReportTab::Growth);
        let showing_metrics = matches!(controls.read(cx).tab, ReportTab::Metrics);
        let mut actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(metrics::PANEL_GAP))
            .child(
                toolbar_button(
                    "memory-compare-refresh",
                    language.text(TextKey::MemoryCompareRefresh),
                    !running && !state.discovering,
                    false,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| this.memory_compare_refresh(cx))),
            )
            .child(
                toolbar_button(
                    "memory-compare-start",
                    language.text(TextKey::MemoryCompareStart),
                    self.memory_compare_can_start(),
                    true,
                    colors,
                )
                .tooltip(
                    language.text(
                        self.memory_compare_start_block_reason()
                            .unwrap_or(TextKey::MemoryCompareStart),
                    ),
                )
                .on_click(cx.listener(|this, _, _, cx| this.memory_compare_start(cx))),
            )
            .child(
                toolbar_button(
                    "memory-compare-stop",
                    language.text(TextKey::MemoryCompareStop),
                    running,
                    false,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| this.memory_compare_stop(cx))),
            )
            .child(
                toolbar_button(
                    "memory-compare-export-html",
                    language.text(TextKey::MemoryCompareExportHtml),
                    self.memory_compare_export_ready(),
                    false,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| this.memory_compare_export_html(cx))),
            );
        for (index, row) in state.devices.iter().enumerate() {
            let color = series_color(
                device_color_index(&row.device.serial, index, state.session.as_ref()),
                colors,
            );
            actions = actions.child(
                device_row(row, Some(color), can_select, language, colors, window, cx)
                    .max_w_full()
                    .flex_shrink_0()
                    .when(index == 0, |device| {
                        device
                            .border_l_1()
                            .border_color(colors.border)
                            .pl(px(metrics::COMPACT_PADDING))
                    }),
            );
        }
        let mut content = div()
            .id((
                "memory-compare-content",
                if showing_notes {
                    SECTIONS.len()
                } else if showing_app_info {
                    SECTIONS.len() + 1
                } else if showing_capture {
                    SECTIONS.len() + 2
                } else if showing_growth {
                    SECTIONS.len() + 3
                } else {
                    state.section as usize
                },
            ))
            .flex_1()
            .min_h_0()
            .min_w_0()
            .when(showing_capture, |content| content.overflow_hidden())
            .when(!showing_capture, |content| content.overflow_y_scroll())
            .flex()
            .flex_col()
            .gap(px(metrics::CARD_GAP));
        let elapsed = state
            .session
            .as_ref()
            .map(Session::latest_elapsed)
            .unwrap_or_default();
        let start = elapsed.saturating_sub(HISTORY_WINDOW);
        let keys: BTreeSet<&MetricKey> = state
            .session
            .iter()
            .flat_map(|session| &session.series)
            .flat_map(|series| &series.samples)
            .filter(|point| point.elapsed >= start)
            .filter_map(|point| point.metrics.as_ref())
            .flat_map(|metrics| metrics.keys())
            .collect();
        let section = if !controls.read(cx).chose_section
            && state.section == MetricSection::Summary
            && !keys.iter().any(|key| key.section == MetricSection::Summary)
        {
            keys.iter().next().map_or(state.section, |key| key.section)
        } else {
            state.section
        };
        content = content.when(showing_capture, |content| {
            content.child(
                div()
                    .w_full()
                    .h(px(RECORDING_ROW_HEIGHT))
                    .max_h(relative(0.45))
                    .min_h(px(RECORDING_ROW_MIN_HEIGHT))
                    .flex_shrink_0()
                    .flex()
                    .items_stretch()
                    .gap(px(metrics::CARD_GAP))
                    .child(
                        super::archive::controls(self, &scenario, colors, cx)
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(
                        super::archive::history_controls(self, colors, cx)
                            .flex_1()
                            .min_w_0(),
                    ),
            )
        });
        if !showing_capture && let Some(error) = &state.archive.error {
            content = content.child(error_text(error.clone(), colors));
        }
        if showing_capture && let Some(error) = &state.discovery_error {
            content = content.child(studio::card(colors).flex_shrink_0().child(error_text(
                language.format(TextKey::MemoryCompareRefreshFailed, &[("error", error)]),
                colors,
            )));
        } else if showing_capture && state.devices.is_empty() {
            let message = if state.discovering {
                TextKey::MemoryCompareRefreshing
            } else {
                TextKey::MemoryCompareNoDevices
            };
            content = content.child(
                studio::card(colors)
                    .flex_shrink_0()
                    .child(studio::supporting(language.text(message), colors)),
            );
        }

        if showing_capture && let Some(session) = &state.session {
            let mut devices = div()
                .w_full()
                .h_full()
                .flex()
                .flex_col()
                .gap(px(metrics::CARD_GAP));
            for (row_index, series_row) in session.series.chunks(2).enumerate() {
                let mut row = div()
                    .w_full()
                    .flex_1()
                    .min_h(px(DEVICE_ROW_MIN_HEIGHT))
                    .flex()
                    .items_stretch()
                    .gap(px(metrics::CARD_GAP));
                for (offset, series) in series_row.iter().enumerate() {
                    let index = row_index * 2 + offset;
                    let can_diagnose = !state.archive.busy
                        && series.identity.is_some()
                        && !series.ended
                        && self.diagnosis_handoff_ready();
                    row = row.child(
                        series_card(
                            session.id,
                            elapsed,
                            index,
                            series,
                            can_diagnose,
                            language,
                            colors,
                            cx,
                        )
                        .flex_1()
                        .min_w_0(),
                    );
                }
                if session.series.len() > 1 && series_row.len() == 1 {
                    row = row.child(div().flex_1().min_w_0());
                }
                devices = devices.child(row);
            }
            content = content.child(
                div()
                    .id("memory-compare-devices")
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_y_scrollbar()
                    .child(devices),
            );
        }
        let tabs = div()
            .flex_shrink_0()
            .flex()
            .flex_wrap()
            .gap(px(metrics::CARD_GAP))
            .child({
                let controls = controls.clone();
                studio::tab_button(
                    "memory-compare-capture",
                    language.text(TextKey::MemoryCompareCapture),
                    showing_capture,
                    colors,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    controls.update(cx, |controls, _| controls.tab = ReportTab::Capture);
                    cx.notify();
                }))
            })
            .children(
                SECTIONS
                    .into_iter()
                    .enumerate()
                    .flat_map(|(index, (candidate, key))| {
                        let growth_controls = controls.clone();
                        let controls = controls.clone();
                        let metric_tab = studio::tab_button(
                            ("memory-compare-section", index),
                            language.text(key),
                            showing_metrics && section == candidate,
                            colors,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            controls.update(cx, |controls, _| {
                                controls.chose_section = true;
                                controls.tab = ReportTab::Metrics;
                            });
                            this.memory_compare.section = candidate;
                            cx.notify();
                        }))
                        .into_any_element();
                        let mut buttons = vec![metric_tab];
                        if candidate == MetricSection::Summary {
                            let controls = growth_controls;
                            buttons.push(
                                studio::tab_button(
                                    "memory-compare-growth",
                                    language.text(TextKey::MemoryCompareGrowthAnalysis),
                                    showing_growth,
                                    colors,
                                )
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    controls
                                        .update(cx, |controls, _| controls.tab = ReportTab::Growth);
                                    cx.notify();
                                }))
                                .into_any_element(),
                            );
                        }
                        buttons
                    }),
            )
            .child({
                let controls = controls.clone();
                studio::tab_button(
                    "memory-compare-app-info",
                    language.text(TextKey::MemoryCompareAppInfo),
                    showing_app_info,
                    colors,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    controls.update(cx, |controls, _| controls.tab = ReportTab::AppInfo);
                    cx.notify();
                }))
            })
            .child({
                let controls = controls.clone();
                studio::tab_button(
                    "memory-compare-notes",
                    language.text(TextKey::MemoryCompareNotes),
                    showing_notes,
                    colors,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    controls.update(cx, |controls, _| controls.tab = ReportTab::Notes);
                    cx.notify();
                }))
            });
        let section_keys: Vec<_> = keys
            .into_iter()
            .filter(|key| key.section == section)
            .filter(|key| !state.favorites_only || state.favorites.contains(*key))
            .collect();
        if (showing_metrics || showing_growth)
            && let Some(error) = &state.favorites_error
        {
            content = content.child(error_text(error.clone(), colors));
        }
        if showing_metrics && let Some(session) = &state.session {
            if section == MetricSection::Summary {
                content = content.when_some(
                    super::archive::full_summary(self, colors, cx),
                    |content, summary| content.child(summary),
                );
                content = content.child(accounting_panel(session, section, language, colors));
            }
            if !matches!(section, MetricSection::Summary | MetricSection::Detail)
                && section_keys.is_empty()
            {
                content = content.child(studio::card(colors).flex_shrink_0().child(
                    studio::supporting(
                        language.text(if state.favorites_only {
                            TextKey::MemoryCompareNoFavorites
                        } else {
                            TextKey::MemoryCompareNoMetrics
                        }),
                        colors,
                    ),
                ));
            }
            if section == MetricSection::Objects {
                if !section_keys.is_empty() {
                    content = content.child(objects_table(
                        &section_keys,
                        session,
                        &state.favorites,
                        language,
                        colors,
                        cx,
                    ));
                }
            } else if section == MetricSection::Detail {
                let groups = detail::grouped(&section_keys, controls.read(cx).detail_group);
                if groups.is_empty() {
                    content = content.child(studio::card(colors).flex_shrink_0().child(
                        studio::supporting(
                            language.text(TextKey::MemoryCompareDetailNoMatches),
                            colors,
                        ),
                    ));
                }
                for group in groups {
                    let count: usize = group.sources.iter().map(|source| source.keys.len()).sum();
                    let mut panel = div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(metrics::CARD_GAP))
                        .child(studio::section_title(
                            format!("{} ({count})", language.text(group.kind.label())),
                            colors,
                        ));
                    for source in group.sources {
                        panel = panel
                            .when_some(source.name, |panel, name| {
                                panel.child(studio::supporting(name.to_owned(), colors))
                            })
                            .child(metric_grid(
                                &source.keys,
                                session,
                                &state.favorites,
                                TimeRange {
                                    start,
                                    end: elapsed,
                                },
                                language,
                                colors,
                                window,
                                cx,
                            ));
                    }
                    content = content.child(panel);
                }
            } else if section != MetricSection::Summary {
                content = content.child(metric_grid(
                    &section_keys,
                    session,
                    &state.favorites,
                    TimeRange {
                        start,
                        end: elapsed,
                    },
                    language,
                    colors,
                    window,
                    cx,
                ));
            }
        }
        if showing_growth {
            let scenario_value = scenario.read(cx).value();
            let scenario_value = scenario_value.trim();
            let mut context = studio::card(colors)
                .min_w_0()
                .flex_shrink_0()
                .child(studio::section_title(
                    language.text(TextKey::MemoryCompareGrowthAnalysis),
                    colors,
                ))
                .child(studio::supporting(
                    language.text(TextKey::MemoryCompareGrowthNote),
                    colors,
                ));
            context = context.child(studio::supporting(
                if scenario_value.is_empty() {
                    language
                        .text(TextKey::MemoryCompareScenarioRequired)
                        .to_owned()
                } else {
                    format!(
                        "{}: {scenario_value}",
                        language.text(TextKey::MemoryCompareScenario)
                    )
                },
                colors,
            ));
            let focus = scenario.read(cx).focus_handle(cx);
            let controls = controls.clone();
            context = context.child(
                studio::compact_text_button(
                    "memory-compare-edit-scenario",
                    language.text(TextKey::MemoryCompareEditScenario),
                    !state.archive.busy,
                    false,
                    colors,
                )
                .on_click(cx.listener(move |_, _, window, cx| {
                    controls.update(cx, |controls, _| controls.tab = ReportTab::Capture);
                    focus.focus(window, cx);
                    cx.notify();
                })),
            );
            content = content.child(context);
            if let Some(session) = &state.session {
                content = content.child(growth_panel(
                    session,
                    !state.archive.busy && self.diagnosis_handoff_ready(),
                    language,
                    colors,
                    cx,
                ));
            } else {
                content = content.child(studio::supporting(
                    language.text(TextKey::MemoryCompareNoSession),
                    colors,
                ));
            }
        }
        if showing_notes {
            content = content.child(comparison_notes(selected_count, language, colors));
        }
        if showing_app_info {
            let series = state
                .session
                .as_ref()
                .map(|session| session.series.as_slice())
                .unwrap_or_default();
            content = content.child(application_info(series, language, colors));
        }
        studio::page_fill(colors)
            .child(actions)
            .child(overall_values(state, language, colors))
            .child(tabs)
            .when(showing_metrics || showing_growth, |page| {
                page.when_some(state.session.as_ref(), |page, session| {
                    page.child(analysis_controls(
                        session,
                        state.favorites_only,
                        language,
                        colors,
                        cx,
                    ))
                })
            })
            .when(
                showing_metrics && section == MetricSection::Detail && state.session.is_some(),
                |page| {
                    page.child(detail_filters(
                        &section_keys,
                        &controls,
                        language,
                        colors,
                        cx,
                    ))
                },
            )
            .child(content)
            .into_any_element()
    }
}

fn detail_filters(
    keys: &[&MetricKey],
    controls: &Entity<ReportControls>,
    language: Language,
    colors: &StudioColors,
    cx: &mut Context<ImportWorkspace>,
) -> Stateful<Div> {
    let selected = controls.read(cx).detail_group;
    let filters = std::iter::once((None, TextKey::MemoryCompareDetailAll)).chain(
        DetailGroup::ALL
            .into_iter()
            .map(|group| (Some(group), group.label())),
    );
    div()
        .id("memory-compare-detail-filters")
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(metrics::PANEL_GAP))
        .children(filters.enumerate().map(|(index, (filter, label))| {
            let controls = controls.clone();
            let count = keys
                .iter()
                .filter(|key| filter.is_none_or(|group| detail::group_for(key) == group))
                .count();
            studio::compact_text_button(
                ("memory-compare-detail-filter", index),
                format!("{} ({count})", language.text(label)),
                true,
                selected == filter,
                colors,
            )
            .on_click(cx.listener(move |_, _, _, cx| {
                controls.update(cx, |controls, _| controls.detail_group = filter);
                cx.notify();
            }))
        }))
}

#[allow(clippy::too_many_arguments)]
fn metric_grid(
    keys: &[&MetricKey],
    session: &Session,
    favorites: &BTreeSet<MetricKey>,
    range: TimeRange,
    language: Language,
    colors: &StudioColors,
    window: &mut Window,
    cx: &mut Context<ImportWorkspace>,
) -> Div {
    let mut grid = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap(px(metrics::CARD_GAP));
    for row_keys in keys.chunks(CHARTS_PER_ROW) {
        let mut row = div()
            .w_full()
            .flex()
            .flex_shrink_0()
            .gap(px(metrics::CARD_GAP));
        for key in row_keys {
            row = row.child(
                metric_card(key, session, favorites, range, language, colors, window, cx)
                    .flex_1()
                    .min_w_0(),
            );
        }
        for _ in row_keys.len()..CHARTS_PER_ROW {
            row = row.child(div().flex_1().min_w_0());
        }
        grid = grid.child(row);
    }
    grid
}

fn application_info(series: &[Series], language: Language, colors: &StudioColors) -> Div {
    let mut panel = studio::card(colors)
        .min_w_0()
        .flex_shrink_0()
        .child(studio::section_title(
            language.text(TextKey::MemoryCompareAppInfo),
            colors,
        ))
        .child(studio::supporting(
            language.text(TextKey::MemoryCompareAppInfoNote),
            colors,
        ));
    if series.is_empty() {
        panel = panel.child(studio::supporting(
            language.text(TextKey::MemoryCompareAppInfoEmpty),
            colors,
        ));
    } else {
        let rows = super::app_info::comparison_rows(series, language)
            .into_iter()
            .map(|(key, values)| (language.text(key).to_owned(), values))
            .collect();
        panel = panel.child(comparison_table(
            "memory-compare-app-info-table".into(),
            series,
            rows,
            language,
            colors,
        ));
    }
    panel
}

fn comparison_notes(selected_count: usize, language: Language, colors: &StudioColors) -> Div {
    studio::card(colors)
        .flex_shrink_0()
        .child(studio::section_title(
            language.text(TextKey::MemoryCompareNotes),
            colors,
        ))
        .children(
            [
                TextKey::MemoryCompareIntro,
                TextKey::MemoryCompareSelectedDevices,
                TextKey::MemoryCompareMetricNote,
                TextKey::MemoryCompareObservationNote,
                TextKey::MemoryCompareTimingNote,
            ]
            .into_iter()
            .enumerate()
            .map(|(index, key)| {
                let text = if key == TextKey::MemoryCompareSelectedDevices {
                    language.format(key, &[("count", &selected_count)])
                } else {
                    language.text(key).to_owned()
                };
                div()
                    .flex()
                    .items_start()
                    .flex_shrink_0()
                    .gap(px(metrics::PANEL_GAP))
                    .child(
                        studio::supporting(format!("{}.", index + 1), colors)
                            .w(px(18.))
                            .flex_shrink_0(),
                    )
                    .child(studio::supporting(text, colors).flex_1().min_w_0())
            }),
        )
}

fn device_color_index(serial: &str, device_index: usize, session: Option<&Session>) -> usize {
    let Some(session) = session else {
        return device_index;
    };
    session
        .series
        .iter()
        .position(|series| series.target.serial == serial)
        .unwrap_or(session.series.len() + device_index)
}

fn device_row(
    row: &DeviceRow,
    color: Option<Rgba>,
    can_select: bool,
    language: Language,
    colors: &StudioColors,
    window: &mut Window,
    cx: &mut Context<ImportWorkspace>,
) -> Div {
    let serial = row.device.serial.clone();
    let workspace = cx.weak_entity();
    let picker = window.use_keyed_state(
        SharedString::from(format!("memory-compare-picker-{serial}")),
        cx,
        |window, cx| {
            let combo = cx.new(|cx| {
                ComboboxState::new(SearchableVec::new(Vec::new()), Vec::new(), window, cx)
                    .searchable(true)
            });
            let _selection = cx.subscribe(
                &combo,
                move |_, _, event: &ComboboxEvent<ProcessList>, cx| {
                    if let ComboboxEvent::Change(values) = event {
                        let _ = workspace.update(cx, |this, cx| {
                            this.memory_compare_select(&serial, values.first().copied(), cx)
                        });
                    }
                },
            );
            DevicePicker {
                combo,
                processes: Vec::new(),
                language,
                _selection,
            }
        },
    );
    let combo = picker.read(cx).combo.clone();
    let list_changed =
        picker.read(cx).processes != row.processes || picker.read(cx).language != language;
    if list_changed {
        picker.update(cx, |picker, _| {
            picker.processes.clone_from(&row.processes);
            picker.language = language;
        });
    }
    if list_changed || combo.read(cx).selected_value() != row.selected {
        combo.update(cx, |combo, cx| {
            if list_changed {
                let options: Vec<_> = row
                    .processes
                    .iter()
                    .map(|process| ProcessOption {
                        label: process_label(&process.name, process.pid, language).into(),
                        process: process.clone(),
                    })
                    .collect();
                combo.set_items(SearchableVec::new(options), window, cx);
            }
            combo.set_selected_values(row.selected.as_slice(), window, cx);
        });
    }
    let empty = language.text(TextKey::MemoryCompareNoMatches);
    let label = row.device.model().to_owned();
    let picker = Combobox::new(&combo)
        .w_full()
        .h(px(metrics::BUTTON_HEIGHT))
        .placeholder(language.text(TextKey::MemoryCompareSelectProcess))
        .search_placeholder(language.text(TextKey::MemoryCompareSearchProcess))
        .menu_max_h(px(300.))
        .cleanable(true)
        .disabled(
            !can_select
                || !row.device.is_online()
                || row.error.is_some()
                || row.processes.is_empty(),
        )
        .empty(move |_, cx| {
            div()
                .p(px(metrics::COMPACT_PADDING))
                .text_color(cx.theme().muted_foreground)
                .child(empty)
        });
    let controls = div()
        .flex()
        .items_center()
        .gap(px(4.))
        .child(
            label_swatch(label, color, colors)
                .max_w(px(220.))
                .flex_shrink_0(),
        )
        .child(div().w(px(180.)).flex_shrink_0().child(picker));
    let status = if !row.device.is_online() {
        Some((
            language.format(
                TextKey::MemoryCompareDeviceOffline,
                &[("state", &row.device.raw_state)],
            ),
            false,
        ))
    } else if let Some(error) = &row.error {
        Some((
            language.format(TextKey::MemoryCompareProcessListFailed, &[("error", error)]),
            true,
        ))
    } else if row.processes.is_empty() {
        Some((
            language.text(TextKey::MemoryCompareNoProcesses).to_owned(),
            false,
        ))
    } else {
        None
    };
    div()
        .flex()
        .flex_col()
        .child(controls)
        .when_some(status, |row, (text, error)| {
            row.child(if error {
                error_text(text, colors)
            } else {
                studio::supporting(text, colors)
            })
        })
}

fn series_card(
    session_id: u64,
    elapsed: Duration,
    index: usize,
    series: &Series,
    can_diagnose: bool,
    language: Language,
    colors: &StudioColors,
    cx: &mut Context<ImportWorkspace>,
) -> Div {
    let raw = series
        .latest_raw
        .as_deref()
        .filter(|_| series.error.is_none());
    let color = series_color(index, colors);
    let series_label =
        label_swatch(device_name(series), Some(color), colors).child(studio::supporting(
            process_label(&series.target.process_name, series.target.pid, language),
            colors,
        ));
    let actions = div()
        .flex()
        .flex_wrap()
        .flex_shrink_0()
        .gap(px(metrics::PANEL_GAP))
        .child(
            studio::compact_text_button(
                ("memory-compare-copy-dump", index),
                language.text(TextKey::MemoryCompareCopyDump),
                raw.is_some(),
                false,
                colors,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(series) = this
                    .memory_compare
                    .session
                    .as_ref()
                    .filter(|session| session.id == session_id)
                    .and_then(|session| session.series.get(index))
                    .filter(|series| series.error.is_none())
                    && let Some(raw) = &series.latest_raw
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(raw.clone()));
                }
            })),
        )
        .child(
            studio::compact_text_button(
                ("memory-live-diagnosis", index),
                language.text(TextKey::MemoryCompareEnterDiagnosis),
                can_diagnose,
                false,
                colors,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if current_session(this, session_id) {
                    this.memory_compare_handoff(index, None, cx);
                }
            })),
        );
    let card = studio::card(colors)
        .min_h_0()
        .overflow_hidden()
        .child(series_label.flex_shrink_0())
        .child(studio::supporting(identity_label(series, language), colors).flex_shrink_0())
        .child(
            studio::supporting(
                series.samples.back().map_or_else(
                    || language.text(TextKey::MemoryCompareWaiting).to_owned(),
                    |sample| attempt_label(sample, elapsed, language),
                ),
                colors,
            )
            .flex_shrink_0(),
        )
        .when(series.ended, |card| {
            card.child(error_text(
                language.text(TextKey::MemoryCompareSegmentEnded).to_owned(),
                colors,
            ))
        })
        .when_some(series.error.as_ref(), |card, error| {
            card.child(error_text(
                language.format(TextKey::MemoryCompareSampleFailed, &[("error", error)]),
                colors,
            ))
        });
    card.child(
        studio::supporting(language.text(TextKey::MemoryCompareRawPreview), colors).flex_shrink_0(),
    )
    .child(match raw {
        Some(raw) => {
            let mut end = raw.len().min(RAW_PREVIEW_BYTES);
            while !raw.is_char_boundary(end) {
                end -= 1;
            }
            div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(metrics::CARD_GAP))
                .child(
                    div()
                        .id(("memory-compare-raw", index))
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .overflow_y_scrollbar()
                        .id(("memory-compare-raw-scroll", index))
                        .p(px(metrics::COMPACT_PADDING))
                        .bg(colors.field)
                        .font_family("monospace")
                        .text_size(px(studio::FONT_SUPPORTING))
                        .child(raw[..end].to_owned()),
                )
                .when(end < raw.len(), |preview| {
                    preview.child(
                        studio::supporting(language.text(TextKey::MemoryCompareRawLimited), colors)
                            .flex_shrink_0(),
                    )
                })
        }
        None => {
            studio::supporting(language.text(TextKey::MemoryCompareUnavailable), colors).flex_1()
        }
    })
    .child(actions)
}

fn identity_label(series: &Series, language: Language) -> String {
    series.identity.as_ref().map_or_else(
        || {
            language
                .text(TextKey::MemoryCompareIdentityUnverified)
                .to_owned()
        },
        |identity| {
            language.format(
                TextKey::MemoryCompareIdentity,
                &[
                    ("serial", &identity.serial),
                    ("pid", &identity.pid.to_string()),
                    ("boot", &identity.boot_id),
                    ("ticks", &identity.start_ticks.to_string()),
                ],
            )
        },
    )
}

fn attempt_label(sample: &super::TimedSample, elapsed: Duration, language: Language) -> String {
    language.format(
        TextKey::MemoryCompareAttemptTime,
        &[
            ("start", &format!("{:.3}", sample.started.as_secs_f64())),
            ("end", &format!("{:.3}", sample.elapsed.as_secs_f64())),
            (
                "duration",
                &format!("{:.3}", sample.duration().as_secs_f64()),
            ),
            (
                "age",
                &format!(
                    "{:.3}",
                    elapsed.saturating_sub(sample.elapsed).as_secs_f64()
                ),
            ),
        ],
    )
}

/// Always read the newest observation. Older successes must not become a
/// misleading live value after a failed or omitted observation.
fn current_value_label(series: &Series, key: &MetricKey, language: Language) -> String {
    series.current_value(key).map_or_else(
        || "-".to_owned(),
        |value| match key.unit {
            MetricUnit::Kib => language.format(
                TextKey::MemoryCompareValue,
                &[
                    ("value", &format_megabytes(value)),
                    ("unit", &language.text(TextKey::MemoryCompareMegabyte)),
                ],
            ),
            MetricUnit::Count => language.format(
                TextKey::MemoryCompareValue,
                &[
                    ("value", &value),
                    ("unit", &language.text(TextKey::MemoryCompareCount)),
                ],
            ),
        },
    )
}

fn format_megabytes(kib: u64) -> String {
    format!("{:.2}", kib as f64 / 1024.0)
}

fn overall_keys() -> [MetricKey; 3] {
    ["PSS", "RSS", "Swap PSS"].map(|measure| MetricKey {
        section: MetricSection::Summary,
        category: "Total".into(),
        measure: measure.into(),
        unit: MetricUnit::Kib,
    })
}

fn overall_table_data(
    state: &super::LiveCompareUi,
    language: Language,
) -> (Vec<String>, ComparisonRows) {
    let series = state
        .session
        .as_ref()
        .map_or(&[][..], |session| session.series.as_slice());
    let mut columns: Vec<_> = if series.is_empty() {
        state
            .devices
            .iter()
            .map(|row| row.device.model().to_owned())
            .collect()
    } else {
        series.iter().map(device_name).collect()
    };
    if columns.is_empty() {
        columns.push("-".to_owned());
    }
    let rows = overall_keys()
        .iter()
        .map(|key| {
            (
                format!("Total {}", key.measure),
                if series.is_empty() {
                    vec!["-".to_owned(); columns.len()]
                } else {
                    series
                        .iter()
                        .map(|device| current_value_label(device, key, language))
                        .collect()
                },
            )
        })
        .collect();
    (columns, rows)
}

fn overall_values(state: &super::LiveCompareUi, language: Language, colors: &StudioColors) -> Div {
    let (columns, rows) = overall_table_data(state, language);
    studio::card(colors)
        .p(px(metrics::WORKSPACE_PADDING))
        .min_w_0()
        .flex_shrink_0()
        .child(comparison_table_with_columns(
            "memory-compare-overall-values".into(),
            columns,
            rows,
            language,
            colors,
            OVERALL_CELL_PADDING_Y,
        ))
}

fn comparison_heading(series: &[Series], language: Language, colors: &StudioColors) -> Div {
    comparison_heading_with_columns(
        series.iter().map(device_name),
        language,
        colors,
        metrics::COMPACT_PADDING,
    )
}

fn comparison_heading_with_columns(
    columns: impl IntoIterator<Item = String>,
    language: Language,
    colors: &StudioColors,
    padding_y: f32,
) -> Div {
    div()
        .w_full()
        .flex()
        .bg(colors.toolbar)
        .child(
            div()
                .w(px(COMPARISON_LABEL_WIDTH))
                .flex_shrink_0()
                .px(px(metrics::COMPACT_PADDING))
                .py(px(padding_y))
                .text_center()
                .child(studio::supporting(
                    language.text(TextKey::MemoryCompareName),
                    colors,
                )),
        )
        .children(columns.into_iter().enumerate().map(|(index, name)| {
            div()
                .flex_1()
                .min_w(px(COMPARISON_DEVICE_WIDTH))
                .px(px(metrics::COMPACT_PADDING))
                .py(px(padding_y))
                .border_l_1()
                .border_color(colors.border)
                .child(
                    label_swatch(name, Some(series_color(index, colors)), colors)
                        .w_full()
                        .justify_center(),
                )
        }))
}

fn comparison_row(title: impl IntoElement, values: Vec<String>, colors: &StudioColors) -> Div {
    comparison_row_with_padding(title, values, colors, metrics::COMPACT_PADDING)
}

fn comparison_row_with_padding(
    title: impl IntoElement,
    values: Vec<String>,
    colors: &StudioColors,
    padding_y: f32,
) -> Div {
    div()
        .w_full()
        .flex()
        .border_t_1()
        .border_color(colors.border)
        .child(
            div()
                .w(px(COMPARISON_LABEL_WIDTH))
                .flex_shrink_0()
                .px(px(metrics::COMPACT_PADDING))
                .py(px(padding_y))
                .child(title),
        )
        .children(values.into_iter().map(|value| {
            div()
                .flex_1()
                .min_w(px(COMPARISON_DEVICE_WIDTH))
                .px(px(metrics::COMPACT_PADDING))
                .py(px(padding_y))
                .border_l_1()
                .border_color(colors.border)
                .text_right()
                .child(studio::supporting(value, colors))
        }))
}

fn comparison_table(
    id: SharedString,
    series: &[Series],
    rows: ComparisonRows,
    language: Language,
    colors: &StudioColors,
) -> impl IntoElement {
    comparison_table_with_columns(
        id,
        series.iter().map(device_name).collect(),
        rows,
        language,
        colors,
        metrics::COMPACT_PADDING,
    )
}

fn comparison_table_with_columns(
    id: SharedString,
    columns: Vec<String>,
    rows: ComparisonRows,
    language: Language,
    colors: &StudioColors,
    padding_y: f32,
) -> impl IntoElement {
    div()
        .id(id)
        .w_full()
        .min_w_0()
        .overflow_x_scrollbar()
        .child(
            div()
                .w_full()
                .min_w(px(
                    COMPARISON_LABEL_WIDTH + COMPARISON_DEVICE_WIDTH * columns.len() as f32
                ))
                .flex()
                .flex_col()
                .child(comparison_heading_with_columns(
                    columns, language, colors, padding_y,
                ))
                .children(rows.into_iter().map(|(title, values)| {
                    comparison_row_with_padding(
                        studio::supporting(title, colors),
                        values,
                        colors,
                        padding_y,
                    )
                })),
        )
}

fn analysis_controls(
    session: &Session,
    favorites_only: bool,
    language: Language,
    colors: &StudioColors,
    cx: &mut Context<ImportWorkspace>,
) -> Stateful<Div> {
    let id = session.id;
    let range = session.display_range(session.latest_elapsed());
    let window = analysis::window(session.latest_elapsed());
    let action_group = |label| {
        div()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.))
            .child(studio::supporting(language.text(label), colors))
    };
    let mut display = action_group(TextKey::MemoryCompareToolbarDisplay).child(
        studio::compact_text_button(
            "memory-compare-baseline",
            language.text(TextKey::MemoryCompareSetBaseline),
            session.series.iter().any(|series| {
                !series.ended
                    && series
                        .samples
                        .back()
                        .is_some_and(|point| point.metrics.is_some())
            }),
            false,
            colors,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            if current_session(this, id) {
                this.memory_compare_set_baseline(cx);
            }
        })),
    );
    for (index, mode, label) in [
        (0, DisplayMode::Absolute, TextKey::MemoryCompareAbsolute),
        (1, DisplayMode::Delta, TextKey::MemoryCompareDeltaMode),
    ] {
        display = display.child(
            studio::compact_text_button(
                ("memory-compare-display", index as usize),
                language.text(label),
                true,
                session.analysis.mode == mode,
                colors,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if current_session(this, id) {
                    this.memory_compare_set_mode(mode, cx);
                }
            })),
        );
    }
    display = display.child(
        studio::compact_text_button(
            "memory-compare-favorites-only",
            language.text(if favorites_only {
                TextKey::MemoryCompareAllMetrics
            } else {
                TextKey::MemoryCompareFavoritesOnly
            }),
            true,
            favorites_only,
            colors,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            if current_session(this, id) {
                this.memory_compare.favorites_only = !this.memory_compare.favorites_only;
                cx.notify();
            }
        })),
    );
    let mut cursor = action_group(TextKey::MemoryCompareToolbarCursor);
    for (index, forward, label) in [
        (0, false, TextKey::MemoryComparePreviousPoint),
        (1, true, TextKey::MemoryCompareNextPoint),
    ] {
        let target = cursor_step(
            session
                .series
                .iter()
                .flat_map(|series| series.samples.iter().map(|point| point.elapsed)),
            session.analysis.cursor,
            forward,
            window,
        );
        cursor = cursor.child(
            studio::compact_text_button(
                ("memory-compare-step-cursor", index as usize),
                language.text(label),
                target.is_some(),
                false,
                colors,
            )
            .tooltip(language.text(TextKey::MemoryCompareInteractionHint))
            .on_click(cx.listener(move |this, _, _, cx| {
                if current_session(this, id) {
                    this.memory_compare_set_cursor(target, cx);
                }
            })),
        );
    }
    cursor = cursor.child(
        studio::compact_text_button(
            "memory-compare-clear-cursor",
            language.text(TextKey::MemoryCompareClearCursor),
            session.analysis.cursor.is_some(),
            false,
            colors,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            if current_session(this, id) {
                this.memory_compare_set_cursor(None, cx);
            }
        })),
    );
    let mut interval = action_group(TextKey::MemoryCompareToolbarRange);
    for (index, start, label) in [
        (0, true, TextKey::MemoryCompareRangeStart),
        (1, false, TextKey::MemoryCompareRangeEnd),
    ] {
        let target = session
            .analysis
            .cursor
            .map(|cursor| interval_at_cursor(range, cursor, start));
        interval = interval.child(
            studio::compact_text_button(
                ("memory-compare-interval-endpoint", index as usize),
                language.text(label),
                target.is_some(),
                false,
                colors,
            )
            .tooltip(language.text(TextKey::MemoryCompareInteractionHint))
            .on_click(cx.listener(move |this, _, _, cx| {
                if current_session(this, id) {
                    this.memory_compare_set_range(target, cx);
                }
            })),
        );
    }
    interval = interval.child(
        studio::compact_text_button(
            "memory-compare-clear-range",
            language.text(TextKey::MemoryCompareClearRange),
            session.analysis.selection.is_some(),
            false,
            colors,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            if current_session(this, id) {
                this.memory_compare_set_range(None, cx);
            }
        })),
    );
    let actions = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(metrics::CARD_GAP))
        .child(display)
        .child(cursor)
        .child(interval);
    let mut context = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(metrics::PANEL_GAP))
        .child(studio::supporting(
            language.format(
                TextKey::MemoryCompareSelectedRange,
                &[
                    ("start", &elapsed_number(range.start)),
                    ("end", &elapsed_number(range.end)),
                ],
            ),
            colors,
        ));
    if let Some(time) = session.analysis.cursor {
        context = context.child(studio::supporting(
            language.format(
                TextKey::MemoryCompareCursor,
                &[("time", &elapsed_number(time))],
            ),
            colors,
        ));
    }
    if session
        .series
        .iter()
        .any(|series| series.baseline.is_none())
    {
        context = context.child(studio::supporting(
            language.text(TextKey::MemoryCompareDeltaNeedsBaseline),
            colors,
        ));
    }
    div()
        .id("memory-compare-analysis-toolbar")
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(metrics::PANEL_GAP))
        .p(px(metrics::COMPACT_PADDING))
        .bg(colors.toolbar)
        .border_b_1()
        .border_color(colors.border)
        .child(actions)
        .child(context)
}

fn current_session(workspace: &ImportWorkspace, id: u64) -> bool {
    workspace
        .memory_compare
        .session
        .as_ref()
        .is_some_and(|session| session.id == id)
}

fn value_label(value: Option<i128>, unit: MetricUnit, signed: bool, language: Language) -> String {
    value.map_or_else(
        || language.text(TextKey::MemoryCompareUnavailable).to_owned(),
        |value| {
            let number = match (unit, signed) {
                (MetricUnit::Kib, true) => format!("{:+.2}", value as f64 / 1024.0),
                (MetricUnit::Kib, false) => format!("{:.2}", value as f64 / 1024.0),
                (MetricUnit::Count, true) => format!("{value:+}"),
                (MetricUnit::Count, false) => value.to_string(),
            };
            language.format(
                TextKey::MemoryCompareValue,
                &[
                    ("value", &number),
                    (
                        "unit",
                        &language.text(match unit {
                            MetricUnit::Kib => TextKey::MemoryCompareMegabyte,
                            MetricUnit::Count => TextKey::MemoryCompareCount,
                        }),
                    ),
                ],
            )
        },
    )
}

fn metric_summary_rows(
    series: &[Series],
    key: &MetricKey,
    session: &Session,
    language: Language,
) -> ComparisonRows {
    let stats: Vec<_> = series
        .iter()
        .map(|series| {
            analysis::metric_summary(series, key, session.display_range(session.latest_elapsed()))
        })
        .collect();
    let mut rows: ComparisonRows = [
        TextKey::MemoryCompareCurrent,
        TextKey::MemoryCompareBaseline,
        TextKey::MemoryCompareDelta,
        TextKey::MemoryComparePeak,
        TextKey::MemoryCompareMinimum,
    ]
    .into_iter()
    .map(|label| {
        let values = stats
            .iter()
            .map(|stats| {
                let value = match label {
                    TextKey::MemoryCompareCurrent => stats.current.map(i128::from),
                    TextKey::MemoryCompareBaseline => stats.baseline.map(i128::from),
                    TextKey::MemoryCompareDelta => stats.delta,
                    TextKey::MemoryComparePeak => stats.peak.map(i128::from),
                    TextKey::MemoryCompareMinimum => stats.minimum.map(i128::from),
                    _ => unreachable!(),
                };
                value_label(
                    value,
                    key.unit,
                    label == TextKey::MemoryCompareDelta,
                    language,
                )
            })
            .collect();
        (language.text(label).to_owned(), values)
    })
    .collect();
    rows.push((
        language.text(TextKey::MemoryCompareMean).to_owned(),
        stats
            .iter()
            .map(|stats| {
                stats.mean.map_or_else(
                    || language.text(TextKey::MemoryCompareUnavailable).to_owned(),
                    |mean| {
                        let value = if key.unit == MetricUnit::Kib {
                            mean / 1024.
                        } else {
                            mean
                        };
                        format!(
                            "{value:.2} {}",
                            language.text(if key.unit == MetricUnit::Kib {
                                TextKey::MemoryCompareMegabyte
                            } else {
                                TextKey::MemoryCompareCount
                            })
                        )
                    },
                )
            })
            .collect(),
    ));
    rows.push((
        language
            .text(TextKey::MemoryCompareSampleCoverage)
            .to_owned(),
        stats
            .iter()
            .map(|stats| format!("{} / {}", stats.observed, stats.attempts))
            .collect(),
    ));
    if series.iter().any(|series| series.baseline.is_some()) {
        rows.push((
            language
                .text(TextKey::MemoryCompareBaselineInterval)
                .to_owned(),
            series
                .iter()
                .map(|series| {
                    series.baseline.as_ref().map_or_else(
                        || language.text(TextKey::MemoryCompareUnavailable).to_owned(),
                        |sample| observation_interval(sample, language),
                    )
                })
                .collect(),
        ));
    }
    if let Some(time) = session.analysis.cursor {
        let points: Vec<_> = series
            .iter()
            .map(|series| analysis::point_at(series, time))
            .collect();
        rows.push((
            language.text(TextKey::MemoryCompareCursorValue).to_owned(),
            series
                .iter()
                .zip(&points)
                .map(|(series, point)| {
                    value_label(
                        point.and_then(|point| {
                            analysis::metric_value(series, key, point, session.analysis.mode)
                        }),
                        key.unit,
                        session.analysis.mode == DisplayMode::Delta,
                        language,
                    )
                })
                .collect(),
        ));
        rows.push((
            language
                .text(TextKey::MemoryCompareCursorInterval)
                .to_owned(),
            points
                .iter()
                .map(|point| {
                    point.map_or_else(
                        || language.text(TextKey::MemoryCompareUnavailable).to_owned(),
                        |point| observation_interval(point, language),
                    )
                })
                .collect(),
        ));
    }
    rows
}

fn observation_interval(sample: &super::TimedSample, language: Language) -> String {
    language.format(
        TextKey::MemoryCompareAxisTime,
        &[(
            "time",
            &format!(
                "{:.3}-{:.3}",
                sample.started.as_secs_f64(),
                sample.elapsed.as_secs_f64()
            ),
        )],
    )
}

fn pair_lines(
    session: &Session,
    key: &MetricKey,
    language: Language,
    colors: &StudioColors,
) -> Div {
    let mut lines = div().flex().flex_col();
    if let Some(first) = session.series.first() {
        for other in session.series.iter().skip(1) {
            let value = match analysis::pair_difference(
                first,
                other,
                key,
                session
                    .analysis
                    .cursor
                    .unwrap_or_else(|| session.latest_elapsed()),
            ) {
                Ok(value) => value_label(Some(value), key.unit, true, language),
                Err(PairIssue::TimeSkew) => {
                    language.text(TextKey::MemoryCompareTimeSkew).to_owned()
                }
                Err(PairIssue::Unavailable) => {
                    language.text(TextKey::MemoryCompareUnavailable).to_owned()
                }
                Err(PairIssue::Incompatible) => {
                    language.text(TextKey::MemoryCompareIncompatible).to_owned()
                }
            };
            lines = lines.child(studio::supporting(
                language.format(
                    TextKey::MemoryCompareInstantDifference,
                    &[
                        ("left", &device_name(first)),
                        ("right", &device_name(other)),
                        ("value", &value),
                    ],
                ),
                colors,
            ));
        }
    }
    lines
}

fn pss_table_values(
    value: Option<i128>,
    percent: Option<f64>,
    signed: bool,
    language: Language,
) -> [String; 2] {
    [
        value_label(value, MetricUnit::Kib, signed, language),
        percent.map_or_else(
            || language.text(TextKey::MemoryCompareUnavailable).to_owned(),
            |percent| {
                if signed {
                    format!("{percent:+.2}%")
                } else {
                    format!("{percent:.2}%")
                }
            },
        ),
    ]
}

fn pss_table_rows(
    breakdowns: &[Option<analysis::PssBreakdown>],
    language: Language,
) -> Vec<(String, Vec<[String; 2]>)> {
    let keys: BTreeSet<_> = breakdowns
        .iter()
        .flatten()
        .flat_map(|breakdown| &breakdown.rows)
        .map(|row| &row.key)
        .collect();
    let mut rows = vec![(
        language.text(TextKey::MemoryCompareTotalPss).to_owned(),
        breakdowns
            .iter()
            .map(|breakdown| {
                let breakdown = breakdown.as_ref();
                pss_table_values(
                    breakdown.map(|breakdown| breakdown.total.into()),
                    breakdown.and_then(|breakdown| (breakdown.total != 0).then_some(100.)),
                    false,
                    language,
                )
            })
            .collect(),
    )];
    for key in keys {
        rows.push((
            key.category.clone(),
            breakdowns
                .iter()
                .map(|breakdown| {
                    let row = breakdown
                        .as_ref()
                        .and_then(|breakdown| breakdown.rows.iter().find(|row| row.key == *key));
                    pss_table_values(
                        row.map(|row| row.value.into()),
                        row.and_then(|row| row.percent),
                        false,
                        language,
                    )
                })
                .collect(),
        ));
    }
    rows.push((
        language
            .text(TextKey::MemoryCompareAccountingDifference)
            .to_owned(),
        breakdowns
            .iter()
            .map(|breakdown| {
                let breakdown = breakdown.as_ref();
                pss_table_values(
                    breakdown.map(|breakdown| breakdown.difference),
                    breakdown.and_then(|breakdown| {
                        (breakdown.total != 0)
                            .then(|| breakdown.difference as f64 * 100. / breakdown.total as f64)
                    }),
                    true,
                    language,
                )
            })
            .collect(),
    ));
    rows
}

fn pss_share_table(
    session: &Session,
    section: MetricSection,
    language: Language,
    colors: &StudioColors,
) -> impl IntoElement {
    const FIELD_WIDTH: f32 = 240.;
    const DEVICE_WIDTH: f32 = 280.;
    let breakdowns: Vec<_> = session
        .series
        .iter()
        .map(|series| analysis::pss_breakdown(series, section))
        .collect();
    let mut heading = div().w_full().flex().bg(colors.toolbar).child(
        div()
            .w(px(FIELD_WIDTH))
            .flex_shrink_0()
            .p_2()
            .text_center()
            .child(language.text(TextKey::MemoryCompareReportMetric)),
    );
    for (index, series) in session.series.iter().enumerate() {
        let mut subheading = div().flex().border_t_1().border_color(colors.border);
        for (column, key) in [
            TextKey::MemoryComparePssValue,
            TextKey::MemoryComparePercentage,
        ]
        .into_iter()
        .enumerate()
        {
            subheading = subheading.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .p_2()
                    .text_center()
                    .when(column > 0, |cell| {
                        cell.border_l_1().border_color(colors.border)
                    })
                    .child(language.text(key)),
            );
        }
        heading = heading.child(
            div()
                .flex_1()
                .min_w(px(DEVICE_WIDTH))
                .flex()
                .flex_col()
                .border_l_1()
                .border_color(colors.border)
                .child(
                    label_swatch(
                        device_name(series),
                        Some(series_color(index, colors)),
                        colors,
                    )
                    .w_full()
                    .justify_center()
                    .p_2(),
                )
                .child(subheading),
        );
    }
    let mut table = div()
        .w_full()
        .min_w(px(FIELD_WIDTH + DEVICE_WIDTH * session.series.len() as f32))
        .flex()
        .flex_col()
        .child(heading);
    for (title, values) in pss_table_rows(&breakdowns, language) {
        let mut row = div()
            .w_full()
            .flex()
            .border_t_1()
            .border_color(colors.border)
            .child(div().w(px(FIELD_WIDTH)).flex_shrink_0().p_2().child(title));
        for cells in values {
            let mut device = div()
                .flex_1()
                .min_w(px(DEVICE_WIDTH))
                .flex()
                .border_l_1()
                .border_color(colors.border);
            for (column, text) in cells.into_iter().enumerate() {
                device = device.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .p_2()
                        .text_right()
                        .when(column > 0, |cell| {
                            cell.border_l_1().border_color(colors.border)
                        })
                        .child(text),
                );
            }
            row = row.child(device);
        }
        table = table.child(row);
    }
    div()
        .id("memory-compare-pss-table")
        .w_full()
        .min_w_0()
        .overflow_x_scrollbar()
        .child(table)
}

fn accounting_panel(
    session: &Session,
    section: MetricSection,
    language: Language,
    colors: &StudioColors,
) -> Div {
    studio::card(colors)
        .min_w_0()
        .flex_shrink_0()
        .child(studio::section_title(
            language.text(TextKey::MemoryCompareShare),
            colors,
        ))
        .child(studio::supporting(
            language.text(TextKey::MemoryCompareAccountingNote),
            colors,
        ))
        .child(pss_share_table(session, section, language, colors))
}

fn growth_panel(
    session: &Session,
    ready: bool,
    language: Language,
    colors: &StudioColors,
    cx: &mut Context<ImportWorkspace>,
) -> Div {
    let mut panel = studio::card(colors)
        .min_w_0()
        .flex_shrink_0()
        .child(studio::section_title(
            language.text(TextKey::MemoryCompareTopGrowth),
            colors,
        ));
    let section = MetricSection::Summary;
    let series = &session.series;
    for (index, series) in series.iter().enumerate() {
        let mut device = div().flex().flex_col().gap(px(2.)).child(label_swatch(
            device_name(series),
            Some(series_color(index, colors)),
            colors,
        ));
        device = device.child(studio::supporting(
            series.baseline.as_ref().map_or_else(
                || {
                    language
                        .text(TextKey::MemoryCompareDeltaNeedsBaseline)
                        .to_owned()
                },
                |baseline| {
                    language.format(
                        TextKey::MemoryCompareBaselineAt,
                        &[
                            ("start", &format!("{:.3}", baseline.started.as_secs_f64())),
                            ("end", &format!("{:.3}", baseline.elapsed.as_secs_f64())),
                        ],
                    )
                },
            ),
            colors,
        ));
        device = device.child(studio::supporting(
            series.samples.back().map_or_else(
                || language.text(TextKey::MemoryCompareWaiting).to_owned(),
                |sample| attempt_label(sample, session.latest_elapsed(), language),
            ),
            colors,
        ));
        device = device.child(studio::section_title(
            language.text(TextKey::MemoryCompareTopGrowth),
            colors,
        ));
        let growth = analysis::top_growth(series, section, 5);
        if growth.is_empty() {
            device = device.child(studio::supporting(
                language.text(TextKey::MemoryCompareNoGrowth),
                colors,
            ));
        }
        for row in growth {
            let metric = row.key.clone();
            let id = session.id;
            device = device.child(studio::supporting(
                format!(
                    "{}: {}",
                    row.key.category,
                    value_label(Some(row.delta), row.key.unit, true, language)
                ),
                colors,
            ));
            device = device.child(
                studio::compact_text_button(
                    SharedString::from(format!("memory-live-diagnose-{index}-{:?}", metric)),
                    language.text(TextKey::MemoryCompareEnterDiagnosis),
                    ready && !series.ended && series.identity.is_some(),
                    false,
                    colors,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if current_session(this, id) {
                        this.memory_compare_handoff(index, Some(metric.clone()), cx);
                    }
                })),
            );
            device = device.child(followup_actions(
                &row.key.category,
                index,
                language,
                colors,
                cx,
            ));
        }
        panel = panel.child(device);
    }
    panel
}

fn followup_actions(
    category: &str,
    target: usize,
    language: Language,
    colors: &StudioColors,
    cx: &mut Context<ImportWorkspace>,
) -> Div {
    use super::handoff::Followup;
    let routes = [
        (Followup::JavaDiff, TextKey::MemoryCompareJavaDiff),
        (
            Followup::JavaDominators,
            TextKey::MemoryCompareJavaDominators,
        ),
        (
            Followup::JavaReferences,
            TextKey::MemoryCompareJavaReferences,
        ),
        (
            Followup::NativeAllocations,
            TextKey::MemoryCompareNativeAllocations,
        ),
        (
            Followup::NativeCallTree,
            TextKey::MemoryCompareNativeCallTree,
        ),
        (
            Followup::GraphicsBitmap,
            TextKey::MemoryCompareGraphicsBitmap,
        ),
        (
            Followup::GraphicsLifecycle,
            TextKey::MemoryCompareGraphicsLifecycle,
        ),
    ];
    let mut row = div().flex().flex_wrap().gap_2();
    for (index, (route, label)) in routes.into_iter().enumerate() {
        let relevant = match route {
            Followup::JavaDiff | Followup::JavaDominators | Followup::JavaReferences => {
                matches!(category, "Java Heap" | "Dalvik Heap")
            }
            Followup::NativeAllocations | Followup::NativeCallTree => category == "Native Heap",
            Followup::GraphicsBitmap | Followup::GraphicsLifecycle => {
                matches!(category, "Graphics" | "EGL mtrack" | "GL mtrack")
            }
        };
        if !relevant {
            continue;
        }
        row = row.child(
            studio::compact_text_button(
                SharedString::from(format!("memory-live-followup-{category}-{target}-{index}")),
                language.text(label),
                true,
                false,
                colors,
            )
            .on_click(
                cx.listener(move |this, _, _, cx| this.memory_compare_followup(target, route, cx)),
            ),
        );
    }
    row
}

fn favorite_button(
    key: &MetricKey,
    id: u64,
    favorite: bool,
    language: Language,
    colors: &StudioColors,
    cx: &mut Context<ImportWorkspace>,
) -> impl IntoElement {
    let owned = key.clone();
    studio::compact_text_button(
        SharedString::from(format!("memory-compare-favorite-{key:?}")),
        language.text(if favorite {
            TextKey::MemoryCompareUnfavorite
        } else {
            TextKey::MemoryCompareFavorite
        }),
        true,
        favorite,
        colors,
    )
    .on_click(cx.listener(move |this, _, _, cx| {
        if current_session(this, id) {
            this.memory_compare_toggle_favorite(owned.clone(), cx);
        }
    }))
}

fn objects_table(
    keys: &[&MetricKey],
    session: &Session,
    favorites: &BTreeSet<MetricKey>,
    language: Language,
    colors: &StudioColors,
    cx: &mut Context<ImportWorkspace>,
) -> AnyElement {
    let mut table = div()
        .w_full()
        .min_w(px(
            COMPARISON_LABEL_WIDTH + COMPARISON_DEVICE_WIDTH * session.series.len() as f32
        ))
        .flex()
        .flex_col()
        .child(comparison_heading(&session.series, language, colors));
    for key in keys {
        table = table
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .p(px(metrics::COMPACT_PADDING))
                    .bg(colors.toolbar)
                    .border_t_1()
                    .border_color(colors.border)
                    .child(format!("{} · {}", key.category, key.measure))
                    .child(favorite_button(
                        key,
                        session.id,
                        favorites.contains(*key),
                        language,
                        colors,
                        cx,
                    )),
            )
            .children(
                metric_summary_rows(&session.series, key, session, language)
                    .into_iter()
                    .map(|(title, values)| {
                        comparison_row(studio::supporting(title, colors), values, colors)
                    }),
            )
            .child(pair_lines(session, key, language, colors));
    }
    studio::card(colors)
        .min_w_0()
        .flex_shrink_0()
        .child(
            div()
                .id("memory-compare-objects-table")
                .w_full()
                .overflow_x_scrollbar()
                .child(table),
        )
        .into_any_element()
}

#[derive(Default)]
struct ChartPointer {
    bounds: Option<Bounds<Pixels>>,
    anchor: Option<Duration>,
}

fn chart_plot_bounds(bounds: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
    let width = bounds.size.width - px(CHART_INSET_X * 2.);
    let height = bounds.size.height - px(CHART_INSET_Y * 2.);
    (width > px(0.) && height > px(0.)).then(|| {
        Bounds::new(
            point(
                bounds.origin.x + px(CHART_INSET_X),
                bounds.origin.y + px(CHART_INSET_Y),
            ),
            size(width, height),
        )
    })
}

fn pointer_at(state: &ChartPointer, position: Point<Pixels>, range: TimeRange) -> Option<Duration> {
    let bounds = chart_plot_bounds(state.bounds?)?;
    pointer_time(
        f32::from(position.x),
        f32::from(bounds.origin.x),
        f32::from(bounds.size.width),
        range,
    )
}

fn chart_trace_path(
    trace: &[(f32, Option<i128>)],
    plot: Bounds<Pixels>,
    scale: &SignedAxisScale,
) -> (Option<Path<Pixels>>, Vec<Point<Pixels>>) {
    let mut line = PathBuilder::stroke(px(1.5));
    let mut isolated = Vec::new();
    let mut previous = false;
    for (index, (x, value)) in trace.iter().enumerate() {
        let Some(value) = value else {
            previous = false;
            continue;
        };
        let location = point(
            plot.origin.x + plot.size.width * *x,
            plot.origin.y + plot.size.height * (1. - scale.fraction(*value)),
        );
        if previous {
            line.line_to(location);
        } else {
            line.move_to(location);
            if !trace.get(index + 1).is_some_and(|(_, next)| next.is_some()) {
                isolated.push(location);
            }
        }
        previous = true;
    }
    (line.build().ok(), isolated)
}

fn metric_card(
    key: &MetricKey,
    session: &Session,
    favorites: &BTreeSet<MetricKey>,
    range: TimeRange,
    language: Language,
    colors: &StudioColors,
    window: &mut Window,
    cx: &mut Context<ImportWorkspace>,
) -> Div {
    let id = session.id;
    let mode = session.analysis.mode;
    let TimeRange { start, end } = range;
    let span = end.saturating_sub(start).as_secs_f64().max(f64::EPSILON);
    let mut minimum = 0;
    let mut maximum = 0;
    let traces = session
        .series
        .iter()
        .enumerate()
        .map(|(index, series)| {
            let points = series
                .samples
                .iter()
                .filter(|point| range.contains(point.elapsed))
                .map(|point| {
                    let value = analysis::metric_value(series, key, point, mode);
                    if let Some(value) = value {
                        minimum = minimum.min(value);
                        maximum = maximum.max(value);
                    }
                    (
                        ((point.elapsed.saturating_sub(start).as_secs_f64() / span) as f32),
                        value,
                    )
                })
                .collect::<Vec<_>>();
            (series_color(index, colors), points)
        })
        .collect::<Vec<_>>();
    let scale = SignedAxisScale::new(minimum, maximum, key.unit);
    let ticks = scale.ticks();
    let gutter = ticks
        .iter()
        .map(|(_, label)| label.len())
        .max()
        .unwrap_or(1) as f32
        * 7.
        + 10.;
    let y_labels = div()
        .w(px(gutter))
        .h(px(CHART_HEIGHT))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .justify_between()
        .children(ticks.into_iter().map(|(_, label)| {
            div()
                .w_full()
                .h(px(CHART_INSET_Y * 2.))
                .flex()
                .justify_end()
                .items_center()
                .text_size(px(studio::FONT_SUPPORTING))
                .text_color(colors.secondary_text)
                .child(label)
        }));
    let pointer = window.use_keyed_state(
        SharedString::from(format!("memory-compare-pointer-{id}-{key:?}")),
        cx,
        |_, _| ChartPointer::default(),
    );
    let prepaint_pointer = pointer.clone();
    let down_pointer = pointer.clone();
    let move_pointer = pointer.clone();
    let up_pointer = pointer.clone();
    let outside_pointer = pointer;
    let border = colors.border;
    let axis_color = colors.secondary_text;
    let cursor_color = colors.accent;
    let selection_color = colors.accent.alpha(0.12);
    let cursor = session
        .analysis
        .cursor
        .filter(|time| range.contains(*time))
        .map(|time| ((time - start).as_secs_f64() / span) as f32);
    let selection = session.analysis.selection.and_then(|selection| {
        let a = selection.start.max(start);
        let b = selection.end.min(end);
        (a <= b).then(|| {
            (
                ((a - start).as_secs_f64() / span) as f32,
                ((b - start).as_secs_f64() / span) as f32,
            )
        })
    });
    let chart = canvas(
        move |bounds, _, cx| {
            prepaint_pointer.update(cx, |state, _| state.bounds = Some(bounds));
        },
        move |bounds, _, window, _| {
            let Some(plot) = chart_plot_bounds(bounds) else {
                return;
            };
            let width = plot.size.width;
            let height = plot.size.height;
            let origin = plot.origin;
            if let Some((a, b)) = selection {
                paint_rect(
                    point(origin.x + width * a, origin.y),
                    size(width * (b - a), height),
                    px(0.),
                    selection_color,
                    window,
                );
            }
            for fraction in [0., 0.5, 1.] {
                paint_rect(
                    point(origin.x, origin.y + height * fraction),
                    size(width, px(1.)),
                    px(0.),
                    border,
                    window,
                );
                paint_rect(
                    point(origin.x - px(3.), origin.y + height * fraction),
                    size(px(4.), px(1.)),
                    px(0.),
                    axis_color,
                    window,
                );
            }
            paint_rect(origin, size(px(1.), height), px(0.), axis_color, window);
            paint_rect(
                point(origin.x, origin.y + height),
                size(width, px(1.)),
                px(0.),
                axis_color,
                window,
            );
            for (color, trace) in &traces {
                let (path, isolated) = chart_trace_path(trace, plot, &scale);
                for location in isolated {
                    paint_rect(
                        point(location.x - px(2.), location.y - px(2.)),
                        size(px(4.), px(4.)),
                        px(2.),
                        *color,
                        window,
                    );
                }
                if let Some(path) = path {
                    window.paint_path(path, *color);
                }
            }
            if let Some(cursor) = cursor {
                paint_rect(
                    point(origin.x + width * cursor, origin.y),
                    size(px(1.), height),
                    px(0.),
                    cursor_color,
                    window,
                );
            }
        },
    )
    .size_full();
    let chart = div()
        .id(SharedString::from(format!("memory-compare-chart-{key:?}")))
        .flex_1()
        .min_w_0()
        .h(px(CHART_HEIGHT))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                if !current_session(this, id) {
                    return;
                }
                if let Some(time) = pointer_at(down_pointer.read(cx), event.position, range) {
                    down_pointer.update(cx, |state, _| state.anchor = Some(time));
                    this.memory_compare_set_cursor(Some(time), cx);
                }
            }),
        )
        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            if !current_session(this, id) {
                return;
            }
            if let Some(time) = pointer_at(move_pointer.read(cx), event.position, range) {
                let anchor = move_pointer.read(cx).anchor;
                if event.dragging() {
                    if let Some(anchor) = anchor {
                        this.memory_compare_set_range(selected_interval(anchor, time), cx);
                    }
                } else if anchor.is_some() {
                    move_pointer.update(cx, |state, _| state.anchor = None);
                }
                this.memory_compare_set_cursor(Some(time), cx);
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseUpEvent, _, cx| {
                if !current_session(this, id) {
                    return;
                }
                let anchor = up_pointer.read(cx).anchor;
                up_pointer.update(cx, |state, _| state.anchor = None);
                if let Some(time) = pointer_at(up_pointer.read(cx), event.position, range) {
                    if let Some(anchor) = anchor
                        && let Some(selected) = selected_interval(anchor, time)
                    {
                        this.memory_compare_set_range(Some(selected), cx);
                    }
                    this.memory_compare_set_cursor(Some(time), cx);
                }
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                if current_session(this, id) {
                    outside_pointer.update(cx, |state, _| state.anchor = None);
                }
            }),
        )
        .child(chart);
    let card = studio::card(colors).min_w_0().flex_shrink_0().child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .child(studio::section_title(
                language.format(
                    TextKey::MemoryCompareMetric,
                    &[("category", &key.category), ("measure", &key.measure)],
                ),
                colors,
            ))
            .child(favorite_button(
                key,
                id,
                favorites.contains(key),
                language,
                colors,
                cx,
            )),
    );
    card.child(comparison_table(
        format!("memory-compare-statistics-{key:?}").into(),
        &session.series,
        metric_summary_rows(&session.series, key, session, language),
        language,
        colors,
    ))
    .child(pair_lines(session, key, language, colors))
    .child(studio::supporting(
        language.text(match key.unit {
            MetricUnit::Kib => TextKey::MemoryCompareMegabyte,
            MetricUnit::Count => TextKey::MemoryCompareCount,
        }),
        colors,
    ))
    .child(div().w_full().flex().child(y_labels).child(chart))
    .child(
        div()
            .pl(px(gutter + CHART_INSET_X))
            .pr(px(CHART_INSET_X))
            .flex()
            .children(
                [start, start + end.saturating_sub(start) / 2, end]
                    .into_iter()
                    .enumerate()
                    .map(|(index, time)| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(index == 0, |label| label.text_left())
                            .when(index == 1, |label| label.text_center())
                            .when(index == 2, |label| label.text_right())
                            .child(studio::supporting(
                                language.format(
                                    TextKey::MemoryCompareAxisTime,
                                    &[("time", &elapsed_number(time))],
                                ),
                                colors,
                            ))
                    }),
            ),
    )
}

fn paint_rect(
    origin: Point<Pixels>,
    size: Size<Pixels>,
    radius: Pixels,
    color: Rgba,
    window: &mut Window,
) {
    window.paint_quad(quad(
        Bounds::new(origin, size),
        radius,
        color,
        px(0.),
        transparent_black(),
        BorderStyle::Solid,
    ));
}

fn device_name(series: &Series) -> String {
    let suffix = format!(" ({})", series.target.serial);
    series
        .target
        .device_name
        .strip_suffix(&suffix)
        .unwrap_or(&series.target.device_name)
        .to_owned()
}

fn label_swatch(label: String, color: Option<Rgba>, colors: &StudioColors) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(metrics::CARD_GAP))
        .min_w_0()
        .when_some(color, |row, color| {
            row.child(div().size(px(8.)).flex_shrink_0().rounded_full().bg(color))
        })
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(color.unwrap_or(colors.text))
                .font_weight(FontWeight::SEMIBOLD)
                .child(label),
        )
}

fn error_text(text: String, colors: &StudioColors) -> Div {
    studio::supporting(text, colors).text_color(colors.error)
}

fn process_label(name: &str, pid: u32, language: Language) -> String {
    language.format(
        TextKey::MemoryCompareProcess,
        &[("name", &name), ("pid", &pid)],
    )
}

fn elapsed_number(elapsed: Duration) -> String {
    format!("{:.1}", elapsed.as_secs_f64())
}

fn series_color(index: usize, colors: &StudioColors) -> Rgba {
    // A golden-angle hue step avoids repeating colors when more devices join.
    let hue = (0.58 + index as f32 * 0.618_034).fract();
    hsla(hue, 0.62, if colors.dark { 0.68 } else { 0.34 }, 1.).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn comparison_action_buttons_reuse_the_memory_navigation_button_style() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let actions = source
            .split_once("let mut actions = div()")
            .unwrap()
            .1
            .split_once("for (index, row) in state.devices")
            .unwrap()
            .0;
        assert_eq!(actions.matches("toolbar_button(").count(), 4);
        assert!(!actions.contains("studio::text_button("));
        let start = actions
            .split_once("\"memory-compare-start\"")
            .unwrap()
            .1
            .split_once("\"memory-compare-stop\"")
            .unwrap()
            .0;
        assert!(start.contains("self.memory_compare_can_start()"));
        assert!(start.contains("self.memory_compare_start_block_reason()"));
        assert!(!start.contains("diagnosis_handoff_ready"));
        for callback in [
            "this.memory_compare_refresh(cx)",
            "this.memory_compare_start(cx)",
            "this.memory_compare_stop(cx)",
            "this.memory_compare_export_html(cx)",
        ] {
            assert!(actions.contains(callback));
        }
        let widgets = include_str!("../widgets.rs");
        let style = widgets
            .split_once("pub(super) fn toolbar_button(")
            .unwrap()
            .1
            .split_once("pub(super) fn selector_button(")
            .unwrap()
            .0;
        assert!(style.contains(".h(px(24.))"));
        assert!(style.contains(".text_size(px(typography::SUPPORTING))"));
    }

    #[::core::prelude::v1::test]
    fn archive_summary_visibility_uses_the_resolved_metric_section() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let section = source.find("let section = if").unwrap();
        let archive = source
            .find("super::archive::full_summary(self, colors, cx)")
            .unwrap();
        assert!(section < archive);
        assert!(source[section..archive].contains("keys.iter().next().map_or(state.section"));
        assert!(source[section..archive].contains("if section == MetricSection::Summary {"));
        assert_eq!(source.matches("super::archive::full_summary(").count(), 1);
    }

    #[::core::prelude::v1::test]
    fn summary_keeps_accounting_without_charts_and_detail_keeps_grouped_metric_cards() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let workspace = source.split_once("fn comparison_notes(").unwrap().0;
        assert!(!workspace.contains("show_overview"));
        assert_eq!(
            workspace.matches("page.child(analysis_controls(").count(),
            1
        );
        assert!(!workspace.contains("content.child(analysis_controls("));
        let accounting = workspace
            .split_once("if section == MetricSection::Summary {")
            .unwrap()
            .1;
        assert!(accounting.contains("super::archive::full_summary(self, colors, cx)"));
        assert!(accounting.contains("content = content.child(accounting_panel("));
        let charts = workspace
            .split_once("else if section != MetricSection::Summary {")
            .unwrap()
            .1;
        assert!(charts.contains("content = content.child(metric_grid("));
        let grid = workspace.split_once("fn metric_grid(").unwrap().1;
        assert!(grid.contains("keys.chunks(CHARTS_PER_ROW)"));
        assert!(grid.contains("metric_card("));
        assert!(workspace.contains("else if section == MetricSection::Detail {"));
    }

    #[::core::prelude::v1::test]
    fn chart_hit_testing_and_axis_labels_share_the_actual_plot_bounds() {
        for width in [220., 600.] {
            let bounds = Bounds::new(point(px(100.), px(200.)), size(px(width), px(CHART_HEIGHT)));
            let plot = chart_plot_bounds(bounds).unwrap();
            assert_eq!(plot.origin, point(px(103.), px(208.)));
            assert_eq!(plot.size.height, px(88.));
            let pointer = ChartPointer {
                bounds: Some(bounds),
                anchor: None,
            };
            for first in [0, 990] {
                let range = TimeRange {
                    start: Duration::from_secs(first),
                    end: Duration::from_secs(first + 120),
                };
                for (fraction, time) in [(0., first), (0.5, first + 60), (1., first + 120)] {
                    let at = point(plot.origin.x + plot.size.width * fraction, plot.origin.y);
                    assert_eq!(
                        pointer_at(&pointer, at, range),
                        Some(Duration::from_secs(time))
                    );
                }
                assert!(pointer_at(&pointer, bounds.origin, range).is_none());
            }
        }
        assert!(
            chart_plot_bounds(Bounds::new(
                point(px(0.), px(0.)),
                size(px(6.), px(CHART_HEIGHT))
            ))
            .is_none()
        );
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let labels = source
            .split_once(".pl(px(gutter + CHART_INSET_X))")
            .unwrap()
            .1
            .split_once("fn paint_rect(")
            .unwrap()
            .0;
        assert!(labels.contains(".flex_1()"));
        assert!(labels.contains(".when(index == 1, |label| label.text_center())"));
        assert!(!labels.contains(".justify_between()"));
    }

    #[::core::prelude::v1::test]
    fn chart_paths_keep_signed_values_and_never_bridge_a_missing_sample() {
        let plot = Bounds::new(point(px(20.), px(30.)), size(px(100.), px(80.)));
        let scale = SignedAxisScale::new(-1024, 1024, MetricUnit::Kib);
        let trace = [
            (0., Some(-1024)),
            (0.2, Some(1024)),
            (0.4, None),
            (0.6, Some(1024)),
            (0.8, Some(-1024)),
            (0.9, None),
            (1., Some(0)),
        ];
        let (path, isolated) = chart_trace_path(&trace, plot, &scale);
        assert_eq!(isolated, [point(px(120.), px(70.))]);
        let path = path.unwrap();
        assert!(!path.vertices.is_empty());
        for triangle in path.vertices.as_chunks::<3>().0 {
            assert!(
                triangle.iter().all(|vertex| vertex.xy_position.x < px(50.))
                    || triangle.iter().all(|vertex| vertex.xy_position.x > px(70.))
            );
        }
        assert!(path.bounds.origin.y <= px(30.));
        assert!(path.bounds.origin.y + path.bounds.size.height >= px(110.));
        let (_, isolated) = chart_trace_path(&[(0.5, Some(0))], plot, &scale);
        assert_eq!(isolated, [point(px(70.), px(70.))]);
        let (path, isolated) = chart_trace_path(&[(0.5, None)], plot, &scale);
        assert!(path.unwrap().vertices.is_empty());
        assert!(isolated.is_empty());
    }

    #[::core::prelude::v1::test]
    fn device_process_selectors_follow_export_in_the_wrapping_toolbar() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let actions = source
            .split_once("let mut actions = div()")
            .unwrap()
            .1
            .split_once("let mut content = div()")
            .unwrap()
            .0;
        assert!(actions.contains(".flex_wrap()"));
        assert!(actions.contains("for (index, row) in state.devices.iter().enumerate()"));
        assert!(actions.contains("actions = actions.child("));
        assert!(!actions.contains(".w(px(420.))"));
        assert!(actions.contains(".max_w_full()"));
        assert!(actions.contains(".flex_shrink_0()"));
        assert!(actions.contains(".when(index == 0, |device|"));
        assert!(actions.contains(".border_l_1()"));
        assert!(actions.contains(".border_color(colors.border)"));
        assert!(
            actions.find("\"memory-compare-export-html\"").unwrap()
                < actions.find("device_row(row, Some(color),").unwrap()
        );
        assert!(!source.contains("devices.child(targets)"));
        assert!(!source.contains("TextKey::MemoryCompareChooseTargets"));
    }

    #[::core::prelude::v1::test]
    fn process_selectors_are_compact_without_changing_selection_behavior() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let picker = source
            .split_once("fn device_row(")
            .unwrap()
            .1
            .split_once("fn series_card(")
            .unwrap()
            .0;
        assert!(picker.contains(".w(px(180.)).flex_shrink_0().child(picker)"));
        assert!(picker.contains(".gap(px(4.))"));
        assert!(picker.contains(".max_w(px(220.))"));
        assert!(!picker.contains("label_swatch(label, color, colors).flex_1()"));
        assert!(!picker.contains(".max_w(px(420.))"));
        assert!(picker.contains(".searchable(true)"));
        assert!(picker.contains(".cleanable(true)"));
        assert!(picker.contains("!can_select"));
        assert!(
            picker.contains("this.memory_compare_select(&serial, values.first().copied(), cx)")
        );
        assert!(picker.contains("combo.set_selected_values(row.selected.as_slice(), window, cx)"));
        assert!(picker.contains(".when_some(status,"));
    }

    #[::core::prelude::v1::test]
    fn app_info_is_after_budget_and_before_the_explanations_tab() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let (workspace, notes) = source.split_once("fn comparison_notes(").unwrap();
        let notes = notes.split_once("fn device_color_index(").unwrap().0;
        for key in [
            "MemoryCompareIntro",
            "MemoryCompareSelectedDevices",
            "MemoryCompareMetricNote",
            "MemoryCompareObservationNote",
            "MemoryCompareTimingNote",
        ] {
            assert!(
                !workspace.contains(key),
                "{key} must not remain in the workspace"
            );
            assert!(notes.contains(key));
        }
        assert!(workspace.contains("if showing_notes {"));
        assert!(
            workspace.contains("content.child(comparison_notes(selected_count, language, colors))")
        );
        let tabs = workspace
            .split_once("let tabs = div()")
            .unwrap()
            .1
            .split_once("let section_keys:")
            .unwrap()
            .0;
        assert_eq!(SECTIONS.last().unwrap().0, MetricSection::Budget);
        let app_info = tabs.find("\"memory-compare-app-info\"").unwrap();
        assert!(tabs.find("SECTIONS").unwrap() < app_info);
        assert!(app_info < tabs.find("\"memory-compare-notes\"").unwrap());
        assert!(tabs.contains("showing_metrics && section == candidate"));
        for tab in ["Metrics", "Capture", "Growth", "AppInfo", "Notes"] {
            assert!(tabs.contains(&format!("controls.tab = ReportTab::{tab}")));
        }
        assert!(
            workspace.contains(
                "let showing_metrics = matches!(controls.read(cx).tab, ReportTab::Metrics)"
            )
        );
        assert!(workspace.contains("if showing_app_info {"));
        assert_eq!(
            Language::SimplifiedChinese.text(TextKey::MemoryCompareAppInfo),
            "应用信息"
        );
        assert_eq!(
            Language::English.text(TextKey::MemoryCompareAppInfo),
            "App info"
        );
        assert_eq!(
            Language::SimplifiedChinese.text(TextKey::MemoryCompareNotes),
            "说明"
        );
        assert_eq!(Language::English.text(TextKey::MemoryCompareNotes), "Notes");
    }

    #[::core::prelude::v1::test]
    fn capture_tab_exclusively_owns_recording_controls_and_device_status_cards() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let (capture, metrics) = source.split_once("let tabs = div()").unwrap();
        assert_eq!(source.matches("super::archive::controls(").count(), 1);
        assert_eq!(source.matches("series_card(\n").count(), 2); // call and function definition
        assert!(capture.contains("content = content.when(showing_capture, |content|"));
        assert!(capture.contains("super::archive::controls(self, &scenario, colors, cx)"));
        assert!(capture.contains("super::archive::history_controls(self, colors, cx)"));
        assert!(capture.contains("if showing_capture && let Some(session) = &state.session {"));
        assert!(!capture.contains("showing_metrics && show_overview"));
        assert!(
            !metrics
                .split("fn application_info(")
                .next()
                .unwrap()
                .contains("series_card(")
        );
        assert!(
            metrics.find("\"memory-compare-capture\"").unwrap() < metrics.find("SECTIONS").unwrap()
        );
        assert!(metrics.contains("controls.tab = ReportTab::Capture"));
        assert!(metrics.contains("controls.tab = ReportTab::Metrics"));
        assert_eq!(
            Language::SimplifiedChinese.text(TextKey::MemoryCompareCapture),
            "采集与设备"
        );
        assert_eq!(
            Language::English.text(TextKey::MemoryCompareCapture),
            "Capture & devices"
        );
        assert!(source.contains("#[default]\n    Metrics,"));
        let metric_sections = [
            MetricSection::Summary,
            MetricSection::Detail,
            MetricSection::Objects,
            MetricSection::Sql,
            MetricSection::Budget,
        ];
        assert_eq!(SECTIONS.map(|(section, _)| section), metric_sections);
    }

    #[::core::prelude::v1::test]
    fn diagnosis_rejection_remains_visible_outside_capture_without_recording_controls() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let feedback = source
            .split_once("if !showing_capture && let Some(error) = &state.archive.error {")
            .unwrap()
            .1
            .split_once("\n        }")
            .unwrap()
            .0;
        assert!(feedback.contains("content = content.child(error_text(error.clone(), colors))"));
        assert!(!feedback.contains("archive::controls"));
        assert!(!feedback.contains("series_card"));
        let archive = include_str!("archive.rs");
        assert!(archive.contains("TextKey::MemoryCompareScenarioRequired"));
    }

    #[::core::prelude::v1::test]
    fn notes_share_one_card_with_numbered_hanging_indents() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let notes = source
            .split_once("fn comparison_notes(")
            .unwrap()
            .1
            .split_once("fn device_color_index(")
            .unwrap()
            .0;
        assert_eq!(notes.matches("studio::card(colors)").count(), 1);
        assert!(notes.contains(".enumerate()"));
        assert!(notes.contains("format!(\"{}.\", index + 1)"));
        assert!(notes.contains(".w(px(18.))"));
        assert!(notes.contains("studio::supporting(text, colors).flex_1().min_w_0()"));
        assert!(notes.contains("language.format(key, &[(\"count\", &selected_count)])"));
    }

    #[::core::prelude::v1::test]
    fn device_status_cards_share_equal_width_rows_and_keep_actions_in_the_footer() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let cards = source
            .split_once("for (row_index, series_row) in session.series.chunks(2).enumerate()")
            .unwrap()
            .1
            .split_once("let tabs = div()")
            .unwrap()
            .0;
        assert!(cards.contains(".items_stretch()"));
        assert!(cards.contains(".flex_1()"));
        assert!(cards.contains(".min_w_0()"));
        assert!(!cards.contains(".flex_wrap()"));
        assert!(cards.contains("let index = row_index * 2 + offset"));
        assert!(cards.contains("!state.archive.busy"));
        assert!(cards.contains("series.identity.is_some()"));
        assert!(cards.contains("!series.ended"));
        assert!(cards.contains("self.diagnosis_handoff_ready()"));
        let card = source
            .split_once("fn series_card(")
            .unwrap()
            .1
            .split_once("fn identity_label(")
            .unwrap()
            .0;
        let copy = card.find("\"memory-compare-copy-dump\"").unwrap();
        let diagnosis = card.find("\"memory-live-diagnosis\"").unwrap();
        assert!(copy < diagnosis);
        assert!(card.contains("current_session(this, session_id)"));
        assert!(card.contains("this.memory_compare_handoff(index, None, cx)"));
        assert_eq!(card.matches(".child(actions)").count(), 1);
        assert!(
            card.rfind(".child(actions)").unwrap()
                > card.find("TextKey::MemoryCompareRawPreview").unwrap()
        );
        assert!(card.contains(".min_h_0()"));
        assert!(card.contains(".overflow_hidden()"));
        assert!(!card.contains(".child(div().flex_1())"));
    }

    #[::core::prelude::v1::test]
    fn device_cards_show_raw_previews_directly_without_a_shared_expansion_toggle() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let card = source
            .split_once("fn series_card(")
            .unwrap()
            .1
            .split_once("fn identity_label(")
            .unwrap()
            .0;
        for removed in [
            "raw_target",
            "memory-compare-show-dump",
            "MemoryCompareShowDump",
            "MemoryCompareHideDump",
            "expanded",
        ] {
            assert!(!source.contains(removed), "obsolete dump toggle: {removed}");
        }
        assert!(card.contains("card.child("));
        assert!(card.contains("TextKey::MemoryCompareRawPreview"));
        assert!(card.contains(".child(match raw {"));
        assert!(card.contains(".filter(|_| series.error.is_none())"));
        assert!(card.contains("raw.len().min(RAW_PREVIEW_BYTES)"));
        assert!(card.contains("!raw.is_char_boundary(end)"));
        assert!(!card.contains(".max_h(px(200.))"));
        assert!(card.contains(".overflow_y_scrollbar()"));
        assert!(card.contains(".id((\"memory-compare-raw-scroll\", index))"));
        assert!(card.contains(".flex_1()"));
        assert!(card.contains("TextKey::MemoryCompareRawLimited"));
        assert!(card.contains("TextKey::MemoryCompareUnavailable"));
        assert!(card.contains("cx.write_to_clipboard(ClipboardItem::new_string(raw.clone()))"));
    }

    #[::core::prelude::v1::test]
    fn capture_layout_bounds_recordings_and_fills_device_space_with_independent_scrolls() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let capture = source
            .split_once("content = content.when(showing_capture, |content|")
            .unwrap()
            .1
            .split_once("let tabs = div()")
            .unwrap()
            .0;
        let recordings = capture.split("if !showing_capture").next().unwrap();
        assert!(recordings.contains(".h(px(RECORDING_ROW_HEIGHT))"));
        assert!(recordings.contains(".max_h(relative(0.45))"));
        assert!(recordings.contains(".min_h(px(RECORDING_ROW_MIN_HEIGHT))"));
        assert!(recordings.contains(".items_stretch()"));
        assert_eq!(recordings.matches(".flex_1()").count(), 2);
        assert_eq!(recordings.matches(".min_w_0()").count(), 2);
        assert!(!recordings.contains(".flex_wrap()"));
        assert!(capture.contains(".min_h(px(DEVICE_ROW_MIN_HEIGHT))"));
        assert!(capture.contains(".id(\"memory-compare-devices\")"));
        assert!(capture.contains(".overflow_y_scrollbar()"));
        let viewport = source
            .split_once("let mut content = div()")
            .unwrap()
            .1
            .split_once("let elapsed =")
            .unwrap()
            .0;
        assert!(viewport.contains(".flex_1()"));
        assert!(viewport.contains(".min_h_0()"));
        assert!(viewport.contains(".when(showing_capture, |content| content.overflow_hidden())"));
        assert!(
            viewport.contains(".when(!showing_capture, |content| content.overflow_y_scroll())")
        );
    }

    #[::core::prelude::v1::test]
    fn pss_table_aligns_reported_categories_without_filling_missing_cells() {
        let row = |category: &str, value, percent| analysis::BreakdownRow {
            key: MetricKey {
                section: MetricSection::Summary,
                category: category.into(),
                measure: "PSS".into(),
                unit: MetricUnit::Kib,
            },
            value,
            percent,
        };
        let breakdowns = [
            Some(analysis::PssBreakdown {
                total: 102_400,
                rows: vec![row("Java Heap", 25_600, Some(25.)), row("OEM", 0, Some(0.))],
                difference: 76_800,
            }),
            Some(analysis::PssBreakdown {
                total: 102_400,
                rows: vec![row("Native Heap", 122_880, Some(120.))],
                difference: -20_480,
            }),
            None,
        ];
        for language in [Language::English, Language::SimplifiedChinese] {
            let rows = pss_table_rows(&breakdowns, language);
            let unavailable = language.text(TextKey::MemoryCompareUnavailable).to_owned();
            assert_eq!(rows.len(), 5);
            assert_eq!(rows[0].0, language.text(TextKey::MemoryCompareTotalPss));
            assert_eq!(rows[0].1[0], ["100.00 MiB", "100.00%"]);
            let java = &rows.iter().find(|row| row.0 == "Java Heap").unwrap().1;
            assert_eq!(java[0], ["25.00 MiB", "25.00%"]);
            assert_eq!(java[1], [unavailable.clone(), unavailable.clone()]);
            let native = &rows.iter().find(|row| row.0 == "Native Heap").unwrap().1;
            assert_eq!(native[0], [unavailable.clone(), unavailable.clone()]);
            assert_eq!(native[1], ["120.00 MiB", "120.00%"]);
            let oem = &rows.iter().find(|row| row.0 == "OEM").unwrap().1;
            assert_eq!(oem[0], ["0.00 MiB", "0.00%"]);
            assert_eq!(rows.last().unwrap().1[0], ["+75.00 MiB", "+75.00%"]);
            assert_eq!(rows.last().unwrap().1[1], ["-20.00 MiB", "-20.00%"]);
            assert!(
                rows.iter().all(|row| row.1.len() == 3
                    && row.1[2] == [unavailable.clone(), unavailable.clone()])
            );
        }
    }

    #[::core::prelude::v1::test]
    fn pss_table_keeps_zero_totals_and_undefined_percentages_distinct() {
        let rows = pss_table_rows(
            &[Some(analysis::PssBreakdown {
                total: 0,
                rows: vec![analysis::BreakdownRow {
                    key: MetricKey {
                        section: MetricSection::Detail,
                        category: "Dalvik Heap".into(),
                        measure: "PSS".into(),
                        unit: MetricUnit::Kib,
                    },
                    value: 0,
                    percent: None,
                }],
                difference: 0,
            })],
            Language::English,
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].1[0], ["0.00 MiB", "Unavailable"]);
        assert_eq!(rows[1].1[0], ["0.00 MiB", "Unavailable"]);
        assert_eq!(rows[2].1[0], ["+0.00 MiB", "Unavailable"]);
    }

    #[::core::prelude::v1::test]
    fn pss_share_has_grouped_device_headers_and_preserves_growth_actions() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let table = source
            .split_once("fn pss_share_table(")
            .unwrap()
            .1
            .split_once("fn accounting_panel(")
            .unwrap()
            .0;
        assert!(table.contains("TextKey::MemoryCompareReportMetric"));
        assert!(table.contains("TextKey::MemoryComparePssValue"));
        assert!(table.contains("TextKey::MemoryComparePercentage"));
        assert!(table.contains("Some(series_color(index, colors))"));
        assert!(table.contains("analysis::pss_breakdown(series, section)"));
        assert!(table.contains(".overflow_x_scrollbar()"));
        assert!(!table.contains("studio::card(colors)"));
        let (panel, growth) = source
            .split_once("fn accounting_panel(")
            .unwrap()
            .1
            .split_once("fn followup_actions(")
            .unwrap()
            .0
            .split_once("fn growth_panel(")
            .unwrap();
        assert!(panel.contains(".child(pss_share_table(session, section, language, colors))"));
        assert!(!panel.contains("top_growth"));
        assert!(!panel.contains("memory_compare_handoff"));
        assert!(growth.contains("analysis::top_growth(series, section, 5)"));
        assert!(growth.contains("this.memory_compare_handoff(index, Some(metric.clone()), cx)"));
        assert!(growth.contains("device = device.child(followup_actions("));
    }

    #[::core::prelude::v1::test]
    fn growth_has_its_own_tab_and_routes_scenario_editing_to_the_existing_input() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let workspace = source.split_once("fn application_info(").unwrap().0;
        let tabs = workspace
            .split_once("let tabs = div()")
            .unwrap()
            .1
            .split_once("let section_keys:")
            .unwrap()
            .0;
        assert!(tabs.contains("if candidate == MetricSection::Summary {"));
        assert!(tabs.contains("\"memory-compare-growth\""));
        assert!(tabs.contains("controls.tab = ReportTab::Growth"));
        let growth = workspace.split_once("if showing_growth {").unwrap().1;
        assert!(growth.contains("let scenario_value = scenario.read(cx).value()"));
        assert!(growth.contains("TextKey::MemoryCompareGrowthNote"));
        assert!(growth.contains("TextKey::MemoryCompareScenarioRequired"));
        assert!(growth.contains("TextKey::MemoryCompareNoSession"));
        assert!(growth.contains("controls.tab = ReportTab::Capture"));
        assert!(growth.contains("focus.focus(window, cx)"));
        assert!(growth.contains("content.child(growth_panel("));
        assert!(!growth.contains("Input::new"));
        let growth_panel = source
            .split_once("fn growth_panel(")
            .unwrap()
            .1
            .split_once("fn followup_actions(")
            .unwrap()
            .0;
        assert!(growth_panel.contains("let section = MetricSection::Summary"));
        assert!(growth_panel.contains("TextKey::MemoryCompareBaselineAt"));
        assert!(
            growth_panel
                .contains("sample| attempt_label(sample, session.latest_elapsed(), language)")
        );
        assert!(!growth_panel.contains("session.analysis.selection"));
        assert!(!growth_panel.contains("session.analysis.cursor"));
        assert_eq!(
            Language::SimplifiedChinese.text(TextKey::MemoryCompareGrowthAnalysis),
            "增长分析"
        );
    }

    #[::core::prelude::v1::test]
    fn analysis_toolbar_is_shared_outside_scrolling_metric_content_including_detail() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let page = source
            .split_once("studio::page_fill(colors)")
            .unwrap()
            .1
            .split_once("fn application_info(")
            .unwrap()
            .0;
        assert!(page.contains(".when(showing_metrics || showing_growth, |page|"));
        assert_eq!(page.matches("page.child(analysis_controls(").count(), 1);
        assert!(
            page.find(".child(tabs)").unwrap()
                < page.find("page.child(analysis_controls(").unwrap()
        );
        assert!(
            page.find("page.child(analysis_controls(").unwrap()
                < page.find(".child(content)").unwrap()
        );
        assert!(!page.contains("section != MetricSection::Detail"));
        let toolbar = source
            .split_once("fn analysis_controls(")
            .unwrap()
            .1
            .split_once("fn current_session(")
            .unwrap()
            .0;
        assert!(toolbar.contains("\"memory-compare-analysis-toolbar\""));
        assert!(toolbar.contains(".flex_shrink_0()"));
        assert!(!toolbar.contains("studio::card(colors)"));
        for callback in [
            "this.memory_compare_set_baseline(cx)",
            "this.memory_compare_set_mode(mode, cx)",
            "this.memory_compare_set_cursor(target, cx)",
            "this.memory_compare_set_range(target, cx)",
            "this.memory_compare_set_range(None, cx)",
            "this.memory_compare_set_cursor(None, cx)",
            "this.memory_compare.favorites_only = !this.memory_compare.favorites_only",
        ] {
            assert!(
                toolbar.contains(callback),
                "missing shared action: {callback}"
            );
        }
        assert!(toolbar.contains("current_session(this, id)"));
        for label in [
            "MemoryCompareToolbarDisplay",
            "MemoryCompareToolbarCursor",
            "MemoryCompareToolbarRange",
        ] {
            assert!(toolbar.contains(&format!("action_group(TextKey::{label})")));
        }
        assert!(toolbar.contains(".tooltip(language.text(TextKey::MemoryCompareInteractionHint))"));
        assert!(!toolbar.contains(".child(studio::supporting(\n            language.text(TextKey::MemoryCompareInteractionHint)"));
    }

    #[::core::prelude::v1::test]
    fn detail_filter_is_shared_with_favorites_and_preserves_original_source_headings() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let metrics = source
            .split_once("let section_keys: Vec<_> = keys")
            .unwrap()
            .1
            .split_once("if showing_growth {")
            .unwrap()
            .0;
        assert!(metrics.contains("!state.favorites_only || state.favorites.contains(*key)"));
        assert!(metrics.contains("detail::grouped(&section_keys, controls.read(cx).detail_group)"));
        assert!(metrics.contains("TextKey::MemoryCompareDetailNoMatches"));
        assert!(metrics.contains(".when_some(source.name, |panel, name|"));
        assert!(metrics.contains("&source.keys,"));
        let page = source.split_once("studio::page_fill(colors)").unwrap().1;
        assert!(
            page.find("page.child(detail_filters(").unwrap()
                < page.find(".child(content)").unwrap()
        );
        let filters = source
            .split_once("fn detail_filters(")
            .unwrap()
            .1
            .split_once("fn metric_grid(")
            .unwrap()
            .0;
        assert!(filters.contains("TextKey::MemoryCompareDetailAll"));
        assert!(filters.contains("DetailGroup::ALL"));
        assert!(filters.contains("detail::group_for(key) == group"));
        assert!(filters.contains("controls.detail_group = filter"));
        assert!(filters.contains("selected == filter"));
        assert!(!filters.contains("memory_compare_set_"));
    }

    #[::core::prelude::v1::test]
    fn device_names_have_distinct_colors_before_sampling_and_match_session_series() {
        assert_eq!(device_color_index("first", 0, None), 0);
        assert_eq!(device_color_index("second", 1, None), 1);
        let session = Session {
            id: 1,
            started: std::time::Instant::now(),
            stopped_at: Some(Duration::ZERO),
            cancel: aps_platform::CancellationToken::new(),
            series: ["second", "first"]
                .into_iter()
                .map(|serial| {
                    Series::new(super::super::Target {
                        serial: serial.into(),
                        device_name: serial.into(),
                        pid: 42,
                        process_name: "com.example".into(),
                        package_name: "com.example".into(),
                    })
                })
                .collect(),
            analysis: analysis::AnalysisState::default(),
        };
        assert_eq!(device_color_index("first", 0, Some(&session)), 1);
        assert_eq!(device_color_index("second", 1, Some(&session)), 0);
        assert_eq!(device_color_index("unselected", 2, Some(&session)), 4);
        for dark in [false, true] {
            let colors = StudioColors::for_mode_with_accent(dark, rgb(0x0a84ff));
            assert_ne!(series_color(0, &colors), series_color(1, &colors));
            assert_eq!(
                series_color(device_color_index("first", 0, Some(&session)), &colors),
                series_color(1, &colors),
            );
        }
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        assert!(
            source
                .contains("device_color_index(&row.device.serial, index, state.session.as_ref())")
        );
        assert!(source.contains("device_row(row, Some(color),"));
        assert!(source.contains(".text_color(color.unwrap_or(colors.text))"));
    }

    #[::core::prelude::v1::test]
    fn overall_memory_is_always_three_distinct_metrics() {
        assert_eq!(CHARTS_PER_ROW, 3);
        let keys = overall_keys();
        assert_eq!(keys.map(|key| key.measure), ["PSS", "RSS", "Swap PSS"]);
        assert!(
            overall_keys()
                .iter()
                .all(|key| key.section == MetricSection::Summary
                    && key.category == "Total"
                    && key.unit == MetricUnit::Kib)
        );
        for language in [Language::English, Language::SimplifiedChinese] {
            let mut state = super::super::LiveCompareUi::default();
            let (columns, rows) = overall_table_data(&state, language);
            assert_eq!(columns, ["-"]);
            assert_eq!(
                rows.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(),
                ["Total PSS", "Total RSS", "Total Swap PSS"]
            );
            assert!(rows.iter().all(|row| row.1 == ["-"]));
            state.devices = aps_adb::parse_devices(
                "List of devices attached\nleft device model:First\nright device model:Second\n",
            )
            .unwrap()
            .into_iter()
            .map(|device| DeviceRow {
                device,
                processes: Vec::new(),
                selected: None,
                error: None,
            })
            .collect();
            let (columns, rows) = overall_table_data(&state, language);
            assert_eq!(columns, ["First", "Second"]);
            assert!(rows.iter().all(|row| row.1 == ["-", "-"]));
            let mut sampled = table_series("right", "Second (right)");
            sampled.samples.push_back(super::super::TimedSample {
                started: Duration::ZERO,
                elapsed: Duration::from_secs(1),
                metrics: Some(std::collections::BTreeMap::from([
                    (overall_keys()[0].clone(), 0),
                    (overall_keys()[1].clone(), 2_048),
                ])),
                accounting: BTreeSet::new(),
                error: None,
            });
            state.session = Some(Session {
                id: 1,
                started: std::time::Instant::now(),
                stopped_at: Some(Duration::from_secs(1)),
                cancel: aps_platform::CancellationToken::new(),
                series: vec![sampled, table_series("left", "First (left)")],
                analysis: analysis::AnalysisState::default(),
            });
            let (columns, rows) = overall_table_data(&state, language);
            assert_eq!(columns, ["Second", "First"]);
            assert_eq!(rows[0].1, ["0.00 MiB", "-"]);
            assert_eq!(rows[1].1, ["2.00 MiB", "-"]);
            assert_eq!(rows[2].1, ["-", "-"]);
            state.session.as_mut().unwrap().series[0].error = Some("timeout".into());
            assert!(
                overall_table_data(&state, language)
                    .1
                    .iter()
                    .all(|row| row.1 == ["-", "-"])
            );
        }
    }

    fn table_series(serial: &str, label: &str) -> Series {
        Series::new(super::super::Target {
            serial: serial.into(),
            device_name: label.into(),
            pid: 42,
            process_name: "com.example".into(),
            package_name: "com.example".into(),
        })
    }

    #[::core::prelude::v1::test]
    fn model_only_labels_remove_the_bound_serial_without_changing_identity() {
        let series = table_series("serial-one", "T702W (serial-one)");
        assert_eq!(device_name(&series), "T702W");
        assert_eq!(series.target.device_name, "T702W (serial-one)");
        assert_eq!(series.target.serial, "serial-one");
        assert_eq!(device_name(&table_series("serial-two", "T702W")), "T702W");
        assert_eq!(
            device_name(&table_series("serial-three", "serial-three")),
            "serial-three"
        );
        assert_eq!(
            device_name(&table_series("serial-four", "Model (2026) (serial-four)")),
            "Model (2026)"
        );
        assert_eq!(
            device_name(&table_series("serial-five", "Model (other)")),
            "Model (other)"
        );
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        assert!(source.contains("let label = row.device.model().to_owned()"));
        assert!(!source.contains("target.device_name.clone()"));
        assert!(!source.contains("row.device.display_name()"));
    }

    #[::core::prelude::v1::test]
    fn summary_table_preserves_device_order_units_negative_delta_and_failed_attempts() {
        let key = overall_keys()[0].clone();
        let sample = |value: Option<u64>, start, end| super::super::TimedSample {
            started: Duration::from_millis(start),
            elapsed: Duration::from_millis(end),
            metrics: value.map(|value| std::collections::BTreeMap::from([(key.clone(), value)])),
            accounting: BTreeSet::new(),
            error: value.is_none().then(|| "timeout".to_owned()),
        };
        let mut left = table_series("left", "T702W (left)");
        left.baseline = Some(sample(Some(2_048), 100, 200));
        left.samples.push_back(sample(Some(1_024), 1_000, 1_100));
        let mut right = table_series("right", "T702W (right)");
        right.samples.push_back(sample(None, 1_000, 1_100));
        let mut session = Session {
            id: 1,
            started: std::time::Instant::now(),
            stopped_at: Some(Duration::from_secs(2)),
            cancel: aps_platform::CancellationToken::new(),
            series: vec![left, right],
            analysis: analysis::AnalysisState::default(),
        };
        session.analysis.mode = DisplayMode::Delta;
        session.analysis.cursor = Some(Duration::from_millis(1_100));
        for language in [Language::English, Language::SimplifiedChinese] {
            let rows = metric_summary_rows(&session.series, &key, &session, language);
            let unavailable = language.text(TextKey::MemoryCompareUnavailable).to_owned();
            let values = |label| {
                &rows
                    .iter()
                    .find(|row| row.0 == language.text(label))
                    .unwrap()
                    .1
            };
            assert_eq!(rows.len(), 10);
            assert!(rows.iter().all(|row| row.1.len() == 2));
            assert_eq!(
                values(TextKey::MemoryCompareCurrent),
                &["1.00 MiB".to_owned(), unavailable.clone()]
            );
            assert_eq!(
                values(TextKey::MemoryCompareBaseline),
                &["2.00 MiB".to_owned(), unavailable.clone()]
            );
            assert_eq!(
                values(TextKey::MemoryCompareDelta),
                &["-1.00 MiB".to_owned(), unavailable.clone()]
            );
            assert_eq!(
                values(TextKey::MemoryCompareMean),
                &["1.00 MiB".to_owned(), unavailable.clone()]
            );
            assert_eq!(
                values(TextKey::MemoryCompareSampleCoverage),
                &["1 / 1", "0 / 1"]
            );
            assert_eq!(
                values(TextKey::MemoryCompareCursorValue),
                &["-1.00 MiB".to_owned(), unavailable.clone()]
            );
            assert!(values(TextKey::MemoryCompareBaselineInterval)[0].starts_with("0.100-0.200"));
            assert_eq!(
                values(TextKey::MemoryCompareBaselineInterval)[1],
                unavailable
            );
            assert!(
                values(TextKey::MemoryCompareCursorInterval)
                    .iter()
                    .all(|value| value.starts_with("1.000-1.100"))
            );
        }
        session.series[0]
            .samples
            .push_back(sample(None, 1_500, 1_600));
        assert_eq!(
            current_value_label(&session.series[0], &key, Language::English),
            "-"
        );
        let rows = metric_summary_rows(&session.series, &key, &session, Language::English);
        assert_eq!(rows[0].1, ["Unavailable", "Unavailable"]);
        assert_eq!(rows[5].1, ["1.00 MiB", "Unavailable"]);
        assert_eq!(rows[6].1, ["1 / 2", "0 / 1"]);
    }

    #[::core::prelude::v1::test]
    fn all_numeric_summaries_use_named_rows_and_shared_device_columns() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let overall = source
            .split_once("fn overall_table_data(")
            .unwrap()
            .1
            .split_once("fn comparison_heading(")
            .unwrap()
            .0;
        assert_eq!(overall.matches("studio::card(colors)").count(), 1);
        assert!(overall.contains(".child(comparison_table_with_columns("));
        assert!(overall.contains("current_value_label(device, key, language)"));
        assert!(source.contains(".child(overall_values(state, language, colors))"));
        let heading = source
            .split_once("fn comparison_heading(")
            .unwrap()
            .1
            .split_once("fn comparison_row(")
            .unwrap()
            .0;
        assert!(heading.contains("TextKey::MemoryCompareName"));
        assert!(heading.contains("series.iter().map(device_name)"));
        let metric = source
            .split_once("fn metric_card(")
            .unwrap()
            .1
            .split_once("fn paint_rect(")
            .unwrap()
            .0;
        assert!(metric.contains("card.child(comparison_table("));
        assert!(metric.contains("metric_summary_rows(&session.series, key, session, language)"));
        let objects = source
            .split_once("fn objects_table(")
            .unwrap()
            .1
            .split_once("struct ChartPointer")
            .unwrap()
            .0;
        assert!(objects.contains("comparison_heading(&session.series, language, colors)"));
        assert!(objects.contains("metric_summary_rows(&session.series, key, session, language)"));
        assert!(!source.contains("fn metric_summary_lines("));
    }

    #[::core::prelude::v1::test]
    fn table_headers_are_centered_without_changing_numeric_cell_alignment() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let heading = source
            .split_once("fn comparison_heading(")
            .unwrap()
            .1
            .split_once("fn comparison_row(")
            .unwrap()
            .0;
        assert!(heading.contains(".text_center()"));
        assert!(heading.contains(".justify_center()"));
        let row = source
            .split_once("fn comparison_row(")
            .unwrap()
            .1
            .split_once("fn comparison_table(")
            .unwrap()
            .0;
        assert!(row.contains(".text_right()"));
        let pss = source
            .split_once("fn pss_share_table(")
            .unwrap()
            .1
            .split_once("fn accounting_panel(")
            .unwrap()
            .0;
        let (heading, rows) = pss.split_once("for (title, values)").unwrap();
        assert_eq!(heading.matches(".text_center()").count(), 2);
        assert!(heading.contains(".justify_center()"));
        assert!(rows.contains(".text_right()"));
    }

    #[::core::prelude::v1::test]
    fn failed_attempt_labels_keep_the_actual_collection_interval() {
        let sample = super::super::TimedSample {
            started: Duration::from_millis(1_125),
            elapsed: Duration::from_millis(9_250),
            metrics: None,
            accounting: BTreeSet::new(),
            error: Some("timeout".into()),
        };
        let label = attempt_label(&sample, Duration::from_millis(10_500), Language::English);
        assert!(label.contains("1.125–9.250 s"));
        assert!(label.contains("duration 8.125 s"));
        assert!(label.contains("ended 1.250 s ago"));
        let zh = attempt_label(
            &sample,
            Duration::from_millis(10_500),
            Language::SimplifiedChinese,
        );
        assert!(zh.contains("1.125–9.250 秒"));
        assert!(zh.contains("耗时 8.125 秒"));
    }

    #[::core::prelude::v1::test]
    fn observation_help_preserves_clock_metric_and_retest_boundaries() {
        let english = Language::English;
        assert!(
            english
                .text(TextKey::MemoryCompareObservationNote)
                .contains("same device and scenario")
        );
        assert!(
            english
                .text(TextKey::MemoryCompareObservationNote)
                .contains("independent process runs")
        );
        assert!(
            english
                .text(TextKey::MemoryCompareTimingNote)
                .contains("not synchronized device timestamps")
        );
        for metric in ["PSS", "RSS", "Swap PSS", "Heap Alloc", "resource estimates"] {
            assert!(
                english
                    .text(TextKey::MemoryCompareMetricNote)
                    .contains(metric)
            );
        }
        assert!(
            english
                .text(TextKey::MemoryCompareMetricNote)
                .contains("missing fields are not zero")
        );
    }
    #[::core::prelude::v1::test]
    fn signed_values_keep_decreases_zero_and_missing_distinct() {
        assert_eq!(
            value_label(Some(-1024), MetricUnit::Kib, true, Language::English),
            "-1.00 MiB"
        );
        assert_eq!(
            value_label(Some(0), MetricUnit::Kib, true, Language::English),
            "+0.00 MiB"
        );
        assert_eq!(
            value_label(Some(3), MetricUnit::Count, true, Language::English),
            "+3 count"
        );
        assert_eq!(
            value_label(None, MetricUnit::Kib, true, Language::English),
            "Unavailable"
        );
    }
}
