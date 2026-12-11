use super::*;

pub(super) fn tab_row(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let lang = ws.language;
    let mut tabs = div().flex().items_center().gap(px(3.));
    for tab in CpuTab::ALL {
        let id = match tab {
            CpuTab::Overview => "cpu-tab-overview",
            CpuTab::Comparison => "cpu-tab-comparison",
            CpuTab::FlameGraph => "cpu-tab-flame",
            CpuTab::CallTree => "cpu-tab-call-tree",
            CpuTab::TopFunctions => "cpu-tab-top",
            CpuTab::StackChart => "cpu-tab-stack",
            CpuTab::MarkerChart => "cpu-tab-marker-chart",
            CpuTab::MarkerTable => "cpu-tab-marker-table",
        };
        tabs = tabs.child(
            studio::tab_button(id, tab.label(lang), ws.tab == tab, colors).on_click(cx.listener(
                move |this, _, window, cx| {
                    window.focus(&this.page_focus, cx);
                    this.switch_tab(tab, cx)
                },
            )),
        );
    }
    let details_label = if ws.details_visible {
        lang.text(TextKey::CpuWorkspaceHideDetails)
    } else {
        lang.text(TextKey::CpuWorkspaceShowDetails)
    };
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(studio::metrics::TAB_HEIGHT))
        .track_focus(&ws.page_focus)
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            match event.keystroke.key.to_ascii_lowercase().as_str() {
                "left" => this.cycle_tab(false, cx),
                "right" => this.cycle_tab(true, cx),
                _ => {}
            }
        }))
        .child(
            div()
                .id("cpu-tabs")
                .flex_1()
                .min_w_0()
                .overflow_x_scroll()
                .child(tabs),
        )
        .child(export_button(ws, colors, cx))
        .child(
            studio::text_button("cpu-details-toggle", details_label, true, false, colors).on_click(
                cx.listener(|this, _, _, cx| this.set_details_visible(!this.details_visible, cx)),
            ),
        )
        .into_any_element()
}

pub(super) fn export_button(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let lang = ws.language;
    let entity = cx.entity();
    let csv_label = lang.text(TextKey::CpuCopyCurrentQueryCsv).to_owned();
    let firefox_label = lang.text(TextKey::CpuExportFirefoxProfile).to_owned();
    let labels: Vec<(ExportKind, String)> = [
        ExportKind::ReportJson,
        ExportKind::Folded,
        ExportKind::Html,
        ExportKind::Pprof,
        ExportKind::SessionPackage,
    ]
    .into_iter()
    .map(|kind| (kind, kind.label(lang).to_owned()))
    .collect();
    let can_csv = !ws.busy && matches!(ws.tab, CpuTab::CallTree | CpuTab::TopFunctions);
    let can_save = !ws.busy && ws.session.is_some();
    let copy_entity = entity.clone();
    let firefox_entity = entity.clone();
    let export_entity = entity;
    studio::text_button(
        "cpu-export",
        lang.text(TextKey::CpuWorkspaceExport),
        can_csv || can_save,
        false,
        colors,
    )
    .dropdown_menu(move |menu, _, _| {
        let copy = copy_entity.clone();
        let firefox = firefox_entity.clone();
        let mut menu = menu.item(
            PopupMenuItem::new(csv_label.clone())
                .disabled(!can_csv)
                .on_click(move |_, _, cx| {
                    copy.update(cx, |this, cx| this.copy_csv(cx));
                }),
        );
        for (kind, label) in &labels {
            let kind = *kind;
            let entity = export_entity.clone();
            let enabled = can_save;
            menu = menu.item(
                PopupMenuItem::new(label.clone())
                    .disabled(!enabled)
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |this, cx| this.save_export(kind, cx));
                    }),
            );
        }
        menu.separator().item(
            PopupMenuItem::new(firefox_label.clone())
                .disabled(!can_save)
                .on_click(move |_, _, cx| {
                    firefox.update(cx, |this, cx| this.save_firefox(cx));
                }),
        )
    })
    .into_any_element()
}

