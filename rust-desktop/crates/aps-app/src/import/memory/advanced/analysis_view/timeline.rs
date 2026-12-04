use super::*;
use gpui_kit::component::IconName;
use std::ops::Range;

const EVENTS_PER_PAGE: usize = 8;
const LABEL_WIDTH: f32 = 164.;
const STATUS_WIDTH: f32 = 172.;
const TRACK_HEIGHT: f32 = 50.;

#[derive(Clone)]
struct TimelineItem {
    start: i64,
    end: i64,
    label: String,
    value: String,
    weight: Option<u64>,
}

fn track_key(kind: Option<ImpactKind>) -> TextKey {
    match kind {
        None => TextKey::MemoryAnalysisSnapshots,
        Some(ImpactKind::GarbageCollection) => TextKey::MemoryAnalysisGc,
        Some(ImpactKind::MainRunning) => TextKey::MemoryAnalysisRunning,
        Some(ImpactKind::Runnable) => TextKey::MemoryAnalysisRunnable,
        Some(ImpactKind::ActualFrame) => TextKey::MemoryAnalysisFrames,
        _ => unreachable!("Only allocation timeline signals are selectable"),
    }
}

fn track_color(kind: Option<ImpactKind>, colors: &studio::StudioColors) -> Rgba {
    match kind {
        None => colors.accent,
        Some(ImpactKind::GarbageCollection) => colors.warning,
        Some(ImpactKind::MainRunning) => colors.success,
        Some(ImpactKind::Runnable) => colors.error,
        _ => colors.info,
    }
}

fn coverage_key(coverage: ImpactCoverage) -> Option<TextKey> {
    match coverage {
        ImpactCoverage::Unavailable => Some(TextKey::MemoryAnalysisMissing),
        ImpactCoverage::NoEventsInWindow => Some(TextKey::MemoryAnalysisNone),
        ImpactCoverage::Truncated | ImpactCoverage::Incomplete => {
            Some(TextKey::MemoryAnalysisClipped)
        }
        ImpactCoverage::Observed => None,
    }
}

fn timeline_items(
    data: &HeapDataset,
    report: &MemoryImpactReport,
    kind: Option<ImpactKind>,
    lang: Language,
) -> Vec<TimelineItem> {
    if let Some(kind) = kind {
        return report
            .signals
            .iter()
            .find(|signal| signal.kind == kind)
            .into_iter()
            .flat_map(|signal| &signal.events)
            .map(|event| TimelineItem {
                start: event.start_ns,
                end: event.end_ns,
                label: event.label.clone().unwrap_or_else(|| "-".into()),
                value: String::new(),
                weight: None,
            })
            .collect();
    }
    data.analysis
        .as_ref()
        .ok()
        .into_iter()
        .flat_map(|analysis| &analysis.snapshots)
        .filter(|snapshot| {
            snapshot.upid == report.upid
                && snapshot.ts >= report.start_ns
                && snapshot.ts < report.end_ns
        })
        .map(|snapshot| TimelineItem {
            start: snapshot.ts,
            end: snapshot.ts,
            label: snapshot.heap.clone().unwrap_or_else(|| "-".into()),
            value: lang.format(
                TextKey::MemoryAnalysisTimelineSnapshotValue,
                &[
                    ("allocated", &bytes(snapshot.metrics.allocated_bytes)),
                    (
                        "net",
                        &super::super::callstack::allocation_bytes(snapshot.metrics.net_bytes),
                    ),
                ],
            ),
            weight: Some(snapshot.metrics.allocated_bytes),
        })
        .collect()
}

fn timeline_grid(colors: studio::StudioColors) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for tick in 0..=4 {
                let x = bounds.origin.x + (bounds.size.width - px(1.)) * (tick as f32 / 4.);
                window.paint_quad(fill(
                    Bounds::new(point(x, bounds.origin.y), size(px(1.), bounds.size.height)),
                    colors.border,
                ));
            }
        },
    )
    .absolute()
    .inset_0()
}

fn detail_cell(
    value: impl Into<SharedString>,
    width: Option<f32>,
    colors: &studio::StudioColors,
) -> Div {
    let cell = div()
        .min_w_0()
        .text_size(px(studio::FONT_SUPPORTING))
        .text_color(colors.text)
        .whitespace_nowrap()
        .text_ellipsis()
        .child(studio::selectable(value));
    if let Some(width) = width {
        cell.w(px(width)).flex_shrink_0()
    } else {
        cell.flex_1()
    }
}

