//! Presentation for the session-owned, per-device live memory comparison.

use super::analysis::{self, DisplayMode, PairIssue, TimeRange};
use super::axis::SignedAxisScale;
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

type ProcessList = SearchableVec<ProcessOption>;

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
struct ReportControls {
    chose_section: bool,
    raw_target: Option<usize>,
}

impl ImportWorkspace {
    pub(in crate::import::memory) fn render_memory_live_compare(
        &mut self,
        window: &mut Window,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let archive_controls = super::archive::controls(self, window, colors, cx);
        let language = self.language;
        let state = &self.memory_compare;
        let running = state.running();
        let can_select = state.targets_editable();
        let selected_count = state.selected_targets().len();
        let actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(metrics::PANEL_GAP))
            .child(
                studio::text_button(
                    "memory-compare-refresh",
                    language.text(TextKey::MemoryCompareRefresh),
                    !running && !state.discovering,
                    false,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| this.memory_compare_refresh(cx))),
            )
            .child(
                studio::text_button(
                    "memory-compare-start",
                    language.text(TextKey::MemoryCompareStart),
                    state.can_start() && self.diagnosis_handoff_ready(),
                    true,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| this.memory_compare_start(cx))),
            )
            .child(
                studio::text_button(
                    "memory-compare-stop",
                    language.text(TextKey::MemoryCompareStop),
                    running,
                    false,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| this.memory_compare_stop(cx))),
            )
            .child(
                studio::text_button(
                    "memory-compare-export-html",
                    language.text(TextKey::MemoryCompareExportHtml),
                    self.memory_compare_export_ready(),
                    false,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| this.memory_compare_export_html(cx))),
            )
            .child(
                studio::supporting(language.text(TextKey::MemoryCompareIntro), colors)
                    .flex_1()
                    .min_w(px(240.)),
            );
        let mut content = div()
            .id(("memory-compare-content", state.section as usize))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(metrics::CARD_GAP))
            .child(archive_controls)
            .children(
                [
                    TextKey::MemoryCompareObservationNote,
                    TextKey::MemoryCompareTimingNote,
                    TextKey::MemoryCompareMetricNote,
                ]
                .map(|key| studio::supporting(language.text(key), colors).flex_shrink_0()),
            );
        if let Some(error) = &state.discovery_error {
            content = content.child(studio::card(colors).flex_shrink_0().child(error_text(
                language.format(TextKey::MemoryCompareRefreshFailed, &[("error", error)]),
                colors,
            )));
        } else if state.devices.is_empty() {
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
        if !state.devices.is_empty() {
            let mut devices = studio::card(colors).flex_shrink_0();
            if !running {
                devices = devices.child(studio::supporting(
                    language.text(TextKey::MemoryCompareChooseTargets),
                    colors,
                ));
            }
            let mut targets = div()
                .id("memory-compare-targets")
                .w_full()
                .flex()
                .items_start()
                .gap(px(metrics::PANEL_GAP))
                .overflow_x_scrollbar();
            for row in &state.devices {
                let color = state
                    .session
                    .as_ref()
                    .and_then(|session| {
                        session.series.iter().position(|series| {
                            series.target.serial == row.device.serial
                                && Some(series.target.pid) == row.selected
                        })
                    })
                    .map(|index| series_color(index, colors));
                targets = targets.child(
                    device_row(row, color, can_select, language, colors, window, cx)
                        .flex_1()
                        .min_w(px(300.)),
                );
            }
            content = content.child(devices.child(targets));
        }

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
        let section = if !controls.read(cx).chose_section
            && state.section == MetricSection::Summary
            && !keys.iter().any(|key| key.section == MetricSection::Summary)
        {
            keys.iter().next().map_or(state.section, |key| key.section)
        } else {
            state.section
        };

        if let Some(session) = &state.session {
            content = content.child(
                studio::card(colors)
                    .flex_shrink_0()
                    .child(studio::section_title(
                        language.text(if running {
                            TextKey::MemoryCompareRunning
                        } else {
                            TextKey::MemoryCompareStopped
                        }),
                        colors,
                    ))
                    .child(studio::supporting(
                        language.format(
                            TextKey::MemoryCompareElapsed,
                            &[
                                ("time", &elapsed_number(elapsed)),
                                ("window", &HISTORY_WINDOW.as_secs()),
                            ],
                        ),
                        colors,
                    )),
            );
            for (index, series) in session.series.iter().enumerate() {
                content = content.child(series_card(
                    session.id, elapsed, index, series, &controls, language, colors, cx,
                ));
                let id = session.id;
                content = content.child(
                    studio::compact_text_button(
                        ("memory-live-diagnosis", index),
                        language.text(TextKey::MemoryCompareEnterDiagnosis),
                        !state.archive.busy
                            && series.identity.is_some()
                            && !series.ended
                            && self.diagnosis_handoff_ready(),
                        false,
                        colors,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if current_session(this, id) {
                            this.memory_compare_handoff(index, None, cx);
                        }
                    })),
                );
            }
        }
        let tabs = div()
            .flex_shrink_0()
            .flex()
            .flex_wrap()
            .gap(px(metrics::CARD_GAP))
            .children(
                SECTIONS
                    .into_iter()
                    .enumerate()
                    .map(|(index, (candidate, key))| {
                        let controls = controls.clone();
                        studio::tab_button(
                            ("memory-compare-section", index),
                            language.text(key),
                            section == candidate,
                            colors,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            controls.update(cx, |controls, _| controls.chose_section = true);
                            this.memory_compare.section = candidate;
                            cx.notify();
                        }))
                    }),
            );
        let section_keys: Vec<_> = keys
            .into_iter()
            .filter(|key| key.section == section)
            .filter(|key| !state.favorites_only || state.favorites.contains(*key))
            .collect();
        if let Some(error) = &state.favorites_error {
            content = content.child(error_text(error.clone(), colors));
        }
        if let Some(session) = &state.session {
            content = content.child(analysis_controls(
                session,
                state.favorites_only,
                language,
                colors,
                cx,
            ));
            if matches!(section, MetricSection::Summary | MetricSection::Detail) {
                content = content.child(accounting_panel(
                    session,
                    section,
                    !state.archive.busy,
                    language,
                    colors,
                    cx,
                ));
            }
            if section_keys.is_empty() {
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
            } else {
                for row_keys in section_keys.chunks(CHARTS_PER_ROW) {
                    let mut row = div()
                        .w_full()
                        .flex()
                        .flex_shrink_0()
                        .gap(px(metrics::CARD_GAP));
                    for key in row_keys {
                        row = row.child(
                            metric_card(
                                key,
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
                            )
                            .flex_1()
                            .min_w_0(),
                        );
                    }
                    for _ in row_keys.len()..CHARTS_PER_ROW {
                        row = row.child(div().flex_1().min_w_0());
                    }
                    content = content.child(row);
                }
            }
        }
        studio::page_fill(colors)
            .child(actions)
            .when_some(state.session.as_ref(), |page, session| {
                page.child(overall_values(&session.series, language, colors))
            })
            .when(!running, |page| {
                page.child(studio::supporting(
                    language.format(
                        TextKey::MemoryCompareSelectedDevices,
                        &[("count", &selected_count)],
                    ),
                    colors,
                ))
            })
            .child(tabs)
            .child(content)
            .into_any_element()
    }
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
    let label = row.device.display_name();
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
        .flex_wrap()
        .items_center()
        .gap(px(metrics::PANEL_GAP))
        .child(label_swatch(label, color, colors))
        .child(div().min_w(px(200.)).max_w(px(420.)).flex_1().child(picker));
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
    controls: &Entity<ReportControls>,
    language: Language,
    colors: &StudioColors,
    cx: &mut Context<ImportWorkspace>,
) -> Div {
    let expanded = controls.read(cx).raw_target == Some(index);
    let raw = series
        .latest_raw
        .as_deref()
        .filter(|_| series.error.is_none());
    let color = series_color(index, colors);
    let series_label = label_swatch(series.target.device_name.clone(), Some(color), colors).child(
        studio::supporting(
            process_label(&series.target.process_name, series.target.pid, language),
            colors,
        ),
    );
    let controls = controls.clone();
    let actions = div()
        .flex()
        .flex_wrap()
        .gap(px(metrics::PANEL_GAP))
        .child(
            studio::compact_text_button(
                ("memory-compare-show-dump", index),
                language.text(if expanded {
                    TextKey::MemoryCompareHideDump
                } else {
                    TextKey::MemoryCompareShowDump
                }),
                raw.is_some() || expanded,
                false,
                colors,
            )
            .on_click(move |_, _, cx| {
                controls.update(cx, |controls, cx| {
                    controls.raw_target = if controls.raw_target == Some(index) {
                        None
                    } else {
                        Some(index)
                    };
                    cx.notify();
                })
            }),
        )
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
        );
    let card = studio::card(colors)
        .flex_shrink_0()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(metrics::PANEL_GAP))
                .child(series_label)
                .child(actions),
        )
        .child(studio::supporting(identity_label(series, language), colors))
        .child(studio::supporting(
            series.samples.back().map_or_else(
                || language.text(TextKey::MemoryCompareWaiting).to_owned(),
                |sample| attempt_label(sample, elapsed, language),
            ),
            colors,
        ))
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
    card.when(expanded, |card| {
        card.child(studio::supporting(
            language.text(TextKey::MemoryCompareRawPreview),
            colors,
        ))
        .child(match raw {
            Some(raw) => {
                let mut end = raw.len().min(RAW_PREVIEW_BYTES);
                while !raw.is_char_boundary(end) {
                    end -= 1;
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(px(metrics::CARD_GAP))
                    .child(
                        div()
                            .id(("memory-compare-raw", index))
                            .max_h(px(200.))
                            .overflow_y_scroll()
                            .p(px(metrics::COMPACT_PADDING))
                            .bg(colors.field)
                            .font_family("monospace")
                            .text_size(px(studio::FONT_SUPPORTING))
                            .child(raw[..end].to_owned()),
                    )
                    .when(end < raw.len(), |preview| {
                        preview.child(studio::supporting(
                            language.text(TextKey::MemoryCompareRawLimited),
                            colors,
                        ))
                    })
            }
            None => studio::supporting(language.text(TextKey::MemoryCompareUnavailable), colors),
        })
    })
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
        || language.text(TextKey::MemoryCompareUnavailable).to_owned(),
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

fn overall_values(series: &[Series], language: Language, colors: &StudioColors) -> Div {
    div()
        .w_full()
        .flex()
        .flex_shrink_0()
        .gap(px(metrics::CARD_GAP))
        .children(overall_keys().iter().map(|key| {
            studio::card(colors)
                .flex_1()
                .min_w_0()
                .child(studio::section_title(
                    format!("Total {}", key.measure),
                    colors,
                ))
                .children(series.iter().enumerate().map(|(index, device)| {
                    let color = series_color(index, colors);
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(metrics::CARD_GAP))
                        .child(label_swatch(
                            device.target.device_name.clone(),
                            Some(color),
                            colors,
                        ))
                        .child(studio::dense_label(
                            current_value_label(device, key, language),
                            color,
                        ))
                }))
        }))
}