pub(super) fn filter_toolbar(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let lang = ws.language;
    let direction = match ws.query.direction {
        Direction::Forward => lang.text(TextKey::CpuForward),
        Direction::Inverted => lang.text(TextKey::CpuInverted),
    };
    let weight = match ws.query.weight_type {
        WeightType::Samples => lang.text(TextKey::CpuSampleWeight),
        WeightType::EventCount => lang.text(TextKey::CpuEventWeight),
    };
    let thread = ws
        .query
        .thread_ids
        .first()
        .map(ToString::to_string)
        .unwrap_or_else(|| lang.text(TextKey::CpuAll).to_owned());
    let event = ws
        .query
        .event_types
        .first()
        .cloned()
        .unwrap_or_else(|| lang.text(TextKey::CpuAll).to_owned());
    let mut row = div()
        .id("cpu-filter-toolbar")
        .flex()
        .items_center()
        .gap(px(4.))
        .h(px(28.))
        .px(px(5.))
        .overflow_x_scroll()
        .bg(colors.toolbar)
        .child(
            studio::compact_text_button("cpu-direction", direction, !ws.busy, false, colors)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_direction(cx))),
        )
        .child(
            studio::compact_text_button("cpu-weight", weight, !ws.busy, false, colors)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_weight(cx))),
        )
        .child(
            div()
                .w(px(studio::metrics::HAIRLINE))
                .h(px(19.))
                .bg(colors.border),
        )
        .child(
            studio::compact_text_button(
                "cpu-thread",
                format!("{}: {}", lang.text(TextKey::CpuThread), thread),
                !ws.busy,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.cycle_thread(cx))),
        )
        .child(
            studio::compact_text_button(
                "cpu-event",
                format!("{}: {}", lang.text(TextKey::CpuEvent), event),
                !ws.busy,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.cycle_event(cx))),
        )
        .child(div().w(px(120.)).child(Input::new(&ws.start).h(px(22.))))
        .child(div().w(px(120.)).child(Input::new(&ws.end).h(px(22.))))
        .child(
            studio::compact_text_button(
                "cpu-time",
                lang.text(TextKey::CpuApplyTimeRange),
                !ws.busy,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.apply_time(cx))),
        );
    if ws.query.start.is_some() || ws.query.end.is_some() {
        row = row.child(
            studio::compact_text_button(
                "cpu-filter-reset-range",
                lang.text(TextKey::CpuWorkspaceResetRange),
                !ws.busy,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.reset_time_range(cx))),
        );
    }
    if ws.tab == CpuTab::FlameGraph {
        row = row
            .child(
                studio::compact_text_button(
                    "zoom-in",
                    lang.text(TextKey::CpuZoomIn),
                    !ws.busy,
                    false,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| this.zoom(true, cx))),
            )
            .child(
                studio::compact_text_button(
                    "zoom-out",
                    lang.text(TextKey::CpuZoomOut),
                    !ws.busy,
                    false,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| this.zoom(false, cx))),
            );
    }
    row.child(div().flex_1())
        .child(
            div()
                .text_size(px(studio::FONT_SUPPORTING))
                .text_color(colors.secondary_text)
                .whitespace_nowrap()
                .child(crate::studio::selectable(
                    lang.text(TextKey::CpuWorkspaceFilterStacks),
                )),
        )
        .child(div().w(px(220.)).child(Input::new(&ws.search).h(px(22.))))
        .into_any_element()
}

pub(super) fn breadcrumb(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let lang = ws.language;
    let mut row = div()
        .flex()
        .items_center()
        .gap(px(4.))
        .h(px(studio::metrics::BREADCRUMB_HEIGHT))
        .px(px(10.))
        .child(
            div()
                .text_size(px(studio::FONT_SUPPORTING))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors.secondary_text)
                .whitespace_nowrap()
                .child(crate::studio::selectable(
                    lang.text(TextKey::CpuWorkspaceSelectedPath),
                )),
        );
    let path = selected_path(ws);
    if path.is_empty() {
        row = row.child(
            div()
                .text_size(px(studio::FONT_SUPPORTING))
                .text_color(colors.secondary_text)
                .child(crate::studio::selectable(
                    lang.text(TextKey::CpuWorkspaceNoSelectionPath),
                )),
        );
    } else {
        let current = ws.row_selected.as_deref();
        for (index, (id, name)) in path.iter().enumerate() {
            if index > 0 {
                row = row.child(
                    div()
                        .text_size(px(studio::FONT_SUPPORTING))
                        .text_color(colors.secondary_text)
                        .child(crate::studio::selectable("›")),
                );
            }
            let is_current = current == Some(id.as_str());
            let target = id.clone();
            row = row.child(
                div()
                    .id(("cpu-crumb", index))
                    .cursor_pointer()
                    .px(px(2.))
                    .text_size(px(studio::FONT_SUPPORTING))
                    .text_color(if is_current {
                        colors.accent
                    } else {
                        colors.text
                    })
                    .when(is_current, |this| this.font_weight(FontWeight::SEMIBOLD))
                    .whitespace_nowrap()
                    .child(crate::studio::selectable(name.clone()))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.select_row(target.clone(), cx)),
                    ),
            );
        }
    }
    row.into_any_element()
}