impl ImportWorkspace {
    fn select_timeline_item(
        &mut self,
        kind: Option<ImpactKind>,
        item: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let ui = &mut self.memory_advanced.analysis_ui;
        ui.timeline_lane = kind;
        ui.timeline_event = item;
        ui.timeline_page = item.map_or(0, |index| index / EVENTS_PER_PAGE);
        cx.notify();
    }

    pub(super) fn allocation_timeline(
        &self,
        data: &HeapDataset,
        colors: &studio::StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lang = self.language;
        let ui = &self.memory_advanced.analysis_ui;
        let mut page = div()
            .id("allocation-impact-timeline")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_y_scrollbar()
            .flex()
            .flex_col();
        let report = match &ui.timeline {
            _ if ui.loading => {
                return page
                    .child(
                        studio::supporting(lang.text(TextKey::MemoryAnalysisLoading), colors).p_3(),
                    )
                    .into_any_element();
            }
            Some(Ok(report)) => report,
            Some(Err(error)) => {
                return page
                    .child(
                        studio::supporting(error.clone(), colors)
                            .p_3()
                            .text_color(colors.error),
                    )
                    .into_any_element();
            }
            None => {
                return page
                    .child(
                        studio::supporting(lang.text(TextKey::MemoryAnalysisProcess), colors).p_3(),
                    )
                    .into_any_element();
            }
        };
        let duration = relative_ms(report.end_ns, report.start_ns);
        page = page.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2()
                .py_2()
                .child(studio::section_title(
                    lang.text(TextKey::MemoryAnalysisTimelineTitle),
                    colors,
                ))
                .child(studio::supporting(
                    lang.format(
                        TextKey::MemoryAnalysisTimelineScope,
                        &[("upid", &report.upid), ("duration", &duration)],
                    ),
                    colors,
                )),
        );

