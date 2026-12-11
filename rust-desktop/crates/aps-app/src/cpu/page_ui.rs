use super::*;

impl Render for CpuWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.pending_time_input_sync {
            self.pending_time_input_sync = false;
            for (input, value) in [(&self.start, self.query.start), (&self.end, self.query.end)] {
                let value = value.map_or_else(String::new, |value| value.to_string());
                if input.read(cx).value().as_str() != value {
                    input.update(cx, |input, cx| input.set_value(value, window, cx));
                }
            }
        }
        let colors = studio::StudioColors::from_theme(cx);
        let width = f32::from(window.viewport_size().width);
        let available = (width - NAVIGATION_WIDTH_ESTIMATE - 8.0).max(320.0);
        // Timeline resizing tracks the pointer on the page root: element-scoped
        // move listeners stop firing once the drag leaves the 8px handle.
        if self.tab == CpuTab::CallTree {
            self.build_tree_cache(cx);
        }
        let mut root = studio::page(&colors)
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if this.timeline_drag.is_some() {
                    this.update_timeline_drag(f32::from(event.position.y), cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.timeline_drag.is_some() {
                        this.end_timeline_drag(cx);
                    }
                }),
            )
            .child(workspace_toolbar(self, &colors, cx));

        if self.catalog.is_none() {
            return root
                .child(empty_state(self, &colors, available, cx))
                .into_any_element();
        }
        root = root
            .child(kpi_strip(self, &colors, available))
            .child(timeline_panel(self, &colors, cx))
            .child(timeline_handle(self, &colors, cx));
        root = root.child(content_and_details(self, &colors, width, cx));
        if self.disassembly.is_some() || self.disassembly_busy {
            root = root.child(disassembly_panel(self, &colors, cx));
        }
        if let Some(message) = self.export_message.clone() {
            root = root.child(message_line(message, colors.secondary_text));
        }
        root.child(disclaimer(self, &colors)).into_any_element()
    }
}

pub(super) fn disassembly_panel(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let lang = ws.language;
    let panel = ws.disassembly.as_ref();
    let symbol = panel.map(|panel| panel.symbol.clone()).unwrap_or_default();
    let has_lines = panel.is_some_and(|panel| !panel.lines.is_empty());
    let select_label = lang.text(TextKey::CpuSelectBinaryFolder).to_owned();
    let copy_label = lang.text(TextKey::CpuCopyDisassembly).to_owned();
    let close_label = lang.text(TextKey::CpuCloseDisassembly).to_owned();
    let header = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(studio::details_heading(
            lang.text(TextKey::CpuDisassemblyTitle),
            colors,
        ))
        .child(
            div()
                .text_size(px(studio::FONT_SUPPORTING))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors.text)
                .whitespace_nowrap()
                .text_ellipsis()
                .child(crate::studio::selectable(symbol)),
        )
        .child(div().flex_1())
        .child(
            studio::compact_text_button(
                "cpu-disassembly-select-binary",
                select_label,
                !ws.busy,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.pick_binary_root(cx))),
        )
        .child(
            studio::compact_text_button(
                "cpu-disassembly-copy",
                copy_label,
                has_lines,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.copy_disassembly(cx))),
        )
        .child(
            studio::compact_text_button("cpu-disassembly-close", close_label, true, false, colors)
                .on_click(cx.listener(|this, _, _, cx| this.close_disassembly(cx))),
        );
    let mut meta = div().flex().flex_col().gap(px(1.));
    if let Some(panel) = panel {
        if let Some(binary) = panel.binary.as_deref() {
            meta = meta.child(studio::dense_label(
                lang.format(
                    TextKey::CpuDisassemblyBinaryFormat,
                    &[("path", &binary.display().to_string())],
                ),
                colors.secondary_text,
            ));
        }
        if let Some(tool) = panel.tool.as_deref() {
            meta = meta.child(studio::dense_label(
                lang.format(
                    TextKey::CpuDisassemblyToolFormat,
                    &[("path", &tool.display().to_string())],
                ),
                colors.secondary_text,
            ));
        }
    }
    let body = if ws.disassembly_busy {
        studio::supporting(lang.text(TextKey::CpuDisassembling), colors).into_any_element()
    } else if let Some(panel) = panel {
        if let Some(error) = panel.error.clone() {
            studio::supporting(error, colors).into_any_element()
        } else if panel.lines.is_empty() {
            studio::supporting(lang.text(TextKey::CpuDisassemblyUnavailable), colors)
                .into_any_element()
        } else {
            div()
                .id("cpu-disassembly-lines")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_scroll()
                .font_family("monospace")
                .text_size(px(10.))
                .flex()
                .flex_col()
                .children(
                    panel
                        .lines
                        .iter()
                        .map(|line| {
                            div()
                                .whitespace_nowrap()
                                .text_color(colors.text)
                                .child(line.clone())
                        })
                        .collect::<Vec<_>>(),
                )
                .into_any_element()
        }
    } else {
        studio::supporting(lang.text(TextKey::CpuDisassemblyUnavailable), colors).into_any_element()
    };
    div()
        .id("cpu-disassembly-panel")
        .flex()
        .flex_col()
        .gap(px(4.))
        .h(px(240.))
        .flex_shrink_0()
        .w_full()
        .p(px(8.))
        .bg(colors.panel)
        .border_1()
        .border_color(colors.border)
        .rounded(px(studio::metrics::PANEL_RADIUS))
        .child(header)
        .child(meta)
        .child(body)
        .into_any_element()
}

pub(super) fn message_line(text: impl Into<SharedString>, color: Rgba) -> Div {
    div()
        .px(px(10.))
        .text_size(px(studio::FONT_SUPPORTING))
        .text_color(color)
        .whitespace_nowrap()
        .text_ellipsis()
        .child(crate::studio::selectable(text.into()))
}