pub(super) fn selected_path(ws: &CpuWorkspace) -> Vec<(String, String)> {
    let Some(selected) = ws.row_selected.as_deref() else {
        return ws
            .chart_selected
            .as_deref()
            .and_then(|id| ws.chart.as_ref()?.selected(id))
            .map(|block| vec![(block.id.clone(), block.label.clone())])
            .unwrap_or_default();
    };
    let Some(tree) = &ws.tree else {
        return Vec::new();
    };
    let by_id: std::collections::BTreeMap<&str, &QueryRow> =
        tree.rows.iter().map(|row| (row.id.as_str(), row)).collect();
    let mut path = Vec::new();
    let mut current = by_id.get(selected).copied();
    while let Some(row) = current {
        path.push((row.id.clone(), row.name.clone()));
        current = row
            .parent_id
            .as_deref()
            .and_then(|parent| by_id.get(parent).copied());
        if path.len() > 512 {
            break;
        }
    }
    path.reverse();
    path
}

pub(super) fn content_and_details(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    width: f32,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let content = analysis_content(ws, colors, cx);
    if !ws.details_visible {
        return div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(content)
            .into_any_element();
    }
    if width < 1000.0 {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().flex_1().min_h_0().flex().flex_col().child(content))
            .child(
                div()
                    .h(px(studio::metrics::NARROW_DETAILS_HEIGHT))
                    .flex_shrink_0()
                    .child(details_pane(ws, colors, cx)),
            )
            .into_any_element()
    } else {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .gap(px(6.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(content),
            )
            .child(
                div()
                    .w(px(studio::metrics::DETAILS_WIDTH))
                    .flex_shrink_0()
                    .child(details_pane(ws, colors, cx)),
            )
            .into_any_element()
    }
}

pub(super) fn analysis_content(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let mut column = div()
        .id("cpu-analysis-content")
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .gap(px(studio::metrics::CARD_GAP))
        .child(tab_row(ws, colors, cx));
    if ws.tab != CpuTab::Comparison {
        column = column
            .child(filter_toolbar(ws, colors, cx))
            .child(studio::divider(colors));
    }
    if ws.tab.is_call_stack() {
        column = column.child(breadcrumb(ws, colors, cx));
    }
    column
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .child(tab_content(ws, colors, cx)),
        )
        .into_any_element()
}

pub(super) fn tab_content(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    match ws.tab {
        CpuTab::Overview => overview_panel(ws, colors, cx),
        CpuTab::Comparison => comparison_panel(ws, colors),
        CpuTab::FlameGraph => chart_panel(ws, colors, cx),
        CpuTab::CallTree => call_tree_panel(ws, colors, cx),
        CpuTab::TopFunctions => top_functions_panel(ws, colors, cx),
        CpuTab::StackChart => stack_panel(ws, colors, cx),
        CpuTab::MarkerChart | CpuTab::MarkerTable => marker_panel(ws, colors),
    }
}