fn analysis_controls(
    session: &Session,
    favorites_only: bool,
    language: Language,
    colors: &StudioColors,
    cx: &mut Context<ImportWorkspace>,
) -> Div {
    let id = session.id;
    let range = session.display_range(session.latest_elapsed());
    let window = analysis::window(session.latest_elapsed());
    let mut actions = div().flex().flex_wrap().gap(px(metrics::PANEL_GAP));
    actions = actions.child(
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
        actions = actions.child(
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
    actions = actions.child(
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
        actions = actions.child(
            studio::compact_text_button(
                ("memory-compare-step-cursor", index as usize),
                language.text(label),
                target.is_some(),
                false,
                colors,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if current_session(this, id) {
                    this.memory_compare_set_cursor(target, cx);
                }
            })),
        );
    }
    for (index, start, label) in [
        (0, true, TextKey::MemoryCompareRangeStart),
        (1, false, TextKey::MemoryCompareRangeEnd),
    ] {
        let target = session
            .analysis
            .cursor
            .map(|cursor| interval_at_cursor(range, cursor, start));
        actions = actions.child(
            studio::compact_text_button(
                ("memory-compare-interval-endpoint", index as usize),
                language.text(label),
                target.is_some(),
                false,
                colors,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if current_session(this, id) {
                    this.memory_compare_set_range(target, cx);
                }
            })),
        );
    }
    actions = actions
        .child(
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
        )
        .child(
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
    let mut panel = studio::card(colors)
        .flex_shrink_0()
        .child(actions)
        .child(studio::supporting(
            language.format(
                TextKey::MemoryCompareSelectedRange,
                &[
                    ("start", &elapsed_number(range.start)),
                    ("end", &elapsed_number(range.end)),
                ],
            ),
            colors,
        ))
        .child(studio::supporting(
            language.text(TextKey::MemoryCompareInteractionHint),
            colors,
        ));
    if let Some(time) = session.analysis.cursor {
        panel = panel.child(studio::supporting(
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
        panel = panel.child(studio::supporting(
            language.text(TextKey::MemoryCompareDeltaNeedsBaseline),
            colors,
        ));
    }
    panel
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

fn metric_summary_lines(
    series: &Series,
    key: &MetricKey,
    session: &Session,
    language: Language,
    colors: &StudioColors,
) -> Div {
    let stats =
        analysis::metric_summary(series, key, session.display_range(session.latest_elapsed()));
    let mut lines = div().flex().flex_col().gap(px(2.));
    for (label, value, signed) in [
        (
            TextKey::MemoryCompareCurrent,
            stats.current.map(i128::from),
            false,
        ),
        (
            TextKey::MemoryCompareBaseline,
            stats.baseline.map(i128::from),
            false,
        ),
        (TextKey::MemoryCompareDelta, stats.delta, true),
        (
            TextKey::MemoryComparePeak,
            stats.peak.map(i128::from),
            false,
        ),
        (
            TextKey::MemoryCompareMinimum,
            stats.minimum.map(i128::from),
            false,
        ),
    ] {
        lines = lines.child(studio::supporting(
            format!(
                "{}: {}",
                language.text(label),
                value_label(value, key.unit, signed, language)
            ),
            colors,
        ));
    }
    let mean = stats.mean.map_or_else(
        || language.text(TextKey::MemoryCompareUnavailable).to_owned(),
        |mean| {
            let value = if key.unit == MetricUnit::Kib {
                mean / 1024.0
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
    );
    lines = lines
        .child(studio::supporting(
            format!("{}: {mean}", language.text(TextKey::MemoryCompareMean)),
            colors,
        ))
        .child(studio::supporting(
            language.format(
                TextKey::MemoryCompareObservedAttempts,
                &[("observed", &stats.observed), ("attempts", &stats.attempts)],
            ),
            colors,
        ));
    if let Some(baseline) = &series.baseline {
        lines = lines.child(studio::supporting(
            language.format(
                TextKey::MemoryCompareBaselineAt,
                &[
                    ("start", &elapsed_number(baseline.started)),
                    ("end", &elapsed_number(baseline.elapsed)),
                ],
            ),
            colors,
        ));
    }
    if let Some(time) = session.analysis.cursor {
        let text = analysis::point_at(series, time).map_or_else(
            || language.text(TextKey::MemoryCompareUnavailable).to_owned(),
            |point| {
                language.format(
                    TextKey::MemoryCompareCursorObservation,
                    &[
                        (
                            "value",
                            &value_label(
                                analysis::metric_value(series, key, point, session.analysis.mode),
                                key.unit,
                                session.analysis.mode == DisplayMode::Delta,
                                language,
                            ),
                        ),
                        ("start", &format!("{:.3}", point.started.as_secs_f64())),
                        ("end", &format!("{:.3}", point.elapsed.as_secs_f64())),
                    ],
                )
            },
        );
        lines = lines.child(studio::supporting(text, colors));
    }
    lines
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
                        ("left", &first.target.device_name),
                        ("right", &other.target.device_name),
                        ("value", &value),
                    ],
                ),
                colors,
            ));
        }
    }
    lines
}