pub(super) fn workspace_toolbar(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> Stateful<Div> {
    let lang = ws.language;
    let busy = ws.busy || ws.shared_busy;
    let has_session = ws.catalog.is_some();
    let (capturing, state, can_stop, can_cancel) =
        ws.capture
            .as_ref()
            .map_or((false, None, false, false), |capture| {
                let capture = capture.read(cx);
                (
                    !capture.can_edit_configuration(),
                    capture.capture_state(),
                    capture.can_stop_capture(),
                    capture.can_cancel_capture(),
                )
            });
    let (capture_label, capture_icon, capture_enabled) =
        capture_button_state(capturing, state.as_ref(), can_stop, busy);
    let stop_capture = ws
        .capture
        .as_ref()
        .map(|capture| (capture.clone(), capture.read(cx).generation()));
    let cancel_capture = stop_capture.clone();
    let mut row = div()
        .id("cpu-workspace-toolbar")
        .flex()
        .items_center()
        .gap(px(4.))
        .h(px(studio::metrics::BUTTON_HEIGHT))
        .overflow_x_scroll()
        .child(
            studio::text_button(
                "cpu-import",
                lang.text(TextKey::CpuWorkspaceImport),
                !busy,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.pick_file(cx))),
        )
        .child(
            studio::text_button(
                "cpu-compare",
                lang.text(TextKey::CpuCompareProfiles),
                !busy && !ws.comparison_busy,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.pick_comparison(cx))),
        )
        .child(
            studio::text_button(
                "cpu-close",
                lang.text(TextKey::CpuWorkspaceCloseSession),
                has_session && !busy,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
        )
        .child(
            studio::text_button(
                "cpu-open-viewer",
                lang.text(TextKey::CpuViewerOpen),
                has_session && !busy,
                false,
                colors,
            )
            .icon(gpui_kit::component::IconName::ExternalLink)
            .on_click(cx.listener(|this, _, _, cx| this.open_selected_viewer(cx))),
        )
        .child(
            div()
                .w(px(studio::metrics::HAIRLINE))
                .h(px(16.))
                .bg(colors.border),
        )
        .child(
            studio::compact_text_button(
                "cpu-recent-refresh",
                lang.text(TextKey::CpuRefreshRecentMetadata),
                !ws.recent_busy && !busy && ws.metadata_path.is_some(),
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.refresh_recent(0, cx))),
        );
    if let Some(recent) = &ws.recent {
        let offset = recent.offset;
        let end = offset.saturating_add(recent.scanned_sessions);
        row = row
            .child(
                studio::compact_text_button(
                    "cpu-recent-prev",
                    lang.text(TextKey::CpuPreviousMetadata),
                    !ws.recent_busy && !busy && offset > 0,
                    false,
                    colors,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.refresh_recent(offset.saturating_sub(RECENT_PAGE_SIZE), cx)
                })),
            )
            .child(
                studio::compact_text_button(
                    "cpu-recent-next",
                    lang.text(TextKey::CpuNextMetadata),
                    !ws.recent_busy && !busy && end < recent.total_sessions,
                    false,
                    colors,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.refresh_recent(offset.saturating_add(RECENT_PAGE_SIZE), cx)
                })),
            )
            .child(studio::dense_label(
                format!(
                    "{} {}–{} / {}",
                    lang.text(TextKey::CpuSessionMetadataCatalog),
                    offset + usize::from(recent.scanned_sessions != 0),
                    end,
                    recent.total_sessions
                ),
                colors.secondary_text,
            ));
    }
    let ai = if ws.studio.is_some() {
        studio::text_button(
            "cpu-run-ai",
            lang.text(TextKey::FoundationAiAnalysis),
            ws.catalog.is_some() && !ws.busy,
            false,
            colors,
        )
        .on_click(|_, window, cx| {
            // Dispatching defers the shell action until this CPU entity update
            // has returned; prepare_ai reads the current CPU snapshot.
            window.dispatch_action(Box::new(crate::shell::PrepareCurrentAi), cx);
        })
        .into_any_element()
    } else {
        studio::text_button(
            "cpu-run-ai",
            lang.text(TextKey::FoundationAiAnalysis),
            false,
            false,
            colors,
        )
        .into_any_element()
    };
    row.child(div().flex_1())
        .child(studio::dense_label(
            if busy {
                lang.text(TextKey::CpuWorking)
            } else {
                lang.text(TextKey::CpuOfflineNoCloudAccess)
            },
            colors.secondary_text,
        ))
        .child(
            studio::text_button(
                "cpu-capture",
                lang.text(capture_label),
                capture_enabled,
                false,
                colors,
            )
            .icon(capture_icon)
            .on_click(cx.listener(move |_, _, window, cx| {
                if capturing {
                    if let Some((capture, generation)) = &stop_capture {
                        capture.update(cx, |capture, cx| capture.stop_if_current(*generation, cx));
                    }
                } else {
                    window.dispatch_action(Box::new(crate::shell::StartCaptureActiveRoute), cx);
                }
            })),
        )
        .when(capturing, |row| {
            row.child(
                studio::text_button(
                    "cpu-capture-cancel",
                    lang.text(TextKey::CommonCancel),
                    can_cancel,
                    false,
                    colors,
                )
                .icon(IconName::Close)
                .on_click(cx.listener(move |_, _, _, cx| {
                    if let Some((capture, generation)) = &cancel_capture {
                        capture
                            .update(cx, |capture, cx| capture.cancel_if_current(*generation, cx));
                    }
                })),
            )
        })
        .child(ai)
}