pub(super) fn comparison_panel(ws: &CpuWorkspace, colors: &StudioColors) -> AnyElement {
    let lang = ws.language;
    if ws.comparison_busy {
        return panel_message(ws, colors, lang.text(TextKey::CpuComparisonLoading));
    }
    let Some(comparison) = &ws.comparison else {
        return panel_message(ws, colors, lang.text(TextKey::CpuComparisonEmpty));
    };
    let mut column = div()
        .id("cpu-comparison")
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(6.))
        .p(px(8.));
    column = column.child(
        studio::section_title(lang.text(TextKey::CpuComparison), colors).child(
            crate::studio::selectable(format!(
                "{}  →  {}",
                comparison.baseline_label, comparison.current_label
            )),
        ),
    );
    let header = div()
        .w_full()
        .flex()
        .gap(px(8.))
        .text_size(px(studio::FONT_SUPPORTING))
        .text_color(colors.secondary_text)
        .child(div().flex_1().child(crate::studio::selectable("Function")))
        .child(div().w(px(88.)).child(crate::studio::selectable(
            lang.text(TextKey::CpuComparisonBaseline),
        )))
        .child(div().w(px(88.)).child(crate::studio::selectable(
            lang.text(TextKey::CpuComparisonCurrent),
        )))
        .child(div().w(px(88.)).child(crate::studio::selectable(
            lang.text(TextKey::CpuComparisonDelta),
        )));
    column = column.child(header).child(studio::divider(colors));
    if comparison.rows.is_empty() {
        return column
            .child(studio::supporting(
                lang.text(TextKey::CpuComparisonNoRows),
                colors,
            ))
            .into_any_element();
    }
    for row in &comparison.rows {
        let delta = i128::from(row.current) - i128::from(row.baseline);
        let delta_color = if delta > 0 {
            colors.accent
        } else if delta < 0 {
            colors.secondary_text
        } else {
            colors.text
        };
        column = column.child(
            div()
                .w_full()
                .flex()
                .gap(px(8.))
                .py(px(3.))
                .border_b_1()
                .border_color(colors.border)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(crate::studio::selectable(format!(
                            "{} · {}",
                            row.name, row.resource
                        ))),
                )
                .child(
                    div()
                        .w(px(88.))
                        .child(crate::studio::selectable(row.baseline.to_string())),
                )
                .child(
                    div()
                        .w(px(88.))
                        .child(crate::studio::selectable(row.current.to_string())),
                )
                .child(
                    div()
                        .w(px(88.))
                        .text_color(delta_color)
                        .child(crate::studio::selectable(format_signed_i128(delta))),
                ),
        );
    }
    column.into_any_element()
}

pub(super) fn format_signed_i128(value: i128) -> String {
    if value > 0 {
        format!("+{value}")
    } else {
        value.to_string()
    }
}

pub(super) fn panel_message(ws: &CpuWorkspace, colors: &StudioColors, text: &str) -> AnyElement {
    let _ = ws;
    div()
        .size_full()
        .p(px(16.))
        .text_size(px(studio::FONT_BODY))
        .text_color(colors.secondary_text)
        .child(crate::studio::selectable(text.to_owned()))
        .into_any_element()
}

pub(super) fn overview_panel(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let lang = ws.language;
    let Some(catalog) = &ws.catalog else {
        return panel_message(ws, colors, lang.text(TextKey::CpuKpiPendingNoSession));
    };
    let kpis = CpuKpis::from_workspace(ws);
    let mut column = div()
        .id("cpu-overview")
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(studio::metrics::PANEL_GAP));
    let metrics = [
        (
            lang.text(TextKey::CpuKpiSamples).to_owned(),
            format_count(kpis.sample_count),
        ),
        (
            lang.text(TextKey::CpuEventWeight).to_owned(),
            format_count(catalog.summary.total_event_count),
        ),
        (
            lang.text(TextKey::CpuKpiThreads).to_owned(),
            format_count(kpis.thread_count),
        ),
        (
            lang.text(TextKey::CpuDetailsLostRate).to_owned(),
            format_percent(kpis.lost_rate),
        ),
    ];
    let mut cards = div().flex().flex_wrap().gap(px(studio::metrics::CARD_GAP));
    for (index, (label, value)) in metrics.into_iter().enumerate() {
        cards = cards.child(
            studio::metric_card(
                ("cpu-overview-metric", index),
                label,
                value,
                colors.accent,
                colors,
            )
            .flex_1()
            .min_w(px(150.)),
        );
    }
    column = column.child(cards);
    column = column.child(data_quality_card(ws, colors));
    column = column.child(artifacts_card(ws, colors));
    column = column.child(studio::section_title(
        lang.text(TextKey::CpuOverviewTopThreads),
        colors,
    ));
    if catalog.threads.is_empty() {
        column = column.child(studio::supporting(
            lang.text(TextKey::CpuKpiUnavailable),
            colors,
        ));
    } else {
        for thread in catalog.threads.iter().take(OVERVIEW_ROW_LIMIT) {
            column = column.child(studio::dense_label(
                format!("{} · TID {}", thread.name, thread.id),
                colors.text,
            ));
        }
    }
    column = column.child(studio::section_title(
        lang.text(TextKey::CpuOverviewTopFunctions),
        colors,
    ));
    match &ws.overview_top {
        Some(page) if !page.rows.is_empty() => {
            for (index, row) in page.rows.iter().take(OVERVIEW_ROW_LIMIT).enumerate() {
                let id = row.id.clone();
                let name = row.name.clone();
                let inclusive = row.inclusive_weight.to_string();
                let own = row.self_weight.to_string();
                let line = lang.format(
                    TextKey::CpuOverviewFunctionRowFormat,
                    &[("name", &name), ("inclusive", &inclusive), ("own", &own)],
                );
                column = column.child(
                    div()
                        .id(("cpu-overview-function", index))
                        .cursor_pointer()
                        .px(px(4.))
                        .py(px(2.))
                        .rounded(px(studio::metrics::SMALL_RADIUS))
                        .text_size(px(studio::FONT_SUPPORTING))
                        .text_color(colors.text)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.row_selected = Some(id.clone());
                            this.switch_tab(CpuTab::TopFunctions, cx);
                        }))
                        .child(line),
                );
            }
        }
        _ => {
            column = column.child(studio::supporting(
                if ws.shared_busy {
                    lang.text(TextKey::CpuKpiPendingLoading)
                } else {
                    lang.text(TextKey::CpuKpiUnavailable)
                },
                colors,
            ));
        }
    }
    column.into_any_element()
}