        let mut ruler = div()
            .h(px(38.))
            .flex()
            .items_center()
            .bg(colors.section_background)
            .border_b_1()
            .border_color(colors.border)
            .child(
                div()
                    .w(px(LABEL_WIDTH))
                    .flex_shrink_0()
                    .px_2()
                    .child(studio::supporting(
                        lang.text(TextKey::MemoryAnalysisTimelineAxis),
                        colors,
                    )),
            );
        let mut ticks = div().flex_1().min_w_0().relative().h_full();
        for tick in 0..=4 {
            let value = (report.end_ns as i128 - report.start_ns as i128) * tick / 4;
            let label = format!("{:.2}", value as f64 / 1e6);
            let mut mark = div()
                .absolute()
                .top(px(10.))
                .text_size(px(studio::FONT_SUPPORTING))
                .text_color(colors.secondary_text)
                .child(label);
            mark = if tick == 4 {
                mark.right(px(4.))
            } else {
                mark.left(relative(tick as f32 / 4.))
            };
            ticks = ticks.child(mark);
        }
        ruler = ruler
            .child(ticks)
            .child(div().w(px(STATUS_WIDTH)).flex_shrink_0());
        let mut tracks = div()
            .min_w(px(760.))
            .w_full()
            .flex()
            .flex_col()
            .child(ruler);
        for kind in [
            None,
            Some(ImpactKind::GarbageCollection),
            Some(ImpactKind::MainRunning),
            Some(ImpactKind::Runnable),
            Some(ImpactKind::ActualFrame),
        ] {
            let color = track_color(kind, colors);
            let selected = ui.timeline_lane == kind;
            let items = timeline_items(data, report, kind, lang);
            let coverage = kind
                .and_then(|kind| report.signals.iter().find(|signal| signal.kind == kind))
                .map(|signal| signal.coverage);
            let warning = coverage.and_then(coverage_key).or_else(|| {
                (kind.is_none()
                    && data
                        .analysis
                        .as_ref()
                        .is_ok_and(|analysis| analysis.snapshots_incomplete))
                .then_some(TextKey::MemoryAnalysisDumpLimit)
            });
            let status = warning
                .map(|key| match key {
                    TextKey::MemoryAnalysisMissing => TextKey::MemoryAnalysisTimelineStatusMissing,
                    TextKey::MemoryAnalysisNone => TextKey::MemoryAnalysisTimelineStatusEmpty,
                    _ => TextKey::MemoryAnalysisTimelineStatusIncomplete,
                })
                .map_or_else(
                    || {
                        lang.format(
                            TextKey::MemoryAnalysisTimelineCount,
                            &[("count", &items.len())],
                        )
                    },
                    |key| lang.text(key).to_owned(),
                );
            let row_kind = kind.map_or(0, |kind| kind as usize + 1);
            let row_label = lang.text(track_key(kind));
            let label = Button::new(("impact-track-label", row_kind))
                .ghost()
                .p_0()
                .h_full()
                .rounded(px(0.))
                .w(px(LABEL_WIDTH))
                .flex_shrink_0()
                .bg(if selected {
                    colors.selected_row
                } else {
                    colors.panel
                })
                .accessibility_label(row_label)
                .tooltip(row_label)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .w_full()
                        .child(div().w(px(3.)).h(px(20.)).bg(color).flex_shrink_0())
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_left()
                                .text_ellipsis()
                                .text_size(px(studio::FONT_SUPPORTING))
                                .text_color(if selected { colors.accent } else { colors.text })
                                .child(row_label),
                        ),
                )
                .on_click(
                    cx.listener(move |this, _, _, cx| this.select_timeline_item(kind, None, cx)),
                );
            let mut lane = div()
                .id(("impact-track", row_kind))
                .h(px(TRACK_HEIGHT))
                .flex()
                .border_b_1()
                .border_color(colors.border)
                .flex_shrink_0()
                .bg(if selected {
                    colors.selected_row
                } else {
                    colors.panel
                })
                .child(label);
            let background = if selected {
                colors.selected_row
            } else {
                colors.panel
            };
            let source = items.clone();
            let current_event = if selected { ui.timeline_event } else { None };
            let start = report.start_ns;
            let end = report.end_ns;
            let entity = cx.entity();
            let colors = *colors;
            let plot = container_query(move |size, _, _| {
                let width = f32::from(size.width).max(1.);
                let mut plot = div()
                    .relative()
                    .w_full()
                    .h(px(TRACK_HEIGHT - 1.))
                    .bg(background)
                    .overflow_hidden()
                    .child(timeline_grid(colors));
                let max = source
                    .iter()
                    .filter_map(|item| item.weight)
                    .max()
                    .unwrap_or(1)
                    .max(1);
                if source.is_empty() {
                    return plot
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(studio::supporting(
                                    lang.text(TextKey::MemoryAnalysisTimelineEmpty),
                                    &colors,
                                )),
                        )
                        .into_any_element();
                }
                for (index, item) in source.iter().enumerate() {
                    let Some((left, fraction)) = event_geometry(start, end, item.start, item.end)
                    else {
                        continue;
                    };
                    let x = (left * width).min((width - 3.).max(0.));
                    let marker_width = if item.weight.is_some() {
                        5.
                    } else {
                        (fraction * width).max(3.)
                    }
                    .min(width - x);
                    let height = item.weight.map_or(18., |weight| {
                        (weight as f64 / max as f64 * 30.).max(3.) as f32
                    });
                    let top = if item.weight.is_some() {
                        39. - height
                    } else {
                        15.
                    };
                    let tooltip = format!(
                        "{} ms · {} ms\n{}{}",
                        relative_ms(item.start, start),
                        relative_ms(item.end, item.start),
                        item.label,
                        if item.value.is_empty() {
                            String::new()
                        } else {
                            format!("\n{}", item.value)
                        }
                    );
                    let entity = entity.clone();
                    plot = plot.child(
                        Button::new(("impact-marker", index))
                            .ghost()
                            .absolute()
                            .left(px(x))
                            .top(px(top))
                            .w(px(marker_width))
                            .h(px(height))
                            .p_0()
                            .min_w(px(1.))
                            .rounded(px(2.))
                            .bg(color)
                            .border_1()
                            .border_color(if current_event == Some(index) {
                                colors.text
                            } else {
                                color
                            })
                            .accessibility_label(tooltip.clone())
                            .tooltip(tooltip)
                            .on_click(move |_, _, cx| {
                                entity.update(cx, |this, cx| {
                                    this.select_timeline_item(kind, Some(index), cx)
                                });
                            }),
                    );
                }
                plot.into_any_element()
            });
            lane = lane
                .child(div().flex_1().min_w_0().h_full().child(plot))
                .child(
                    div()
                        .w(px(STATUS_WIDTH))
                        .h_full()
                        .flex_shrink_0()
                        .px_2()
                        .flex()
                        .items_center()
                        .child(studio::supporting(status, &colors).text_color(
                            if warning.is_some() {
                                colors.warning
                            } else {
                                colors.secondary_text
                            },
                        )),
                );
            tracks = tracks.child(lane);
        }
        page = page.child(
            div()
                .id("impact-tracks-scroll")
                .flex_shrink_0()
                .overflow_x_scrollbar()
                .child(tracks),
        );
        page = page.child(
            studio::supporting(lang.text(TextKey::MemoryAnalysisClock), colors)
                .px_2()
                .py_2(),
        );
        page.child(self.timeline_details(data, report, colors, cx))
            .into_any_element()
    }

    fn timeline_details(
        &self,
        data: &HeapDataset,
        report: &MemoryImpactReport,
        colors: &studio::StudioColors,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = self.language;
        let ui = &self.memory_advanced.analysis_ui;
        let kind = ui.timeline_lane;
        let items = timeline_items(data, report, kind, lang);
        let range = detail_range(items.len(), ui.timeline_page);
        let mut header = div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(34.))
            .px_2()
            .border_t_1()
            .border_color(colors.border)
            .child(div().w(px(3.)).h(px(15.)).bg(track_color(kind, colors)))
            .child(studio::section_title(lang.text(track_key(kind)), colors))
            .child(studio::supporting(
                lang.text(TextKey::MemoryAnalysisTimelineDetails),
                colors,
            ))
            .child(div().flex_1())
            .child(studio::supporting(
                lang.format(
                    TextKey::MemoryAnalysisTimelineRange,
                    &[
                        ("start", &if items.is_empty() { 0 } else { range.start + 1 }),
                        ("end", &range.end),
                        ("total", &items.len()),
                    ],
                ),
                colors,
            ));
        for (next, icon, label, enabled) in [
            (
                false,
                IconName::ChevronLeft,
                TextKey::MemoryPagePreviousPage,
                range.start > 0,
            ),
            (
                true,
                IconName::ChevronRight,
                TextKey::MemoryPageNextPage,
                range.end < items.len(),
            ),
        ] {
            header = header.child(
                Button::new(("impact-details-page", usize::from(next)))
                    .ghost()
                    .w(px(24.))
                    .h(px(24.))
                    .p_0()
                    .icon(icon)
                    .disabled(!enabled)
                    .accessibility_label(lang.text(label))
                    .tooltip(lang.text(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let ui = &mut this.memory_advanced.analysis_ui;
                        ui.timeline_page = if next {
                            ui.timeline_page.saturating_add(1)
                        } else {
                            ui.timeline_page.saturating_sub(1)
                        };
                        ui.timeline_event = None;
                        cx.notify();
                    })),
            );
        }
        let mut details = div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(header);
        if let Some(key) = kind
            .and_then(|kind| report.signals.iter().find(|signal| signal.kind == kind))
            .and_then(|signal| coverage_key(signal.coverage))
            .or_else(|| {
                (kind.is_none()
                    && data
                        .analysis
                        .as_ref()
                        .is_ok_and(|analysis| analysis.snapshots_incomplete))
                .then_some(TextKey::MemoryAnalysisDumpLimit)
            })
        {
            details = details.child(
                studio::supporting(lang.text(key), colors)
                    .px_2()
                    .pb_2()
                    .text_color(colors.warning),
            );
        }
        if kind == Some(ImpactKind::ActualFrame) && !items.is_empty() {
            let durations: Vec<_> = items.iter().map(|item| item.end - item.start).collect();
            details = details.child(
                studio::supporting(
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
                            ("count", &items.len()),
                        ],
                    ),
                    colors,
                )
                .px_2()
                .pb_2(),
            );
        }
        if items.is_empty() {
            return details.child(
                studio::supporting(
                    lang.text(TextKey::MemoryAnalysisTimelineDetailsEmpty),
                    colors,
                )
                .p_3(),
            );
        }
        let mut table = div().min_w(px(720.)).w_full().flex().flex_col().child(
            studio::table_header_row(colors)
                .child(studio::table_header_cell(
                    Some(96.),
                    lang.text(TextKey::MemoryAnalysisTimelineStart),
                    colors,
                ))
                .child(studio::table_header_cell(
                    Some(96.),
                    lang.text(TextKey::MemoryAnalysisTimelineDuration),
                    colors,
                ))
                .child(studio::table_header_cell(
                    None,
                    lang.text(TextKey::MemoryAnalysisTimelineValue),
                    colors,
                )),
        );
        for index in range {
            let item = &items[index];
            let value = if item.value.is_empty() {
                item.label.clone()
            } else {
                format!("{} · {}", item.value, item.label)
            };
            let tooltip = format!(
                "{} ms · {} ms\n{}",
                relative_ms(item.start, report.start_ns),
                relative_ms(item.end, item.start),
                value
            );
            let selected = ui.timeline_event == Some(index);
            table = table.child(
                Button::new(("impact-detail", index))
                    .ghost()
                    .w_full()
                    .h(px(28.))
                    .p_0()
                    .rounded(px(0.))
                    .bg(if selected {
                        colors.selected_row
                    } else if index.is_multiple_of(2) {
                        colors.panel
                    } else {
                        colors.section_background
                    })
                    .accessibility_label(tooltip.clone())
                    .tooltip(tooltip)
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .child(detail_cell(
                                relative_ms(item.start, report.start_ns),
                                Some(96.),
                                colors,
                            ))
                            .child(detail_cell(
                                if item.weight.is_some() {
                                    "-".into()
                                } else {
                                    relative_ms(item.end, item.start)
                                },
                                Some(96.),
                                colors,
                            ))
                            .child(detail_cell(value, None, colors)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_timeline_item(kind, Some(index), cx)
                    })),
            );
        }
        details.child(
            div()
                .id("impact-details-scroll")
                .overflow_x_scrollbar()
                .child(table),
        )
    }
}