pub(super) fn empty_state(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    available: f32,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let lang = ws.language;
    let pending = if ws.busy {
        lang.text(TextKey::CpuKpiPendingLoading)
    } else if ws.error.is_some() {
        lang.text(TextKey::CpuKpiPendingFailed)
    } else {
        lang.text(TextKey::CpuKpiPendingNoSession)
    };
    let pending_strip = pending_kpi_strip(ws, colors, available, pending);
    let mut column = div()
        .id("cpu-empty-state")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(studio::metrics::PANEL_GAP));
    column = column.child(pending_strip);
    if let Some(recent) = &ws.recent {
        let mut card = studio::card(colors).child(studio::section_title(
            lang.text(TextKey::CpuSessionMetadataCatalog),
            colors,
        ));
        if recent.rows.is_empty() {
            card = card.child(studio::supporting(
                lang.text(TextKey::CpuNoCpuAssociationsOnThisMetadataPage),
                colors,
            ));
        }
        for (index, row) in recent.rows.iter().enumerate() {
            let selected = row.clone();
            let reselect = row.clone();
            card =
                card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            studio::compact_text_button(
                                ("cpu-recent-open", index),
                                lang.text(TextKey::CpuOpenSavedSnapshot),
                                !ws.busy,
                                false,
                                colors,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| this.open_recent(selected.clone(), cx),
                            )),
                        )
                        .child(
                            studio::compact_text_button(
                                ("cpu-recent-reselect", index),
                                lang.text(TextKey::CpuReselectSource),
                                !ws.busy,
                                false,
                                colors,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| this.pick_source(Some(reselect.clone()), cx),
                            )),
                        )
                        .child(studio::dense_label(
                            format!(
                                "SHA-256 {} · {} bytes · g{}",
                                row.binding.source_digest, row.byte_length, row.binding.generation
                            ),
                            colors.secondary_text,
                        )),
                );
        }
        column = column.child(card);
    }
    column
        .child(
            studio::card(colors)
                .child(studio::supporting(
                    lang.text(TextKey::CpuImportASimpleperfProtobufFileToInspect),
                    colors,
                ))
                .child(studio::supporting(
                    lang.text(TextKey::CpuImportPerfDataHint),
                    colors,
                ))
                .child(studio::dense_label(
                    converter_caption(ws),
                    colors.secondary_text,
                ))
                .child(
                    div().flex().items_center().gap(px(6.)).child(
                        studio::text_button(
                            "cpu-empty-import",
                            lang.text(TextKey::CpuImportProfile),
                            !ws.busy,
                            true,
                            colors,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.pick_file(cx))),
                    ),
                ),
        )
        .into_any_element()
}

pub(super) fn converter_caption(ws: &CpuWorkspace) -> String {
    let lang = ws.language;
    if let Some(path) = ws.converter.as_deref() {
        return lang.format(
            TextKey::CpuSimpleperfPathFormat,
            &[("path", &path.display().to_string())],
        );
    }
    match discover_simpleperf() {
        Some(path) => lang.format(
            TextKey::CpuSimpleperfPathFormat,
            &[("path", &path.display().to_string())],
        ),
        None => lang.text(TextKey::CpuSimpleperfMissing).to_owned(),
    }
}

pub(super) fn pending_kpi_strip(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    available: f32,
    pending: &str,
) -> AnyElement {
    let lang = ws.language;
    let kinds = [
        ("Samples", TextKey::CpuKpiSamples),
        ("Threads", TextKey::CpuKpiThreads),
        ("CaptureDuration", TextKey::CpuKpiCaptureDuration),
        ("EffectiveSampleRate", TextKey::CpuKpiEffectiveSampleRate),
    ];
    let columns = kpi_columns(available, kinds.len());
    let mut strip = div().flex().flex_col().gap(px(studio::metrics::CARD_GAP));
    let mut slot = 0usize;
    for chunk in kinds.chunks(columns) {
        let mut row = div()
            .flex()
            .gap(px(studio::metrics::CARD_GAP))
            .items_stretch();
        for (_, label) in chunk {
            let tile_id = slot;
            slot += 1;
            row = row.child(
                studio::kpi_tile(
                    ("cpu-kpi-pending", tile_id),
                    lang.text(*label),
                    "—",
                    pending,
                    colors.accent,
                    colors,
                )
                .flex_1()
                .min_w_0(),
            );
        }
        for _ in chunk.len()..columns {
            row = row.child(div().flex_1());
        }
        strip = strip.child(row);
    }
    strip.into_any_element()
}

#[derive(Clone)]
pub(super) struct CpuKpis {
    pub(super) sample_count: u64,
    pub(super) lost_samples: u64,
    pub(super) reported_samples: u64,
    pub(super) lost_rate: f64,
    pub(super) thread_count: u64,
    pub(super) duration_nanos: Option<u64>,
    pub(super) rate_hz: Option<f64>,
    pub(super) invalid_samples: u64,
    pub(super) top_function: Option<(String, f64)>,
}

impl CpuKpis {
    pub(super) fn from_workspace(ws: &CpuWorkspace) -> Self {
        let Some(catalog) = &ws.catalog else {
            return Self {
                sample_count: 0,
                lost_samples: 0,
                reported_samples: 0,
                lost_rate: 0.0,
                thread_count: 0,
                duration_nanos: None,
                rate_hz: None,
                invalid_samples: 0,
                top_function: None,
            };
        };
        let summary = &catalog.summary;
        let duration = summary
            .first_timestamp_nanos
            .zip(summary.last_timestamp_nanos)
            .and_then(|(start, end)| end.checked_sub(start));
        let rate_hz = duration
            .filter(|duration| *duration > 0 && summary.sample_count > 0)
            .map(|duration| summary.sample_count as f64 * 1_000_000_000.0 / duration as f64);
        let lost = summary.lost_sample_count;
        let lost_rate = summary.lost_rate();
        let total_weight = match ws.query.weight_type {
            WeightType::Samples => summary.sample_count,
            WeightType::EventCount => summary.total_event_count,
        };
        let top_function = ws.overview_top.as_ref().and_then(|page| {
            page.rows.first().and_then(|row| {
                (total_weight > 0 && row.self_weight > 0).then(|| {
                    (
                        row.name.clone(),
                        row.self_weight as f64 / total_weight as f64,
                    )
                })
            })
        });
        Self {
            sample_count: summary.sample_count,
            lost_samples: lost,
            reported_samples: summary.reported_sample_count,
            lost_rate,
            thread_count: summary.thread_count as u64,
            duration_nanos: duration,
            rate_hz,
            invalid_samples: lost,
            top_function,
        }
    }