pub(super) fn data_quality_card(ws: &CpuWorkspace, colors: &StudioColors) -> AnyElement {
    let lang = ws.language;
    let Some(catalog) = &ws.catalog else {
        return div().into_any_element();
    };
    let summary = &catalog.summary;
    studio::card(colors)
        .child(studio::section_title(
            lang.text(TextKey::CpuDetailsDataQuality),
            colors,
        ))
        .child(studio::dense_label(
            format!(
                "{}: {}",
                lang.text(TextKey::CpuLostSamples),
                format_count(summary.lost_sample_count)
            ),
            colors.text,
        ))
        .child(studio::dense_label(
            format!(
                "{}: {}",
                lang.text(TextKey::CpuDetailsReportedSamples),
                format_count(summary.reported_sample_count)
            ),
            colors.text,
        ))
        .child(studio::dense_label(
            format!(
                "{}: {}",
                lang.text(TextKey::CpuDetailsLostRate),
                format_percent(summary.lost_rate())
            ),
            colors.text,
        ))
        .child(studio::dense_label(
            format!(
                "{}: {}",
                lang.text(TextKey::CpuEvent),
                summary.event_types.len()
            ),
            colors.text,
        ))
        .into_any_element()
}

/// Imported-session evidence shown in the Overview panel (source identity,
/// size, durable association). Simpleperf protobuf carries no screenshots or
/// session package, so those artifact rows are intentionally absent.
pub(super) fn artifacts_card(ws: &CpuWorkspace, colors: &StudioColors) -> AnyElement {
    let lang = ws.language;
    let Some(catalog) = &ws.catalog else {
        return div().into_any_element();
    };
    let mut card = studio::card(colors)
        .child(studio::section_title(
            lang.text(TextKey::CpuDetailsSource),
            colors,
        ))
        .child(studio::dense_label(
            catalog.source_label.clone(),
            colors.text,
        ))
        .child(studio::dense_label(
            format!("SHA-256 {}", catalog.source_digest),
            colors.secondary_text,
        ))
        .child(studio::dense_label(
            lang.format(
                TextKey::ProfilerCpuByteCount,
                &[("bytes", &catalog.byte_length)],
            ),
            colors.secondary_text,
        ));
    card = match &ws.association {
        Some(binding) => card.child(studio::dense_label(
            format!("{} · g{}", binding.session_id, binding.generation),
            colors.secondary_text,
        )),
        None => card.child(studio::dense_label(
            lang.text(TextKey::CpuMemoryOnlyNoValidDurableAssociation),
            colors.secondary_text,
        )),
    };
    card.into_any_element()
}