fn event_geometry(start: i64, end: i64, event_start: i64, event_end: i64) -> Option<(f32, f32)> {
    if end <= start || event_end < event_start || event_start >= end || event_end < start {
        return None;
    }
    if event_start != event_end && event_end == start {
        return None;
    }
    let span = end as i128 - start as i128;
    let left = (event_start.max(start) as i128 - start as i128) as f64 / span as f64;
    let right = (event_end.min(end) as i128 - start as i128) as f64 / span as f64;
    Some((left as f32, (right - left) as f32))
}

fn relative_ms(timestamp: i64, start: i64) -> String {
    format!("{:.3}", (timestamp as i128 - start as i128) as f64 / 1e6)
}

fn detail_range(total: usize, page: usize) -> Range<usize> {
    let last_page = total.saturating_sub(1) / EVENTS_PER_PAGE;
    let start = page.min(last_page) * EVENTS_PER_PAGE;
    start..(start + EVENTS_PER_PAGE).min(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn geometry_clips_spans_and_preserves_half_open_point_events() {
        assert_eq!(event_geometry(100, 200, 50, 150), Some((0., 0.5)));
        assert_eq!(event_geometry(100, 200, 175, 250), Some((0.75, 0.25)));
        assert_eq!(event_geometry(100, 200, 100, 100), Some((0., 0.)));
        assert_eq!(event_geometry(100, 200, 200, 200), None);
        assert_eq!(event_geometry(100, 200, 50, 100), None);
        assert_eq!(event_geometry(100, 100, 100, 100), None);
        assert_eq!(event_geometry(100, 200, 175, 150), None);
    }

    #[::core::prelude::v1::test]
    fn time_labels_do_not_overflow_on_valid_trace_timestamps() {
        assert_eq!(relative_ms(1_500_000, 1_000_000), "0.500");
        assert_eq!(relative_ms(1_000_000, 1_500_000), "-0.500");
        assert!(!relative_ms(i64::MAX, i64::MIN).starts_with("-"));
    }

    #[::core::prelude::v1::test]
    fn detail_pagination_keeps_every_returned_event_reachable() {
        assert_eq!(detail_range(0, usize::MAX), 0..0);
        assert_eq!(detail_range(17, 0), 0..8);
        assert_eq!(detail_range(17, 1), 8..16);
        assert_eq!(detail_range(17, usize::MAX), 16..17);
        let indices: Vec<_> = (0..13).flat_map(|page| detail_range(100, page)).collect();
        assert_eq!(indices, (0..100).collect::<Vec<_>>());
    }
}