fn accounting_panel(
    session: &Session,
    section: MetricSection,
    ready: bool,
    language: Language,
    colors: &StudioColors,
    cx: &mut Context<ImportWorkspace>,
) -> Div {
    let series = &session.series;
    let mut panel = studio::card(colors)
        .flex_shrink_0()
        .child(studio::section_title(
            language.text(TextKey::MemoryCompareShare),
            colors,
        ))
        .child(studio::supporting(
            language.text(TextKey::MemoryCompareAccountingNote),
            colors,
        ));
    for (index, series) in series.iter().enumerate() {
        let mut device = div().flex().flex_col().gap(px(2.)).child(label_swatch(
            series.target.device_name.clone(),
            Some(series_color(index, colors)),
            colors,
        ));
        if let Some(breakdown) = analysis::pss_breakdown(series, section) {
            device = device.child(studio::supporting(
                format!(
                    "{}: {}",
                    language.text(TextKey::MemoryCompareTotalPss),
                    value_label(
                        Some(breakdown.total.into()),
                        MetricUnit::Kib,
                        false,
                        language
                    )
                ),
                colors,
            ));
            for row in breakdown.rows {
                let percent = row.percent.map_or_else(
                    || language.text(TextKey::MemoryCompareUnavailable).to_owned(),
                    |percent| format!("{percent:.2}%"),
                );
                device = device.child(studio::supporting(
                    format!(
                        "{}: {} · {percent}",
                        row.key.category,
                        value_label(Some(row.value.into()), MetricUnit::Kib, false, language)
                    ),
                    colors,
                ));
            }
            device = device.child(studio::supporting(
                format!(
                    "{}: {}",
                    language.text(TextKey::MemoryCompareAccountingDifference),
                    value_label(Some(breakdown.difference), MetricUnit::Kib, true, language)
                ),
                colors,
            ));
        } else {
            device = device.child(studio::supporting(
                language.text(TextKey::MemoryCompareUnavailable),
                colors,
            ));
        }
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
    const FIELD_WIDTH: f32 = 260.;
    const DEVICE_WIDTH: f32 = 320.;
    let width = FIELD_WIDTH + DEVICE_WIDTH * session.series.len() as f32;
    let mut heading = div().w(px(width)).flex().bg(colors.toolbar).child(
        div()
            .w(px(FIELD_WIDTH))
            .flex_shrink_0()
            .p_2()
            .child(language.text(TextKey::MemoryCompareObjects)),
    );
    for (index, device) in session.series.iter().enumerate() {
        heading = heading.child(
            div()
                .w(px(DEVICE_WIDTH))
                .flex_shrink_0()
                .min_w_0()
                .p_2()
                .border_l_1()
                .border_color(colors.border)
                .child(label_swatch(
                    device.target.device_name.clone(),
                    Some(series_color(index, colors)),
                    colors,
                )),
        );
    }
    let mut table = div().min_w(px(width)).flex().flex_col().child(heading);
    for key in keys {
        let mut row = div()
            .w(px(width))
            .flex()
            .border_t_1()
            .border_color(colors.border)
            .child(
                div()
                    .w(px(FIELD_WIDTH))
                    .flex_shrink_0()
                    .min_w_0()
                    .p_2()
                    .child(format!("{} · {}", key.category, key.measure))
                    .child(favorite_button(
                        key,
                        session.id,
                        favorites.contains(*key),
                        language,
                        colors,
                        cx,
                    )),
            );
        for device in &session.series {
            row = row.child(
                div()
                    .w(px(DEVICE_WIDTH))
                    .flex_shrink_0()
                    .min_w_0()
                    .p_2()
                    .border_l_1()
                    .border_color(colors.border)
                    .child(metric_summary_lines(device, key, session, language, colors)),
            );
        }
        table = table
            .child(row)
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

fn pointer_at(state: &ChartPointer, position: Point<Pixels>, range: TimeRange) -> Option<Duration> {
    let bounds = state.bounds?;
    pointer_time(
        f32::from(position.x),
        f32::from(bounds.origin.x + px(3.)),
        f32::from(bounds.size.width - px(6.)),
        range,
    )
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
        .h(px(104.))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .justify_between()
        .children(ticks.into_iter().map(|(_, label)| {
            div()
                .w_full()
                .h(px(16.))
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
            let width = bounds.size.width - px(6.);
            let height = bounds.size.height - px(16.);
            if width <= px(0.) || height <= px(0.) {
                return;
            }
            let origin = point(bounds.origin.x + px(3.), bounds.origin.y + px(8.));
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
                let mut line = PathBuilder::stroke(px(1.5));
                let mut previous = false;
                for (index, (x, value)) in trace.iter().enumerate() {
                    let Some(value) = value else {
                        previous = false;
                        continue;
                    };
                    let location = point(
                        origin.x + width * *x,
                        origin.y + height * (1. - scale.fraction(*value)),
                    );
                    if previous {
                        line.line_to(location);
                    } else {
                        line.move_to(location);
                        if !trace.get(index + 1).is_some_and(|(_, next)| next.is_some()) {
                            paint_rect(
                                point(location.x - px(2.), location.y - px(2.)),
                                size(px(4.), px(4.)),
                                px(2.),
                                *color,
                                window,
                            );
                        }
                    }
                    previous = true;
                }
                if let Ok(path) = line.build() {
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
        .h(px(104.))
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
    let mut card = studio::card(colors).flex_shrink_0().child(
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
    for (index, series) in session.series.iter().enumerate() {
        card = card
            .child(label_swatch(
                series.target.device_name.clone(),
                Some(series_color(index, colors)),
                colors,
            ))
            .child(metric_summary_lines(series, key, session, language, colors));
    }
    card.child(pair_lines(session, key, language, colors))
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
                .pl(px(gutter + 3.))
                .pr(px(3.))
                .flex()
                .justify_between()
                .children(
                    [start, start + end.saturating_sub(start) / 2, end]
                        .into_iter()
                        .map(|time| {
                            studio::supporting(
                                language.format(
                                    TextKey::MemoryCompareAxisTime,
                                    &[("time", &elapsed_number(time))],
                                ),
                                colors,
                            )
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
    fn device_process_selectors_share_a_horizontal_equal_width_row() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let targets = source
            .split_once("let mut targets = div()")
            .unwrap()
            .1
            .split_once("content = content.child(devices.child(targets))")
            .unwrap()
            .0;
        assert!(targets.contains(".overflow_x_scrollbar()"));
        assert!(!targets.contains(".flex_col()"));
        assert!(!targets.contains(".flex_wrap()"));
        assert!(targets.contains("targets = targets.child("));
        assert!(targets.contains(".flex_1()"));
        assert!(targets.contains(".min_w(px(300.))"));
        assert!(
            targets.contains("device_row(row, color, can_select, language, colors, window, cx)")
        );
    }

    #[::core::prelude::v1::test]
    fn introduction_follows_buttons_in_the_same_wrapping_row() {
        let source = include_str!("view.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let actions = source
            .split_once("let actions = div()")
            .unwrap()
            .1
            .split_once("let mut content = div()")
            .unwrap()
            .0;
        assert!(actions.contains(".flex_wrap()"));
        assert!(actions.contains(".items_center()"));
        assert!(
            actions.find("\"memory-compare-export-html\"").unwrap()
                < actions.find("TextKey::MemoryCompareIntro").unwrap()
        );
        assert_eq!(source.matches("TextKey::MemoryCompareIntro").count(), 1);
        assert!(!source.contains("TextKey::MemoryCompareView"));
        assert!(source.contains(".child(actions)"));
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
            "-1.00 M"
        );
        assert_eq!(
            value_label(Some(0), MetricUnit::Kib, true, Language::English),
            "+0.00 M"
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