pub(super) fn visible_row_indices(rows: &[QueryRow], collapsed: &BTreeSet<String>) -> Vec<usize> {
    let mut visible = Vec::new();
    let mut hidden_below: Option<usize> = None;
    for (index, row) in rows.iter().enumerate() {
        if let Some(depth) = hidden_below {
            if row.depth > depth {
                continue;
            }
            hidden_below = None;
        }
        if collapsed.contains(&row.id) {
            hidden_below = Some(row.depth);
        }
        visible.push(index);
    }
    visible
}

pub(super) fn table_value(text: impl Into<SharedString>, width: f32, color: Rgba) -> Div {
    call_tree::value(text, width, color)
}

pub(super) fn call_tree_panel(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let lang = ws.language;
    let Some(tree) = &ws.tree else {
        let message = if ws.busy {
            lang.text(TextKey::CpuKpiPendingLoading)
        } else {
            lang.text(TextKey::CpuKpiUnavailable)
        };
        return panel_message(ws, colors, message);
    };
    let visible = ws.tree_visible.len();
    let total = tree.rows.len();
    let mut count_label = format!("{visible} / {total}");
    if tree.truncated {
        count_label.push_str(" · ");
        count_label.push_str(lang.text(TextKey::CpuChartOutputOmittedBlocks));
    }
    let toolbar = div()
        .flex()
        .items_center()
        .gap(px(4.))
        .h(px(24.))
        .child(
            studio::compact_text_button(
                "call-tree-expand",
                lang.text(TextKey::CpuWorkspaceExpandAll),
                !ws.busy,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.expand_all(cx))),
        )
        .child(
            studio::compact_text_button(
                "call-tree-collapse",
                lang.text(TextKey::CpuWorkspaceCollapseAll),
                !ws.busy,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.collapse_all(cx))),
        )
        .child(div().flex_1())
        .child(studio::dense_label(count_label, colors.secondary_text));
    let header = call_tree::header(
        [
            format!("{} %", lang.text(TextKey::CpuCallTreeTotal)).into(),
            lang.text(TextKey::CpuDetailsInclusive).into(),
            lang.text(TextKey::CpuDetailsSelf).into(),
            lang.text(TextKey::CpuKpiSamples).into(),
            lang.text(TextKey::CpuCallTreeFunction).into(),
        ],
        colors,
    );
    // One horizontal scroller owns the header and the rows together so they stay
    // aligned while the tree pans sideways; the rows keep their own vertical
    // virtual list inside it. The content width is the longest rendered row so
    // deep or long names are reachable instead of being permanently clipped.
    let content_width = ws.tree_content_width;
    let list = v_virtual_list(
        cx.entity(),
        "cpu-call-tree-rows",
        ws.tree_sizes.clone(),
        move |ws, range, _window, cx| ws.call_tree_rows(range, cx),
    )
    // The virtual list scrolls vertically only; the horizontal scroller that
    // also owns the header pans it sideways.
    .track_scroll(&ws.tree_scroll);
    div()
        .size_full()
        .flex()
        .flex_col()
        .gap(px(6.))
        .children(if ws.transforms.is_empty() {
            None
        } else {
            Some(transform_bar(ws, colors, cx))
        })
        .child(toolbar)
        .child(
            call_tree::panel(colors)
                .id("cpu-call-tree")
                .track_focus(&ws.tree_focus)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    this.handle_call_tree_key(event, window, cx);
                }))
                .child(
                    div()
                        .id("cpu-call-tree-hscroll")
                        .absolute()
                        .inset_0()
                        .overflow_x_scroll()
                        .restrict_scroll_to_axis()
                        .track_scroll(&ws.tree_h_scroll)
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
                        .top(px(CALL_TREE_HEADER_HEIGHT))
                        .bottom(px(0.))
                        .right(px(0.))
                        .child(
                            Scrollbar::new(&ws.tree_scroll)
                                .id("cpu-call-tree-scrollbar-vertical")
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
                            Scrollbar::new(&ws.tree_h_scroll)
                                .id("cpu-call-tree-scrollbar-horizontal")
                                .axis(ScrollbarAxis::Horizontal)
                                .viewport_from_layout(),
                        ),
                ),
        )
        .into_any_element()
}