    pub(super) fn visible(&self) -> Vec<KpiKind> {
        let mut kinds = vec![
            KpiKind::Samples,
            KpiKind::Threads,
            KpiKind::CaptureDuration,
            KpiKind::EffectiveSampleRate,
        ];
        if self.invalid_samples > 0 {
            kinds.push(KpiKind::InvalidSamples);
        }
        if self.top_function.is_some() {
            kinds.push(KpiKind::TopFunctionShare);
        }
        kinds
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum KpiKind {
    Samples,
    Threads,
    CaptureDuration,
    EffectiveSampleRate,
    InvalidSamples,
    TopFunctionShare,
}

pub(super) fn kpi_columns(available_width: f32, count: usize) -> usize {
    let fit = if available_width >= studio::metrics::KPI_WIDE_WIDTH {
        KPI_MAX_COLUMNS
    } else if available_width >= studio::metrics::KPI_MEDIUM_WIDTH {
        KPI_MEDIUM_COLUMNS
    } else {
        KPI_NARROW_COLUMNS
    };
    fit.min(count.max(1))
}

pub(super) fn kpi_strip(ws: &CpuWorkspace, colors: &StudioColors, available: f32) -> AnyElement {
    let lang = ws.language;
    let kpis = CpuKpis::from_workspace(ws);
    let kinds = kpis.visible();
    let columns = kpi_columns(available, kinds.len());
    let unavailable = lang.text(TextKey::CpuKpiUnavailable);
    let mut strip = div().flex().flex_col().gap(px(studio::metrics::CARD_GAP));
    let mut slot = 0usize;
    for chunk in kinds.chunks(columns) {
        let mut row = div()
            .flex()
            .gap(px(studio::metrics::CARD_GAP))
            .items_stretch();
        for kind in chunk {
            let tile_id = slot;
            slot += 1;
            let (label, value, support) = kpi_values(*kind, &kpis, lang, unavailable);
            let tone = if *kind == KpiKind::InvalidSamples {
                colors.warning
            } else {
                colors.accent
            };
            row = row.child(
                studio::kpi_tile(("cpu-kpi", tile_id), label, value, support, tone, colors)
                    .flex_1()
                    .min_w_0(),
            );
        }
        for _ in chunk.len()..columns {
            row = row.child(div().flex_1());
        }
        strip = strip.child(row);
    }
    strip.into_any_element()
}

pub(super) fn kpi_values(
    kind: KpiKind,
    kpis: &CpuKpis,
    lang: Language,
    unavailable: &str,
) -> (String, String, String) {
    match kind {
        KpiKind::Samples => {
            let lost = format_count(kpis.lost_samples);
            let rate = format_percent(kpis.lost_rate);
            (
                lang.text(TextKey::CpuKpiSamples).into(),
                format_count(kpis.sample_count),
                lang.format(
                    TextKey::CpuKpiSamplesSupportFormat,
                    &[("lost", &lost), ("rate", &rate)],
                ),
            )
        }
        KpiKind::Threads => (
            lang.text(TextKey::CpuKpiThreads).into(),
            format_count(kpis.thread_count),
            String::new(),
        ),
        KpiKind::CaptureDuration => {
            let value = kpis
                .duration_nanos
                .map(format_duration)
                .unwrap_or_else(|| unavailable.to_owned());
            let support = match kpis.duration_nanos {
                Some(duration) => lang.format(
                    TextKey::CpuKpiCaptureDurationSupportFormat,
                    &[
                        ("start", &format_duration(0)),
                        ("end", &format_duration(duration)),
                    ],
                ),
                None => String::new(),
            };
            (
                lang.text(TextKey::CpuKpiCaptureDuration).into(),
                value,
                support,
            )
        }
        KpiKind::EffectiveSampleRate => (
            lang.text(TextKey::CpuKpiEffectiveSampleRate).into(),
            kpis.rate_hz
                .map(format_rate)
                .unwrap_or_else(|| unavailable.to_owned()),
            lang.text(TextKey::CpuKpiEffectiveSampleRateSupport).into(),
        ),
        KpiKind::InvalidSamples => {
            let samples = format_count(kpis.reported_samples);
            (
                lang.text(TextKey::CpuKpiInvalidSamples).into(),
                format_count(kpis.invalid_samples),
                lang.format(
                    TextKey::CpuKpiInvalidSamplesSupportFormat,
                    &[("samples", &samples)],
                ),
            )
        }
        KpiKind::TopFunctionShare => match &kpis.top_function {
            Some((name, share)) => (
                lang.text(TextKey::CpuKpiTopFunctionShare).into(),
                format_percent(*share),
                name.clone(),
            ),
            None => (
                lang.text(TextKey::CpuKpiTopFunctionShare).into(),
                unavailable.to_owned(),
                String::new(),
            ),
        },
    }
}
#[derive(Clone)]
pub(super) struct TimelineTrack {
    pub(super) thread_id: Option<i32>,
    pub(super) name: String,
    pub(super) samples: Vec<TimelineSample>,
    pub(super) interval_nanos: Option<u64>,
    pub(super) total: usize,
}

pub(super) struct TimelineModel {
    pub(super) start: u64,
    pub(super) end: u64,
    pub(super) tracks: Vec<TimelineTrack>,
    pub(super) truncated: bool,
    pub(super) omitted_blocks: usize,
}

pub(super) fn timeline_query(query: &Query) -> Query {
    let mut query = query.clone();
    // Thread selection narrows the analysis below, not the available tracks.
    query.thread_ids.clear();
    query
}

pub(super) fn timeline_bar_width(interval_pixels: f32) -> f32 {
    (interval_pixels * if interval_pixels < 2. { 1.2 } else { 1. }).max(0.8)
}

/// Official Photon category styles copied from the bundled profiler's
/// `utils/colors.ts`: (light selected fill, dark selected fill, light
/// unselected alpha, dark unselected alpha, gravity).
pub(super) const FIREFOX_CATEGORY_STYLES: [(u32, u32, f32, f32, u8); 8] = [
    (
        0xffe129,
        0xbe9b00,
        0x70 as f32 / 255.,
        0x85 as f32 / 255.,
        6,
    ),
    (
        0xff9400,
        0xd76e00,
        0x60 as f32 / 255.,
        0x60 as f32 / 255.,
        2,
    ),
    (
        0xffe129,
        0xbe9b00,
        0x70 as f32 / 255.,
        0x85 as f32 / 255.,
        6,
    ),
    (
        0x12bc00,
        0x058b00,
        0x60 as f32 / 255.,
        0x60 as f32 / 255.,
        4,
    ),
    (
        0x12bc00,
        0x058b00,
        0x60 as f32 / 255.,
        0x60 as f32 / 255.,
        4,
    ),
    (
        0x0060df,
        0x0060df,
        0x60 as f32 / 255.,
        0x60 as f32 / 255.,
        3,
    ),
    (
        0xb1b1b3,
        0x737373,
        0x60 as f32 / 255.,
        0x60 as f32 / 255.,
        10,
    ),
    (
        0x12bc00,
        0x058b00,
        0x60 as f32 / 255.,
        0x60 as f32 / 255.,
        4,
    ),
];

pub(super) fn firefox_activity_style(category: u8, dark: bool) -> (u32, f32, u8) {
    let index = usize::from(category).min(FIREFOX_CATEGORY_STYLES.len() - 1);
    let (light, dark_fill, light_alpha, dark_alpha, gravity) = FIREFOX_CATEGORY_STYLES[index];
    (
        if dark { dark_fill } else { light },
        if dark { dark_alpha } else { light_alpha },
        gravity,
    )
}

/// Official sample strip width: the interval rule, then Firefox's 10 device
/// pixel cap.
pub(super) fn timeline_sample_bar_width(interval_pixels: f32) -> f32 {
    timeline_bar_width(interval_pixels).min(10.)
}

pub(super) const ACTIVITY_FIXED_POINT_BITS: i32 = 16;
pub(super) const ACTIVITY_FIXED_POINT_MASK: i64 = (1 << ACTIVITY_FIXED_POINT_BITS) - 1;

#[derive(Clone)]
pub(super) struct ActivityFill {
    pub(super) category: u8,
    pub(super) selected: bool,
    pub(super) lower: Vec<f32>,
    pub(super) upper: Vec<f32>,
}

pub(super) fn activity_position(time: u64, domain: (u64, u64), width: usize) -> i64 {
    let span = domain.1.saturating_sub(domain.0).max(1) as f64;
    let fraction = time.saturating_sub(domain.0) as f64 / span;
    let position = (fraction * width as f64 * f64::from(1 << ACTIVITY_FIXED_POINT_BITS)) as i64;
    position.clamp(0, (width as i64) * (1 << ACTIVITY_FIXED_POINT_BITS) - 1)
}

pub(super) fn activity_midpoint(before: u64, after: u64) -> u64 {
    before / 2 + after / 2 + (before % 2 + after % 2) / 2
}

pub(super) fn activity_add_interval(row: &mut [f32], start: i64, end: i64) {
    let width = row.len() as i64;
    if width <= 0 || end <= start {
        return;
    }
    let start = start.clamp(0, width * (1 << ACTIVITY_FIXED_POINT_BITS) - 1);
    let end = end.clamp(0, width * (1 << ACTIVITY_FIXED_POINT_BITS) - 1);
    if end <= start {
        return;
    }
    let start_pixel = (start >> ACTIVITY_FIXED_POINT_BITS) as usize;
    let end_pixel = (end >> ACTIVITY_FIXED_POINT_BITS) as usize;
    if start_pixel == end_pixel {
        row[start_pixel] += (end - start) as f32 / (1 << ACTIVITY_FIXED_POINT_BITS) as f32;
        return;
    }
    let start_fraction =
        (start & ACTIVITY_FIXED_POINT_MASK) as f32 / (1 << ACTIVITY_FIXED_POINT_BITS) as f32;
    row[start_pixel] += 1. - start_fraction;
    for value in row.iter_mut().take(end_pixel).skip(start_pixel + 1) {
        *value += 1.;
    }
    let end_fraction =
        (end & ACTIVITY_FIXED_POINT_MASK) as f32 / (1 << ACTIVITY_FIXED_POINT_BITS) as f32;
    if end_pixel < row.len() {
        row[end_pixel] += end_fraction;
    }
}

pub(super) fn activity_box_blur(row: &mut [f32], radius: usize) {
    let radius = radius.min(row.len().saturating_sub(1) / 2);
    if radius == 0 || row.len() < radius * 2 + 1 {
        return;
    }
    let source = row.to_vec();
    let divisor = (radius * 2 + 1) as f32;
    let mut total: f32 = source.iter().take(radius + 1).sum();
    row[0] = total / divisor;
    for x in 1..=radius {
        total += source[x + radius];
        row[x] = total / divisor;
    }
    for x in radius + 1..row.len() - radius {
        total -= source[x - radius - 1];
        total += source[x + radius];
        row[x] = total / divisor;
    }
    for x in row.len() - radius..row.len() {
        total -= source[x - radius - 1];
        row[x] = total / divisor;
    }
}

pub(super) fn activity_blur(row: &mut [f32]) {
    for radius in [3, 2, 2] {
        activity_box_blur(row, radius);
    }
}

/// Port of the bundled profiler's activity graph for profiles that carry no
/// per-sample CPU deltas: every sample covers its full interval at 100%. The
/// returned fills are already stacked by the official category gravity, with
/// selected samples below unselected samples of the same category.
pub(super) fn activity_fill_edges(
    samples: &[TimelineSample],
    domain: (u64, u64),
    width: usize,
    interval_nanos: Option<u64>,
    highlights: Option<&BTreeSet<usize>>,
) -> Vec<ActivityFill> {
    if samples.is_empty() || width == 0 || domain.0 >= domain.1 {
        return Vec::new();
    }
    const ROWS: usize = 8 * 2;
    let mut rows = vec![vec![0f32; width]; ROWS];
    let fallback_interval = interval_nanos
        .unwrap_or_else(|| ((domain.1 - domain.0) as f64 / samples.len() as f64).max(1.) as u64);
    for (index, sample) in samples.iter().enumerate() {
        let category = usize::from(sample.category).min(7);
        let selected = highlights.is_none_or(|values| values.contains(&sample.ordinal));
        let row = &mut rows[category * 2 + usize::from(!selected)];
        let position = activity_position(sample.time_nanos, domain, width);
        let before = if index == 0 {
            sample.time_nanos.saturating_sub(fallback_interval)
        } else {
            activity_midpoint(samples[index - 1].time_nanos, sample.time_nanos)
        };
        let after = if index + 1 == samples.len() {
            sample.time_nanos.saturating_add(fallback_interval)
        } else {
            activity_midpoint(sample.time_nanos, samples[index + 1].time_nanos)
        };
        activity_add_interval(row, activity_position(before, domain, width), position);
        activity_add_interval(row, position, activity_position(after, domain, width));
    }
    for row in &mut rows {
        activity_blur(row);
    }
    let mut order: Vec<(usize, bool)> = (0..8)
        .flat_map(|category| [(category, true), (category, false)])
        .collect();
    order.sort_by(|left, right| {
        let left_gravity = FIREFOX_CATEGORY_STYLES[left.0].4;
        let right_gravity = FIREFOX_CATEGORY_STYLES[right.0].4;
        right_gravity
            .cmp(&left_gravity)
            .then_with(|| right.1.cmp(&left.1))
    });
    let mut accumulated = vec![0f32; width];
    let mut fills = Vec::new();
    for (category, selected) in order {
        let row = &rows[category * 2 + usize::from(!selected)];
        if row.iter().all(|value| *value <= f32::EPSILON) {
            continue;
        }
        let lower = accumulated.clone();
        for (edge, contribution) in accumulated.iter_mut().zip(row.iter()) {
            *edge = (*edge + *contribution).min(1.);
        }
        fills.push(ActivityFill {
            category: category as u8,
            selected,
            lower,
            upper: accumulated.clone(),
        });
    }
    fills
}

pub(super) fn paint_activity_graph(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    scale: f32,
    samples: &[TimelineSample],
    domain: (u64, u64),
    interval_nanos: Option<u64>,
    highlights: Option<&BTreeSet<usize>>,
    dark: bool,
) {
    let width_css = f32::from(bounds.size.width).max(1.);
    let width = (width_css * scale).round().max(1.) as usize;
    let x_at = |x: f32| bounds.origin.x + px((x / scale).min(width_css));
    let y_at = |edge: f32| {
        bounds.origin.y
            + px(TIMELINE_MARKER_HEIGHT + (1. - edge.clamp(0., 1.)) * TIMELINE_ACTIVITY_HEIGHT)
    };
    for fill in activity_fill_edges(samples, domain, width, interval_nanos, highlights) {
        let (hex, alpha, _) = firefox_activity_style(fill.category, dark);
        let color = if fill.selected {
            rgb(hex)
        } else {
            rgb(hex).alpha(alpha)
        };
        let mut path = PathBuilder::fill();
        let mut drew = false;
        let push_run = |path: &mut PathBuilder, start: usize, end: usize| {
            let end = end.min(width);
            if end <= start {
                return;
            }
            let last = width - 1;
            path.move_to(point(x_at(start as f32), y_at(fill.lower[start])));
            for x in start..end {
                let next = (x + 1).min(last);
                path.line_to(point(x_at((x + 1) as f32), y_at(fill.lower[next])));
            }
            for x in (start..end).rev() {
                let next = (x + 1).min(last);
                path.line_to(point(x_at((x + 1) as f32), y_at(fill.upper[next])));
            }
            path.line_to(point(x_at(start as f32), y_at(fill.upper[start])));
            path.close();
        };
        let mut start = None;
        for x in 0..width {
            let present = fill.upper[x] - fill.lower[x] > 1e-5;
            match (start, present) {
                (None, true) => start = Some(x),
                (Some(first), false) => {
                    push_run(&mut path, first, x);
                    drew = true;
                    start = None;
                }
                _ => {}
            }
        }
        if let Some(first) = start {
            push_run(&mut path, first, width);
            drew = true;
        }
        if drew && let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }
}

pub(super) fn paint_timeline_samples(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    scale: f32,
    samples: &[TimelineSample],
    domain: (u64, u64),
    interval_nanos: Option<u64>,
    highlights: Option<&BTreeSet<usize>>,
    dark: bool,
) {
    let width_css = f32::from(bounds.size.width).max(1.);
    let width = (width_css * scale).round().max(1.);
    let span = domain.1.saturating_sub(domain.0).max(1) as f64;
    let interval_pixels = interval_nanos.map_or(0., |interval| {
        (interval as f64 / span * f64::from(width)) as f32
    });
    let bar = timeline_sample_bar_width(interval_pixels).min(width);
    let bar_css = bar / scale;
    let y = bounds.origin.y
        + px(TIMELINE_MARKER_HEIGHT + TIMELINE_ACTIVITY_HEIGHT + TIMELINE_ACTIVITY_GAP);
    for sample in samples {
        let x = (sample.time_nanos.saturating_sub(domain.0)) as f64 / span * f64::from(width);
        let left = (x as f32 - bar * 0.5).clamp(0., (width - bar).max(0.));
        let highlighted = highlights.is_none_or(|values| values.contains(&sample.ordinal));
        let fill = match (dark, highlighted) {
            (true, true) => rgb(0x004fc4),
            (true, false) => rgb(0x0a84ff),
            (false, true) => rgb(0x003eaa),
            (false, false) => rgb(0x45a1ff),
        };
        window.paint_quad(quad(
            Bounds {
                origin: point(bounds.origin.x + px(left / scale), y),
                size: size(px(bar_css), px(TIMELINE_SAMPLE_HEIGHT)),
            },
            px(0.),
            fill,
            px(0.),
            transparent_black(),
            Default::default(),
        ));
    }
}

pub(super) fn timeline_sample_time(domain: (u64, u64), fraction: f32) -> Option<u64> {
    if domain.0 >= domain.1 || !fraction.is_finite() {
        return None;
    }
    Some(
        domain
            .0
            .saturating_add(
                ((domain.1 - domain.0) as f64 * f64::from(fraction.clamp(0., 1.))) as u64,
            )
            .min(domain.1 - 1),
    )
}

pub(super) fn build_timeline(ws: &CpuWorkspace) -> Option<TimelineModel> {
    let frame = ws.timeline.as_ref()?;
    let catalog = ws.catalog.as_ref()?;
    let (start, end) = (frame.start_nanos, frame.end_nanos);
    let mut tracks: Vec<TimelineTrack> = frame
        .threads
        .iter()
        .map(|thread| {
            let thread_id = Some(thread.thread_id);
            let name = catalog
                .threads
                .iter()
                .find(|item| item.id == thread.thread_id)
                .map(|item| item.name.clone())
                .unwrap_or_else(|| format!("TID {}", thread.thread_id));
            TimelineTrack {
                thread_id,
                name,
                samples: thread.samples.clone(),
                interval_nanos: thread.interval_nanos,
                total: thread.total_samples,
            }
        })
        .collect();
    tracks.sort_by(|a, b| b.total.cmp(&a.total).then_with(|| a.name.cmp(&b.name)));
    Some(TimelineModel {
        start,
        end,
        tracks,
        truncated: frame.truncated,
        omitted_blocks: frame.omitted_samples,
    })
}

pub(super) fn timeline_panel(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let lang = ws.language;
    let dark = colors.dark;
    let mut panel = div()
        .id("cpu-timeline")
        .w_full()
        .h(px(ws.timeline_height))
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(colors.panel)
        .border_1()
        .border_color(colors.border)
        .rounded(px(studio::metrics::CARD_RADIUS));
    let model = build_timeline(ws);
    let (visible_tracks, total_tracks) = model
        .as_ref()
        .map(|model| {
            (
                model.tracks.len().min(TIMELINE_MAX_TRACKS),
                model.tracks.len(),
            )
        })
        .unwrap_or((0, 0));
    let visible = visible_tracks.to_string();
    let total = total_tracks.to_string();
    let tracks_label = lang.format(
        TextKey::CpuTimelineVisibleTracksFormat,
        &[("visible", &visible), ("total", &total)],
    );
    let tracks_label = if let Some(model) = &model {
        if model.truncated {
            format!(
                "{} · {} {}",
                tracks_label,
                lang.text(TextKey::CpuChartOutputOmittedBlocks),
                model.omitted_blocks,
            )
        } else {
            tracks_label
        }
    } else {
        tracks_label
    };
    let mut ruler = div().flex_1().h_full().flex().items_center();
    if let Some(model) = &model {
        for index in 0..6 {
            let fraction = index as f64 / 6.0;
            let offset = ((model.end.saturating_sub(model.start)) as f64 * fraction) as u64;
            ruler = ruler.child(
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .pr(px(5.))
                    .text_size(px(studio::FONT_SUPPORTING))
                    .text_color(colors.secondary_text)
                    .child(format_duration(offset)),
            );
        }
    }
    panel = panel.child(
        div()
            .h(px(20.))
            .w_full()
            .flex()
            .items_center()
            .bg(colors.toolbar)
            .border_b_1()
            .border_color(colors.border)
            .child(
                div()
                    .w(px(150.))
                    .h_full()
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .border_r_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(studio::FONT_SUPPORTING))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colors.text)
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(tracks_label),
                    )
                    .child(
                        div()
                            .text_size(px(studio::FONT_SUPPORTING))
                            .text_color(colors.secondary_text)
                            .child(crate::studio::selectable("▾")),
                    ),
            )
            .child(ruler),
    );
    let mut body = div()
        .id("cpu-timeline-tracks")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .bg(colors.field);
    match model {
        Some(model) if !model.tracks.is_empty() => {
            let activity = rgb(0x003eaa);
            let domain = (model.start, model.end);
            let paint_drag = ws.chart_drag;
            let selected_range = time_range_fractions(domain, ws.query.start, ws.query.end);
            for (index, track) in model.tracks.iter().take(TIMELINE_MAX_TRACKS).enumerate() {
                let samples = track.samples.clone();
                let interval = track.interval_nanos;
                let selected_ordinal = ws.timeline_selection.map(|(_, _, ordinal)| ordinal);
                let highlights = ws.timeline_highlights.clone();
                let name = track.name.clone();
                let active = match track.thread_id {
                    Some(id) => ws.query.thread_ids.contains(&id),
                    None => ws.query.thread_ids.is_empty(),
                };
                let thread = track
                    .thread_id
                    .map_or_else(String::new, |id| format!("({id})"));
                let thread_id = track.thread_id;
                let origin: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
                let paint_origin = origin.clone();
                let down_origin = origin.clone();
                let move_origin = origin.clone();
                let up_origin = origin.clone();
                let paint_activity = activity;
                let paint_domain = domain;
                let paint_selected = selected_range;
                let paint_drag_for_track = paint_drag;
                body = body.child(
                    div()
                        .id(("cpu-timeline-track", index))
                        .h(px(TIMELINE_TRACK_HEIGHT + 1.))
                        .flex_shrink_0()
                        .w_full()
                        .flex()
                        .items_center()
                        .bg(if active {
                            colors.accent.alpha(0.10)
                        } else {
                            rgba(0x00000000)
                        })
                        .border_b_1()
                        .border_color(colors.border)
                        .child(
                            div()
                                .id(("cpu-timeline-label", index))
                                .w(px(150.))
                                .h_full()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .px(px(8.))
                                .cursor_pointer()
                                .border_r_1()
                                .border_color(colors.border)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.select_thread_filter(thread_id, cx)
                                }))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(studio::FONT_SUPPORTING))
                                        .text_color(if active {
                                            colors.accent
                                        } else {
                                            colors.text
                                        })
                                        .when(active, |this| this.font_weight(FontWeight::SEMIBOLD))
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(crate::studio::selectable(name)),
                                )
                                .child(
                                    div()
                                        .text_size(px(studio::FONT_SUPPORTING))
                                        .text_color(colors.secondary_text)
                                        .child(thread),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h_full()
                                .min_w_0()
                                .bg(colors.panel)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                        let Ok(guard) = down_origin.lock() else {
                                            return;
                                        };
                                        let Some(bounds) = *guard else {
                                            return;
                                        };
                                        let width = f32::from(bounds.size.width).max(1.0);
                                        let x = f32::from(event.position.x - bounds.origin.x);
                                        this.begin_chart_drag((x / width).clamp(0.0, 1.0), cx);
                                    }),
                                )
                                .on_mouse_move(cx.listener(
                                    move |this, event: &MouseMoveEvent, _, cx| {
                                        if this.chart_drag.is_none() {
                                            return;
                                        }
                                        let Ok(guard) = move_origin.lock() else {
                                            return;
                                        };
                                        let Some(bounds) = *guard else {
                                            return;
                                        };
                                        let width = f32::from(bounds.size.width).max(1.0);
                                        let x = f32::from(event.position.x - bounds.origin.x);
                                        this.update_chart_drag((x / width).clamp(0.0, 1.0), cx);
                                    },
                                ))
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(move |this, event: &MouseUpEvent, _, cx| {
                                        let dragged = this
                                            .chart_drag
                                            .is_some_and(|(a, b)| (a - b).abs() >= 0.005);
                                        if dragged {
                                            if let Some((a, b)) = this.chart_drag {
                                                this.chart_drag = None;
                                                this.apply_time_fraction(paint_domain, (a, b), cx);
                                            }
                                        } else {
                                            this.chart_drag = None;
                                            if let Some(thread) = thread_id
                                                && let Ok(guard) = up_origin.lock()
                                                && let Some(bounds) = *guard
                                            {
                                                let x =
                                                    f32::from(event.position.x - bounds.origin.x);
                                                let width = f32::from(bounds.size.width).max(1.);
                                                if let Some(time) =
                                                    timeline_sample_time(paint_domain, x / width)
                                                {
                                                    this.focus_timeline_sample(thread, time, cx);
                                                }
                                            }
                                        }
                                    }),
                                )
                                .child(
                                    canvas(
                                        move |bounds, _, _| {
                                            if let Ok(mut origin) = paint_origin.lock() {
                                                *origin = Some(bounds);
                                            }
                                        },
                                        move |bounds, _, window, _| {
                                            let scale = window.scale_factor();
                                            let highlight_filter =
                                                selected_ordinal.map(|_| highlights.as_ref());
                                            paint_activity_graph(
                                                window,
                                                bounds,
                                                scale,
                                                &samples,
                                                paint_domain,
                                                interval,
                                                highlight_filter,
                                                dark,
                                            );
                                            paint_timeline_samples(
                                                window,
                                                bounds,
                                                scale,
                                                &samples,
                                                paint_domain,
                                                interval,
                                                highlight_filter,
                                                dark,
                                            );
                                            let mut band = |from: f32, to: f32, fill: Rgba| {
                                                let (lo, hi) = if from <= to {
                                                    (from, to)
                                                } else {
                                                    (to, from)
                                                };
                                                if hi - lo <= 0.0 {
                                                    return;
                                                }
                                                let x = bounds.origin.x
                                                    + px(lo * f32::from(bounds.size.width));
                                                let width_band =
                                                    px((hi - lo) * f32::from(bounds.size.width));
                                                window.paint_quad(quad(
                                                    Bounds {
                                                        origin: point(
                                                            x,
                                                            bounds.origin.y
                                                                + px(TIMELINE_MARKER_HEIGHT),
                                                        ),
                                                        size: size(
                                                            width_band,
                                                            px(TIMELINE_ACTIVITY_HEIGHT),
                                                        ),
                                                    },
                                                    px(0.),
                                                    fill,
                                                    px(0.),
                                                    transparent_black(),
                                                    Default::default(),
                                                ));
                                            };
                                            if let Some((a, b)) = paint_drag_for_track {
                                                band(a, b, paint_activity.alpha(0.35));
                                            }
                                            if let Some((lo, hi)) = paint_selected {
                                                band(lo, hi, paint_activity.alpha(0.18));
                                            }
                                        },
                                    )
                                    .size_full(),
                                ),
                        ),
                );
            }
        }
        _ => {
            body = body.child(
                div()
                    .p(px(16.))
                    .text_size(px(studio::FONT_BODY))
                    .text_color(colors.secondary_text)
                    .child(if ws.timeline.is_none() {
                        lang.text(TextKey::CpuKpiPendingLoading)
                    } else {
                        lang.text(TextKey::CpuStackNoSamples)
                    }),
            );
        }
    }
    panel.child(body).into_any_element()
}