/// Header row height, used only to keep the vertical scrollbar below it.
pub(super) const CALL_TREE_HEADER_HEIGHT: f32 = call_tree::HEADER_HEIGHT;
#[cfg(test)]
pub(super) const CALL_TREE_CATEGORY_SWATCH_SIZE: f32 = call_tree::CATEGORY_SWATCH_SIZE;
#[cfg(test)]
pub(super) const CALL_TREE_CATEGORY_SWATCH_MARGIN: f32 = call_tree::CATEGORY_SWATCH_MARGIN;

pub(super) fn call_tree_content_width(rows: &[QueryRow]) -> f32 {
    rows.iter()
        .map(|row| {
            call_tree::row_content_width(
                row.depth,
                row.name.chars().count(),
                row.resource.chars().count(),
            )
        })
        .fold(0.0, f32::max)
}

pub(super) fn call_tree_category_swatch(dark: bool, name: &str, resource: &str) -> Div {
    call_tree::category_swatch(dark, name, resource)
}

pub(super) fn top_functions_panel(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let lang = ws.language;
    let Some(page) = &ws.top else {
        let message = if ws.busy {
            lang.text(TextKey::CpuKpiPendingLoading)
        } else {
            lang.text(TextKey::CpuKpiUnavailable)
        };
        return panel_message(ws, colors, message);
    };
    let total_weight = match ws.query.weight_type {
        WeightType::Samples => ws
            .catalog
            .as_ref()
            .map_or(0, |catalog| catalog.summary.sample_count),
        WeightType::EventCount => ws
            .catalog
            .as_ref()
            .map_or(0, |catalog| catalog.summary.total_event_count),
    };
    let offset = page.offset;
    let end = offset.saturating_add(page.rows.len());
    let range = format!(
        "{}–{} / {}",
        if page.total == 0 { 0 } else { offset + 1 },
        end,
        page.total
    );
    let mut sort_row = div().flex().items_center().gap(px(4.)).h(px(24.));
    let sorts: [(TopSort, TextKey, &'static str); 6] = [
        (
            TopSort::SelfWeight,
            TextKey::CpuDetailsSelf,
            "top-sort-self",
        ),
        (
            TopSort::InclusiveWeight,
            TextKey::CpuDetailsInclusive,
            "top-sort-inclusive",
        ),
        (
            TopSort::SampleCount,
            TextKey::CpuKpiSamples,
            "top-sort-samples",
        ),
        (
            TopSort::ThreadCount,
            TextKey::CpuKpiThreads,
            "top-sort-threads",
        ),
        (
            TopSort::SymbolName,
            TextKey::CpuCallTreeFunction,
            "top-sort-symbol",
        ),
        (TopSort::FilePath, TextKey::CpuCallTreePath, "top-sort-path"),
    ];
    for (sort, label, id) in sorts {
        sort_row = sort_row.child(
            studio::compact_text_button(
                id,
                lang.text(label),
                !ws.busy,
                ws.top_sort == sort,
                colors,
            )
            .on_click(cx.listener(move |this, _, _, cx| this.set_top_sort(sort, cx))),
        );
    }
    sort_row = sort_row.child(div().flex_1()).child(
        studio::compact_text_button(
            "top-sort-order",
            if ws.top_descending {
                lang.text(TextKey::CpuWorkspaceSortDescending)
            } else {
                lang.text(TextKey::CpuWorkspaceSortAscending)
            },
            !ws.busy,
            false,
            colors,
        )
        .on_click(cx.listener(|this, _, _, cx| this.toggle_top_order(cx))),
    );
    let toolbar = div()
        .flex()
        .items_center()
        .gap(px(4.))
        .h(px(24.))
        .child(div().flex_1())
        .child(studio::dense_label(range, colors.secondary_text))
        .child(
            studio::compact_text_button(
                "top-prev",
                lang.text(TextKey::CommonPrevious),
                !ws.busy && offset > 0,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.page_by(false, cx))),
        )
        .child(
            studio::compact_text_button(
                "top-next",
                lang.text(TextKey::CommonNext),
                !ws.busy && end < page.total,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.page_by(true, cx))),
        );
    let header = studio::table_header_row(colors)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(studio::FONT_SUPPORTING))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors.secondary_text)
                .child(crate::studio::selectable(
                    lang.text(TextKey::CpuReportTopFunctionsTableFunction),
                )),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(studio::FONT_SUPPORTING))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors.secondary_text)
                .child(crate::studio::selectable(
                    lang.text(TextKey::CpuReportTopFunctionsTablePath),
                )),
        )
        .child(studio::table_header_cell(
            Some(110.),
            lang.text(TextKey::CpuDetailsTotalShare),
            colors,
        ))
        .child(studio::table_header_cell(
            Some(80.),
            lang.text(TextKey::CpuDetailsInclusive),
            colors,
        ))
        .child(studio::table_header_cell(
            Some(80.),
            lang.text(TextKey::CpuDetailsSelf),
            colors,
        ))
        .child(studio::table_header_cell(
            Some(64.),
            lang.text(TextKey::CpuKpiSamples),
            colors,
        ))
        .child(studio::table_header_cell(
            Some(64.),
            lang.text(TextKey::CpuKpiThreads),
            colors,
        ))
        .child(studio::table_header_cell(
            Some(150.),
            lang.text(TextKey::CpuReportTopFunctionsTableActions),
            colors,
        ));
    let mut list = div()
        .id("cpu-top-functions")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .track_focus(&ws.tree_focus)
        .track_scroll(&ws.top_scroll)
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            this.handle_top_functions_key(event, window, cx);
        }));
    for (index, row) in page.rows.iter().enumerate() {
        let selected = ws.row_selected.as_deref() == Some(row.id.as_str());
        let share = if total_weight > 0 {
            row.inclusive_weight as f64 / total_weight as f64
        } else {
            0.0
        };
        let select_id = row.id.clone();
        let path_symbol = row.name.clone();
        let flame_symbol = row.name.clone();
        list = list.child(
            div()
                .id(("cpu-top-row", index))
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .py(px(7.))
                .bg(if selected {
                    colors.accent.alpha(0.16)
                } else {
                    rgba(0x00000000)
                })
                .border_b_1()
                .border_color(colors.border)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    window.focus(&this.tree_focus, cx);
                    this.select_row(select_id.clone(), cx)
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(studio::FONT_SUPPORTING))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(colors.text)
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(row.name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(studio::FONT_SUPPORTING))
                        .text_color(colors.secondary_text)
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(row.resource.clone()),
                )
                .child(
                    div()
                        .w(px(110.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            div()
                                .w(px(44.))
                                .text_size(px(studio::FONT_SUPPORTING))
                                .text_color(colors.text)
                                .child(format_percent(share)),
                        )
                        .child(
                            div()
                                .w(px(40.))
                                .h(px(4.))
                                .rounded(px(2.))
                                .bg(colors.toolbar)
                                .child(
                                    div()
                                        .h(px(4.))
                                        .w(px(40.0 * share.clamp(0.0, 1.0) as f32))
                                        .rounded(px(2.))
                                        .bg(colors.accent),
                                ),
                        ),
                )
                .child(table_value(
                    format_count(row.inclusive_weight),
                    80.,
                    colors.text,
                ))
                .child(table_value(format_count(row.self_weight), 80., colors.text))
                .child(table_value(
                    format_count(row.sample_count),
                    64.,
                    colors.text,
                ))
                .child(table_value(
                    format_count(row.thread_count as u64),
                    64.,
                    colors.text,
                ))
                .child(
                    div()
                        .w(px(150.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            studio::compact_text_button(
                                ("cpu-top-path", index),
                                lang.text(TextKey::CpuCallTreePath),
                                !ws.busy,
                                false,
                                colors,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.focus_in_call_tree(path_symbol.clone(), cx)
                                },
                            )),
                        )
                        .child(
                            studio::compact_text_button(
                                ("cpu-top-flame", index),
                                lang.text(TextKey::CpuCallTreeFlame),
                                !ws.busy,
                                false,
                                colors,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| this.focus_in_flame(flame_symbol.clone(), cx),
                            )),
                        ),
                ),
        );
    }
    div()
        .size_full()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(sort_row)
        .child(toolbar)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .bg(colors.panel)
                .border_1()
                .border_color(colors.border)
                .rounded(px(studio::metrics::PANEL_RADIUS))
                .overflow_hidden()
                .child(header)
                .child(list),
        )
        .into_any_element()
}

pub(super) fn selected_chart_block(ws: &CpuWorkspace) -> Option<&ChartBlock> {
    let frame = ws.chart.as_ref()?;
    let id = ws.chart_selected.as_deref()?;
    frame.blocks.iter().find(|block| block.id == id)
}