/// Absolute sample-time range as normalized fractions of a timeline domain.
pub(super) fn time_fraction_bounds(domain: (u64, u64), range: (f32, f32)) -> Option<(u64, u64)> {
    let (start, end) = domain;
    if start >= end || !range.0.is_finite() || !range.1.is_finite() {
        return None;
    }
    let low = f64::from(range.0.min(range.1).clamp(0.0, 1.0));
    let high = f64::from(range.0.max(range.1).clamp(0.0, 1.0));
    if low >= high {
        return None;
    }
    let span = end - start;
    let from = start
        .saturating_add((span as f64 * low) as u64)
        .min(end - 1);
    let to = start
        .saturating_add((span as f64 * high) as u64)
        .min(end)
        .max(from + 1);
    Some((from, to))
}

pub(super) fn time_range_fractions(
    domain: (u64, u64),
    start: Option<u64>,
    end: Option<u64>,
) -> Option<(f32, f32)> {
    if start.is_none() && end.is_none() {
        return None;
    }
    let (from, to) = domain;
    let span = to.saturating_sub(from) as f64;
    if span <= 0.0 {
        return None;
    }
    let lo = ((start.unwrap_or(from).saturating_sub(from)) as f64 / span).clamp(0.0, 1.0);
    let hi = ((end.unwrap_or(to).saturating_sub(from)) as f64 / span).clamp(0.0, 1.0);
    (hi > lo).then_some((lo as f32, hi as f32))
}

pub(super) fn timeline_handle(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let _ = ws;
    studio::resize_handle(colors)
        .id("cpu-timeline-handle")
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.begin_timeline_drag(f32::from(event.position.y), cx)
            }),
        )
        .into_any_element()
}
