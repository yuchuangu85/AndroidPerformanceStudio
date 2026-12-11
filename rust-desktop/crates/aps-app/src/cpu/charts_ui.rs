use super::*;

pub(super) fn chart_panel(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let lang = ws.language;
    let frame = ws.chart.clone();
    let mut note = div().flex().items_center().gap(px(6.)).child(
        div()
            .text_size(px(studio::FONT_SUPPORTING))
            .text_color(colors.secondary_text)
            .child(crate::studio::selectable(
                lang.text(TextKey::CpuWidthIsStatisticalWeightNotTime),
            )),
    );
    if ws.zoom_start > 0.0 || ws.zoom_end < 1.0 {
        note = note.child(div().flex_1()).child(
            studio::compact_text_button(
                "cpu-flame-reset-range",
                lang.text(TextKey::CpuWorkspaceResetRange),
                !ws.busy,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.reset_zoom(cx))),
        );
    } else {
        note = note.child(div().flex_1());
    }
    let mut column = div().size_full().flex().flex_col().gap(px(4.));
    if !ws.transforms.is_empty() {
        column = column.child(transform_bar(ws, colors, cx));
    }
    column = column.child(note);
    if let Some(frame) = frame.as_ref().filter(|frame| frame.truncated) {
        column = column.child(div().text_size(px(studio::FONT_SUPPORTING)).child(
            crate::studio::selectable(format!(
                "{} {}",
                lang.text(TextKey::CpuChartOutputOmittedBlocks),
                frame.omitted_blocks
            )),
        ));
    }
    column = column.child(chart_scroll(
        ws,
        frame,
        ChartMode::Flame,
        colors,
        cx,
        if ws.busy {
            Some(lang.text(TextKey::CpuKpiPendingLoading))
        } else if ws.chart.is_none() {
            Some(lang.text(TextKey::CpuKpiUnavailable))
        } else {
            None
        },
    ));
    column.into_any_element()
}

pub(super) fn stack_panel(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let lang = ws.language;
    let frame = ws.chart.clone();
    let mut column = div().size_full().flex().flex_col().gap(px(4.));
    let message = if ws.busy {
        Some(lang.text(TextKey::CpuKpiPendingLoading))
    } else if frame.is_none() {
        Some(lang.text(TextKey::CpuStackNoSamples))
    } else if frame.as_ref().is_some_and(|frame| frame.blocks.is_empty()) {
        Some(lang.text(TextKey::CpuStackNoBlocks))
    } else {
        None
    };
    column = column.child(chart_scroll(
        ws,
        frame,
        ChartMode::Stack,
        colors,
        cx,
        message,
    ));
    if let Some(block) = selected_chart_block(ws) {
        column = column.child(
            div()
                .px(px(8.))
                .py(px(4.))
                .bg(colors.section_background)
                .rounded(px(studio::metrics::SMALL_RADIUS))
                .text_size(px(studio::FONT_SUPPORTING))
                .text_color(colors.text)
                .child(crate::studio::selectable(format!(
                    "{} · {} {} · {} {}",
                    block.label,
                    lang.text(TextKey::CpuKpiSamples),
                    block.sample_count,
                    lang.text(TextKey::CpuDetailsInclusive),
                    block.inclusive_weight
                ))),
        );
    }
    column.into_any_element()
}

pub(super) fn marker_panel(ws: &CpuWorkspace, colors: &StudioColors) -> AnyElement {
    panel_message(ws, colors, ws.language.text(TextKey::CpuMarkerNotCollected))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ChartMode {
    Flame,
    Stack,
}

pub(super) fn transform_label(lang: Language, op: &TransformOp) -> String {
    match op {
        TransformOp::Focus(name) => lang.format(TextKey::CpuTransformFocusChip, &[("name", name)]),
        TransformOp::Merge(name) => lang.format(TextKey::CpuTransformMergeChip, &[("name", name)]),
        TransformOp::Collapse(name) => {
            lang.format(TextKey::CpuTransformCollapseChip, &[("name", name)])
        }
        TransformOp::Drop(name) => lang.format(TextKey::CpuTransformDropChip, &[("name", name)]),
        TransformOp::CollapseRecursion => lang.text(TextKey::CpuTransformRecursionChip).to_owned(),
    }
}

pub(super) fn transform_bar(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let lang = ws.language;
    let mut row = div()
        .flex()
        .items_center()
        .gap(px(4.))
        .h(px(24.))
        .child(studio::dense_label(
            lang.text(TextKey::CpuTransformTitle),
            colors.secondary_text,
        ));
    for (index, op) in ws.transforms.iter().enumerate() {
        row = row.child(
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .h(px(20.))
                .px(px(6.))
                .rounded(px(10.))
                .bg(colors.section_background)
                .border_1()
                .border_color(colors.border)
                .child(
                    div()
                        .text_size(px(studio::FONT_SUPPORTING))
                        .text_color(colors.text)
                        .whitespace_nowrap()
                        .child(transform_label(lang, op)),
                )
                .child(
                    div()
                        .id(("cpu-transform-remove", index))
                        .w(px(14.))
                        .flex_shrink_0()
                        .cursor_pointer()
                        .text_size(px(studio::FONT_SUPPORTING))
                        .text_color(colors.secondary_text)
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.remove_transform(index, cx)),
                        )
                        .child(crate::studio::selectable("×")),
                ),
        );
    }
    row.child(div().flex_1())
        .child(
            studio::compact_text_button(
                "cpu-transform-reset",
                lang.text(TextKey::CpuTransformReset),
                true,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.reset_transforms(cx))),
        )
        .into_any_element()
}

pub(super) fn chart_scroll(
    ws: &CpuWorkspace,
    frame: Option<ChartFrame>,
    mode: ChartMode,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
    message: Option<&str>,
) -> AnyElement {
    let viewport = chart_viewport_size(ws);
    let background = firefox_chart_background(colors.dark);
    let tooltip = ws
        .chart_hover
        .as_deref()
        .and_then(|id| frame.as_ref().and_then(|frame| frame.selected(id)))
        .map(|block| chart_tooltip(ws, block, colors, ws.chart_hover_position, viewport));
    let menu = ws.chart_menu.as_ref().and_then(|(x, y, id)| {
        frame
            .as_ref()
            .and_then(|frame| frame.selected(id))
            .map(|block| chart_context_menu(ws, block, (*x, *y), colors, cx))
    });
    let workspace = cx.entity();
    let colors = *colors;
    let message = message
        .unwrap_or(ws.language.text(TextKey::CpuKpiUnavailable))
        .to_owned();
    // Build the scroll content only once its current viewport is known. Paint,
    // labels and hit testing then share the same geometry from the first frame.
    let scroller = canvas(
        move |bounds, window, cx| {
            let mut scroller = workspace.update(cx, |ws, cx| {
                let content = match frame {
                    Some(frame) if mode == ChartMode::Flame || !frame.blocks.is_empty() => {
                        let dimensions = chart_content_size(bounds.size, frame.height_px);
                        if std::mem::take(&mut ws.chart_reset_scroll) {
                            ws.chart_scroll.set_offset(chart_initial_offset(
                                mode,
                                dimensions,
                                bounds.size,
                            ));
                        }
                        chart_canvas(ws, frame, mode, dimensions, &colors, cx)
                    }
                    _ => div()
                        .id("cpu-chart")
                        .size_full()
                        .child(panel_message(ws, &colors, &message))
                        .into_any_element(),
                };
                div()
                    .id("cpu-chart-scroll")
                    .w(bounds.size.width)
                    .h(bounds.size.height)
                    .overflow_scroll()
                    .track_scroll(&ws.chart_scroll)
                    .bg(background)
                    .child(content)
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
    let mut root = div().relative().flex_1().min_h_0().w_full().child(scroller);
    if let Some(tooltip) = tooltip {
        root = root.child(tooltip);
    }
    if let Some(menu) = menu {
        root = root.child(menu);
    }
    root.into_any_element()
}

pub(super) fn chart_content_size(viewport: Size<Pixels>, graph_height: f32) -> Size<Pixels> {
    flame_graph::content_size(viewport, graph_height)
}

pub(super) fn chart_initial_offset(
    mode: ChartMode,
    content: Size<Pixels>,
    viewport: Size<Pixels>,
) -> Point<Pixels> {
    if mode == ChartMode::Flame {
        flame_graph::initial_offset(content, viewport)
    } else {
        point(px(0.), px(0.))
    }
}

pub(super) fn flame_box_rect(
    block: &ChartBlock,
    frame_width: f32,
    display_width: f32,
    display_height: f32,
    graph_height: f32,
    scale: f32,
) -> (f32, f32, f32, f32) {
    flame_graph::box_rect(
        Bounds {
            origin: point(block.x, block.y),
            size: size(block.width, block.height),
        },
        frame_width,
        display_width,
        display_height,
        graph_height,
        scale,
    )
}

/// Official Stack Chart boxes floor the left edge, ceil the width, add a 0.4
/// device-pixel translucent border column and leave one CSS pixel between rows.
pub(super) fn stack_box_rect(
    block: &ChartBlock,
    frame_width: f32,
    display_width: f32,
    scale: f32,
) -> (f32, f32, f32, f32) {
    let left = block.x / frame_width * display_width;
    let scale = scale.max(1.);
    let left = (left * scale).floor();
    let width = (block.width / frame_width * display_width * scale)
        .ceil()
        .max(1.);
    let top = (block.y * scale).round();
    (
        left / scale,
        top / scale,
        (width + 0.4) / scale,
        (block.height - 1.).max(1.),
    )
}

pub(super) fn chart_frame_point(
    x: f32,
    y: f32,
    display_width: f32,
    frame_width: f32,
    graph_height: f32,
    top_offset: f32,
    flame: bool,
) -> (f32, f32) {
    let frame_x = x * frame_width / display_width.max(1.);
    if flame {
        (frame_x, (graph_height - (y - top_offset) - 1.).max(0.))
    } else {
        (frame_x, y)
    }
}

pub(super) fn block_color(
    colors: &StudioColors,
    block: &ChartBlock,
    selected: bool,
    hovered: bool,
    search_match: bool,
) -> Rgba {
    if block.kind != ChartBlockKind::Function {
        return colors.accent.alpha(if colors.dark { 0.45 } else { 0.35 });
    }
    if search_match {
        return colors
            .accent
            .blend(rgb(0xffffff).alpha(if colors.dark { 0.30 } else { 0.10 }));
    }
    flame_graph::function_color(
        colors.dark,
        &block.label,
        &block.resource,
        selected || hovered,
    )
}

pub(super) fn chart_canvas(
    ws: &CpuWorkspace,
    frame: ChartFrame,
    mode: ChartMode,
    dimensions: Size<Pixels>,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let colors = *colors;
    let origin = Arc::new(Mutex::new(Point::default()));
    let paint_origin = origin.clone();
    let down_origin = origin.clone();
    let move_origin = origin.clone();
    let up_origin = origin.clone();
    let menu_origin = origin.clone();
    let display_width = f32::from(dimensions.width).max(1.0);
    let display_height = f32::from(dimensions.height).max(1.0);
    let frame_width = frame.width_px.max(1.0);
    let graph_height = frame.height_px;
    let flame = mode == ChartMode::Flame;
    let top_offset = if flame {
        (display_height - graph_height).max(0.0)
    } else {
        0.0
    };
    let width = display_width;
    let height = display_height;
    let selected = ws.chart_selected.clone();
    let hovered = ws.chart_hover.clone();
    let search = ws.search.read(cx).value().to_lowercase().to_string();
    let drag = ws.chart_drag;
    let selected_range = match mode {
        ChartMode::Stack => sample_range_fractions(&frame, ws.query.start, ws.query.end),
        ChartMode::Flame => None,
    };
    let domain = frame.domain.clone();
    let paint_frame = frame.clone();
    let hit_frame_move = frame.clone();
    let hit_frame_up = frame.clone();
    let hit_frame_menu = frame.clone();
    let paint_selected = selected.clone();
    let paint_hovered = hovered.clone();
    let paint_search = search.clone();
    let paint_drag = drag;
    let paint_range = selected_range;
    let mut container = div()
        .id("cpu-chart")
        .relative()
        .w(px(width))
        .h(px(height))
        .overflow_hidden()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                let Ok(origin) = down_origin.lock() else {
                    return;
                };
                let x = f32::from(event.position.x - origin.x);
                if x.is_finite() && x >= 0.0 && x <= width {
                    this.begin_chart_drag((x / width).clamp(0.0, 1.0), cx);
                }
            }),
        )
        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            let Ok(origin) = move_origin.lock() else {
                return;
            };
            let x = f32::from(event.position.x - origin.x);
            let y = f32::from(event.position.y - origin.y);
            if this.chart_drag.is_some() {
                this.update_chart_drag((x / width).clamp(0.0, 1.0), cx);
            } else {
                let (fx, fy) =
                    chart_frame_point(x, y, width, frame_width, graph_height, top_offset, flame);
                let hit = hit_frame_move
                    .hit_test(fx, fy)
                    .map(|block| block.id.clone());
                this.update_chart_hover(hit, Some((x, y)), cx);
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseUpEvent, _, cx| {
                let Ok(origin) = up_origin.lock() else {
                    return;
                };
                let x = f32::from(event.position.x - origin.x);
                let y = f32::from(event.position.y - origin.y);
                let dragged = this.chart_drag.is_some_and(|(a, b)| (a - b).abs() >= 0.005);
                if dragged {
                    this.commit_chart_drag(cx);
                } else {
                    this.chart_drag = None;
                    let (fx, fy) = chart_frame_point(
                        x,
                        y,
                        width,
                        frame_width,
                        graph_height,
                        top_offset,
                        flame,
                    );
                    this.chart_selected =
                        hit_frame_up.hit_test(fx, fy).map(|block| block.id.clone());
                    cx.notify();
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                let Ok(origin) = menu_origin.lock() else {
                    return;
                };
                let x = f32::from(event.position.x - origin.x);
                let y = f32::from(event.position.y - origin.y);
                let (fx, fy) =
                    chart_frame_point(x, y, width, frame_width, graph_height, top_offset, flame);
                if let Some(block) = hit_frame_menu.hit_test(fx, fy) {
                    this.open_chart_menu((x, y), block.id.clone(), cx);
                }
            }),
        )
        .on_mouse_exit(cx.listener(|this, _, _, cx| this.update_chart_hover(None, None, cx)))
        .child(
            canvas(
                move |bounds, _, _| {
                    if let Ok(mut origin) = paint_origin.lock() {
                        *origin = bounds.origin;
                    }
                },
                move |bounds, _, window, _| {
                    let scale = window.scale_factor();
                    for block in &paint_frame.blocks {
                        let (x, y, box_width, box_height) = if flame {
                            flame_box_rect(block, frame_width, width, height, graph_height, scale)
                        } else {
                            stack_box_rect(block, frame_width, width, scale)
                        };
                        if box_width <= 0.0 || box_height <= 0.0 || y >= height {
                            continue;
                        }
                        let search_match = !paint_search.is_empty()
                            && block.kind == ChartBlockKind::Function
                            && block.label.to_lowercase().contains(&paint_search);
                        window.paint_quad(quad(
                            Bounds {
                                origin: point(bounds.origin.x + px(x), bounds.origin.y + px(y)),
                                size: size(px(box_width), px(box_height)),
                            },
                            px(0.),
                            block_color(
                                &colors,
                                block,
                                paint_selected.as_deref() == Some(block.id.as_str()),
                                paint_hovered.as_deref() == Some(block.id.as_str()),
                                search_match,
                            ),
                            px(0.),
                            transparent_black(),
                            Default::default(),
                        ));
                    }
                    if !flame {
                        let border = if colors.dark {
                            rgb(0x38383d)
                        } else {
                            rgb(0xd7d7db)
                        };
                        for x in [0.0, (width - 1.0).max(0.0)] {
                            window.paint_quad(quad(
                                Bounds {
                                    origin: point(bounds.origin.x + px(x), bounds.origin.y),
                                    size: size(px(1.), px(height)),
                                },
                                px(0.),
                                border,
                                px(0.),
                                transparent_black(),
                                Default::default(),
                            ));
                        }
                    }
                    let mut paint_band = |from: f32, to: f32, fill: Rgba| {
                        let (lo, hi) = if from <= to { (from, to) } else { (to, from) };
                        if hi - lo <= 0.0 {
                            return;
                        }
                        let x = bounds.origin.x + px(lo * width);
                        let band = px((hi - lo) * width);
                        window.paint_quad(quad(
                            Bounds {
                                origin: point(x, bounds.origin.y),
                                size: size(band, px(height)),
                            },
                            px(0.),
                            fill,
                            px(0.),
                            transparent_black(),
                            Default::default(),
                        ));
                    };
                    if let Some((a, b)) = paint_drag {
                        paint_band(a, b, colors.accent.alpha(0.18));
                    }
                    if let Some((lo, hi)) = paint_range {
                        paint_band(lo as f32, hi as f32, colors.accent.alpha(0.10));
                    }
                },
            )
            .size_full(),
        );
    let _ = &domain;
    let mut labels = 0usize;
    for block in &frame.blocks {
        if labels >= MAX_CHART_LABELS {
            break;
        }
        let (left, top, label_width, label_height) = if flame {
            (
                block.x / frame_width * width,
                top_offset + graph_height - block.y - block.height,
                block.width / frame_width * width,
                block.height,
            )
        } else {
            (
                block.x / frame_width * width,
                block.y,
                block.width / frame_width * width,
                block.height,
            )
        };
        let minimum_width = if flame {
            flame_graph::MIN_LABEL_WIDTH
        } else {
            24.0
        };
        if top >= height || label_width < minimum_width || label_height < 11.0 {
            continue;
        }
        labels += 1;
        let selected_block = selected.as_deref() == Some(block.id.as_str());
        let hovered_block = hovered.as_deref() == Some(block.id.as_str());
        let search_match = !search.is_empty()
            && block.kind == ChartBlockKind::Function
            && block.label.to_lowercase().contains(&search);
        let label = if block.label.is_empty() {
            block.id.clone()
        } else {
            block.label.clone()
        };
        let text_color = firefox_chart_text_color(
            colors.dark,
            &block.label,
            &block.resource,
            selected_block || hovered_block || search_match,
        );
        container = container.child(flame_graph::label(
            label,
            (left, top, label_width, label_height),
            text_color,
        ));
    }
    container.into_any_element()
}

/// Converts an absolute sample-time range into normalized fractions of the
/// chart's sample-point domain, clamped to the visible frame.
pub(super) fn sample_range_fractions(
    frame: &ChartFrame,
    start: Option<u64>,
    end: Option<u64>,
) -> Option<(f64, f64)> {
    let ChartDomain::SamplePoints {
        start_nanos,
        end_nanos,
    } = frame.domain
    else {
        return None;
    };
    let span = end_nanos.saturating_sub(start_nanos) as f64;
    if span <= 0.0 {
        return None;
    }
    let from = start.unwrap_or(start_nanos);
    let to = end.unwrap_or(end_nanos);
    let lo = ((from.saturating_sub(start_nanos)) as f64 / span).clamp(0.0, 1.0);
    let hi = ((to.saturating_sub(start_nanos)) as f64 / span).clamp(0.0, 1.0);
    (hi > lo).then_some((lo, hi))
}

/// Anchor-positioned flame-graph context menu with the actions the engine can
/// support without a synthetic transform model: zoom focus, cross-tab focus,
/// indexed source navigation, copy and range reset.
pub(super) fn chart_context_menu(
    ws: &CpuWorkspace,
    block: &ChartBlock,
    position: (f32, f32),
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let lang = ws.language;
    let label = block.label.clone();
    let resource = block.resource.clone();
    let block_id = block.id.clone();
    let focus_label = lang.text(TextKey::CpuContextFocus).to_owned();
    let call_tree_label = lang.text(TextKey::CpuCallTree).to_owned();
    let source_label = lang.text(TextKey::CpuDetailsOpenSource).to_owned();
    let copy_label = lang.text(TextKey::CpuWorkspaceCopySymbol).to_owned();
    let reset_label = lang.text(TextKey::CpuWorkspaceResetRange).to_owned();
    let close_label = lang.text(TextKey::CpuContextClose).to_owned();
    let can_focus = ws.tab == CpuTab::FlameGraph;
    let can_reset = ws.zoom_start > 0.0 || ws.zoom_end < 1.0;
    let focus_symbol = label.clone();
    let source_symbol = label.clone();
    let source_resource = resource.clone();
    let copy_symbol = label.clone();
    let disassemble_symbol = label.clone();
    let disassemble_resource = resource.clone();
    let mut menu = div()
        .absolute()
        .left(px((position.0 + 8.0).max(4.0)))
        .top(px((position.1 + 8.0).max(4.0)))
        .w(px(190.))
        .flex()
        .flex_col()
        .gap(px(3.))
        .p(px(6.))
        .bg(colors.panel)
        .border_1()
        .border_color(colors.border)
        .rounded(px(studio::metrics::PANEL_RADIUS))
        .child(
            div()
                .text_size(px(studio::FONT_SUPPORTING))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors.text)
                .whitespace_nowrap()
                .text_ellipsis()
                .child(crate::studio::selectable(label.clone())),
        );
    if can_focus {
        menu = menu.child(
            studio::compact_text_button("cpu-chart-menu-focus", focus_label, true, false, colors)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close_chart_menu(cx);
                    this.focus_flame_block(block_id.clone(), cx);
                })),
        );
    }
    let transform_ops = [
        (
            TransformOp::Focus(label.clone()),
            TextKey::CpuTransformFocus,
            "cpu-chart-menu-transform-focus",
        ),
        (
            TransformOp::Merge(label.clone()),
            TextKey::CpuTransformMerge,
            "cpu-chart-menu-transform-merge",
        ),
        (
            TransformOp::Collapse(label.clone()),
            TextKey::CpuTransformCollapse,
            "cpu-chart-menu-transform-collapse",
        ),
        (
            TransformOp::Drop(label.clone()),
            TextKey::CpuTransformDrop,
            "cpu-chart-menu-transform-drop",
        ),
    ];
    for (op, key, id) in transform_ops {
        let applied = ws.transforms.contains(&op);
        let op_for_click = op.clone();
        menu = menu.child(
            studio::compact_text_button(id, lang.text(key), !applied, false, colors).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.close_chart_menu(cx);
                    this.apply_transform(op_for_click.clone(), cx);
                }),
            ),
        );
    }
    if !ws.transforms.contains(&TransformOp::CollapseRecursion) {
        menu = menu.child(
            studio::compact_text_button(
                "cpu-chart-menu-transform-recursion",
                lang.text(TextKey::CpuTransformRecursion),
                true,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.close_chart_menu(cx);
                this.apply_transform(TransformOp::CollapseRecursion, cx);
            })),
        );
    }
    if !ws.transforms.is_empty() {
        menu = menu.child(
            studio::compact_text_button(
                "cpu-chart-menu-transform-reset",
                lang.text(TextKey::CpuTransformReset),
                true,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.close_chart_menu(cx);
                this.reset_transforms(cx);
            })),
        );
    }
    menu = menu
        .child(
            studio::compact_text_button(
                "cpu-chart-menu-call-tree",
                call_tree_label,
                true,
                false,
                colors,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.close_chart_menu(cx);
                this.focus_in_call_tree(focus_symbol.clone(), cx);
            })),
        )
        .child(
            studio::compact_text_button(
                "cpu-chart-menu-source",
                source_label,
                ws.studio.is_some(),
                false,
                colors,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.close_chart_menu(cx);
                this.open_source(source_symbol.clone(), source_resource.clone(), window, cx);
            })),
        )
        .child(
            studio::compact_text_button("cpu-chart-menu-copy", copy_label, true, false, colors)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close_chart_menu(cx);
                    this.copy_symbol(copy_symbol.clone(), cx);
                })),
        );
    menu = menu.child(
        studio::compact_text_button(
            "cpu-chart-menu-disassemble",
            lang.text(TextKey::CpuDisassemble),
            !disassemble_symbol.is_empty(),
            false,
            colors,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.close_chart_menu(cx);
            this.disassemble(disassemble_symbol.clone(), disassemble_resource.clone(), cx);
        })),
    );
    if can_reset {
        menu = menu.child(
            studio::compact_text_button("cpu-chart-menu-reset", reset_label, true, false, colors)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.close_chart_menu(cx);
                    this.reset_zoom(cx);
                })),
        );
    }
    menu.child(
        studio::compact_text_button("cpu-chart-menu-close", close_label, true, false, colors)
            .on_click(cx.listener(|this, _, _, cx| this.close_chart_menu(cx))),
    )
    .into_any_element()
}

pub(super) fn chart_tooltip(
    ws: &CpuWorkspace,
    block: &ChartBlock,
    colors: &StudioColors,
    position: Option<(f32, f32)>,
    viewport: (f32, f32),
) -> AnyElement {
    let lang = ws.language;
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
    let share = if total_weight > 0 {
        format_percent(block.inclusive_weight as f64 / total_weight as f64)
    } else {
        "—".to_owned()
    };
    let follow = ws.follow_tooltip;
    let margin = CHART_TOOLTIP_MARGIN;
    let cursor = position.unwrap_or((margin, margin));
    let (top, left) = if follow {
        chart_tooltip_placement(
            cursor,
            (CHART_TOOLTIP_WIDTH, chart_tooltip_height(block)),
            viewport,
        )
    } else {
        // The fixed mode keeps the card in the chart's top-right corner.
        (margin, margin)
    };
    let mut card = div()
        .absolute()
        .top(px(top))
        .when(follow, |card| card.left(px(left)))
        .when(!follow, |card| card.right(px(margin)))
        .w(px(CHART_TOOLTIP_WIDTH))
        .flex()
        .flex_col()
        .gap(px(2.))
        .p(px(8.))
        .bg(colors.panel)
        .border_1()
        .border_color(colors.border)
        .rounded(px(studio::metrics::PANEL_RADIUS))
        .text_size(px(studio::FONT_SUPPORTING))
        .text_color(colors.text)
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .text_ellipsis()
                .child(block.label.clone()),
        );
    if !block.resource.is_empty() {
        card = card.child(
            div()
                .text_color(colors.secondary_text)
                .whitespace_nowrap()
                .text_ellipsis()
                .child(block.resource.clone()),
        );
    }
    card = card
        .child(
            div()
                .text_color(colors.secondary_text)
                .child(crate::studio::selectable(format!(
                    "{} {} · {} {}",
                    lang.text(TextKey::CpuDetailsInclusive),
                    format_count(block.inclusive_weight),
                    lang.text(TextKey::CpuDetailsSelf),
                    format_count(block.self_weight)
                ))),
        )
        .child(
            div()
                .text_color(colors.secondary_text)
                .child(crate::studio::selectable(format!(
                    "{} {} · {}",
                    lang.text(TextKey::CpuKpiSamples),
                    format_count(block.sample_count),
                    share
                ))),
        );
    if let Some(thread) = block.thread_id {
        card = card.child(div().text_color(colors.secondary_text).child(
            crate::studio::selectable(format!("{} {thread}", lang.text(TextKey::CpuThread))),
        ));
    }
    if let Some(event) = &block.event_type {
        card = card.child(
            div()
                .text_color(colors.secondary_text)
                .whitespace_nowrap()
                .text_ellipsis()
                .child(crate::studio::selectable(format!(
                    "{} {event}",
                    lang.text(TextKey::CpuEvent)
                ))),
        );
    }
    if let (Some(first), Some(last)) = (block.first_timestamp_nanos, block.last_timestamp_nanos) {
        let origin = source_start(ws);
        card = card.child(div().text_color(colors.secondary_text).child(
            crate::studio::selectable(format!(
                "{} {} · {} {}",
                lang.text(TextKey::CpuMarkerStart),
                format_duration(first.saturating_sub(origin)),
                lang.text(TextKey::CpuMarkerEnd),
                format_duration(last.saturating_sub(origin))
            )),
        ));
    }
    card.into_any_element()
}

/// Width of the floating facts card, shared by its layout and its placement math.
pub(super) const CHART_TOOLTIP_WIDTH: f32 = 280.0;
/// Distance between the pointer and the card on the chosen side.
pub(super) const CHART_TOOLTIP_GAP: f32 = 12.0;
/// Smallest margin the card keeps from the visible chart edges.
pub(super) const CHART_TOOLTIP_MARGIN: f32 = 6.0;
/// Dense supporting-font line height used to estimate the card height.
pub(super) const CHART_TOOLTIP_LINE_HEIGHT: f32 = 16.0;

/// Estimated card height: one row per rendered line (symbol, optional resource,
/// inclusive/self, samples/share, optional thread/event/timestamps) plus padding
/// and the 2px row gap. Slightly over-estimating only keeps more space at the
/// viewport edge.
pub(super) fn chart_tooltip_height(block: &ChartBlock) -> f32 {
    let mut lines = 1.0;
    if !block.resource.is_empty() {
        lines += 1.0;
    }
    lines += 2.0;
    if block.thread_id.is_some() {
        lines += 1.0;
    }
    if block.event_type.is_some() {
        lines += 1.0;
    }
    if block.first_timestamp_nanos.is_some() && block.last_timestamp_nanos.is_some() {
        lines += 1.0;
    }
    lines * CHART_TOOLTIP_LINE_HEIGHT + (lines - 1.0) * 2.0 + 16.0
}

/// Visible chart viewport size. The scroll handle's tracked bounds are the chart
/// scroll container's own bounds; before the first layout they are empty, and a
/// conservative fallback keeps the card inside the window rather than at 0x0.
pub(super) fn chart_viewport_size(ws: &CpuWorkspace) -> (f32, f32) {
    let bounds = ws.chart_scroll.bounds();
    let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    if size.0 > 1.0 && size.1 > 1.0 {
        size
    } else {
        (800.0, 600.0)
    }
}

/// Place the follow-mouse facts card on the best side of the pointer: to the
/// right unless that would overflow, then to the left; below unless that would
/// overflow, then above; finally clamp fully inside the visible viewport. The
/// result is (top, left) in viewport coordinates.
pub(super) fn chart_tooltip_placement(
    position: (f32, f32),
    size: (f32, f32),
    viewport: (f32, f32),
) -> (f32, f32) {
    let (cursor_x, cursor_y) = position;
    let (width, height) = size;
    let (viewport_width, viewport_height) = viewport;
    let right = cursor_x + CHART_TOOLTIP_GAP;
    let left = cursor_x - CHART_TOOLTIP_GAP - width;
    let left = if right + width + CHART_TOOLTIP_MARGIN <= viewport_width {
        right
    } else if left >= CHART_TOOLTIP_MARGIN {
        left
    } else {
        (viewport_width - width - CHART_TOOLTIP_MARGIN).max(CHART_TOOLTIP_MARGIN)
    };
    let below = cursor_y + CHART_TOOLTIP_GAP;
    let above = cursor_y - CHART_TOOLTIP_GAP - height;
    let top = if below + height + CHART_TOOLTIP_MARGIN <= viewport_height {
        below
    } else if above >= CHART_TOOLTIP_MARGIN {
        above
    } else {
        (viewport_height - height - CHART_TOOLTIP_MARGIN).max(CHART_TOOLTIP_MARGIN)
    };
    (top, left)
}

pub(super) fn details_pane(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    div()
        .id("cpu-details")
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(12.))
        .bg(colors.panel)
        .border_1()
        .border_color(colors.border)
        .rounded(px(studio::metrics::PANEL_RADIUS))
        .child(div().min_w_0().flex_shrink_0().child(match ws.tab {
            CpuTab::Overview | CpuTab::Comparison => details_overview(ws, colors),
            CpuTab::TopFunctions => details_function(ws, colors, cx),
            CpuTab::CallTree | CpuTab::FlameGraph => details_frame(ws, colors, cx),
            CpuTab::StackChart => details_stack(ws, colors),
            CpuTab::MarkerChart | CpuTab::MarkerTable => details_prompt(
                ws,
                colors,
                TextKey::CpuDetailsDetails,
                TextKey::CpuDetailsSelectMarkerHint,
            ),
        }))
        .when(ws.tab == CpuTab::FlameGraph, |pane| {
            pane.children(selected_chart_block(ws).map(|block| {
                div()
                    .id("cpu-flame-selection-summary")
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .px(px(8.))
                    .py(px(4.))
                    .bg(colors.section_background)
                    .rounded(px(studio::metrics::SMALL_RADIUS))
                    .text_size(px(studio::FONT_SUPPORTING))
                    .text_color(colors.text)
                    .whitespace_normal()
                    .child(crate::studio::selectable(flame_selection_summary(
                        block,
                        ws.language,
                    )))
            }))
        })
        .into_any_element()
}

pub(super) fn flame_selection_summary(block: &ChartBlock, language: Language) -> String {
    format!(
        "{} · {} · {} {} · {} {}",
        block.label,
        block.resource,
        language.text(TextKey::CpuDetailsInclusive),
        block.inclusive_weight,
        language.text(TextKey::CpuKpiSamples),
        block.sample_count
    )
}

pub(super) fn details_prompt(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    title: TextKey,
    hint: TextKey,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(studio::details_heading(ws.language.text(title), colors))
        .child(studio::supporting(ws.language.text(hint), colors))
        .into_any_element()
}

pub(super) fn details_overview(ws: &CpuWorkspace, colors: &StudioColors) -> AnyElement {
    let lang = ws.language;
    let Some(catalog) = &ws.catalog else {
        return div().into_any_element();
    };
    let summary = &catalog.summary;
    let lost_rate = summary.lost_rate();
    let mut column = div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(studio::details_heading(
            lang.text(TextKey::CpuDetailsDataQuality),
            colors,
        ))
        .child(metric_grid(
            vec![
                (
                    lang.text(TextKey::CpuLostSamples).to_owned(),
                    format_count(summary.lost_sample_count),
                ),
                (
                    lang.text(TextKey::CpuDetailsReportedSamples).to_owned(),
                    format_count(summary.reported_sample_count),
                ),
                (
                    lang.text(TextKey::CpuDetailsLostRate).to_owned(),
                    format_percent(lost_rate),
                ),
                (
                    lang.text(TextKey::CpuEvent).to_owned(),
                    format_count(summary.event_types.len() as u64),
                ),
            ],
            colors,
        ))
        .child(studio::details_heading(
            lang.text(TextKey::CpuDetailsSource),
            colors,
        ))
        .child(studio::supporting(catalog.source_label.clone(), colors))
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
    if let Some(binding) = &ws.association {
        column = column.child(studio::dense_label(
            format!("{} · g{}", binding.session_id, binding.generation),
            colors.secondary_text,
        ));
    } else {
        column = column.child(studio::dense_label(
            lang.text(TextKey::CpuMemoryOnlyNoValidDurableAssociation),
            colors.secondary_text,
        ));
    }
    column.into_any_element()
}

pub(super) fn details_function(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let lang = ws.language;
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
    let selected = ws.row_selected.as_deref();
    let function = ws.top.as_ref().and_then(|page| {
        page.rows
            .iter()
            .find(|row| Some(row.id.as_str()) == selected)
    });
    let Some(function) = function else {
        return details_prompt(
            ws,
            colors,
            TextKey::CpuDetailsFunctionDetails,
            TextKey::CpuDetailsSelectFunctionHint,
        );
    };
    let share = |weight: u64| {
        if total_weight > 0 {
            format_percent(weight as f64 / total_weight as f64)
        } else {
            "—".to_owned()
        }
    };
    let path_symbol = function.name.clone();
    let flame_symbol = function.name.clone();
    let copy_symbol = function.name.clone();
    let source_symbol = function.name.clone();
    let source_resource = function.resource.clone();
    let disassemble_symbol = function.name.clone();
    let disassemble_resource = function.resource.clone();
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(studio::details_heading(
            lang.text(TextKey::CpuDetailsFunctionDetails),
            colors,
        ))
        .child(
            div()
                .text_size(px(studio::FONT_BODY))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors.text)
                .child(function.name.clone()),
        )
        .child(studio::dense_label(
            format!(
                "{}: {}",
                lang.text(TextKey::CpuDetailsLibrary),
                function.resource
            ),
            colors.secondary_text,
        ))
        .child(metric_grid(
            vec![
                (
                    lang.text(TextKey::CpuDetailsTotalShare).to_owned(),
                    share(function.inclusive_weight),
                ),
                (
                    lang.text(TextKey::CpuDetailsSelfShare).to_owned(),
                    share(function.self_weight),
                ),
                (
                    lang.text(TextKey::CpuDetailsInclusive).to_owned(),
                    format_count(function.inclusive_weight),
                ),
                (
                    lang.text(TextKey::CpuDetailsSelf).to_owned(),
                    format_count(function.self_weight),
                ),
                (
                    lang.text(TextKey::CpuKpiSamples).to_owned(),
                    format_count(function.sample_count),
                ),
                (
                    lang.text(TextKey::CpuKpiThreads).to_owned(),
                    format_count(function.thread_count as u64),
                ),
            ],
            colors,
        ))
        .child(
            div()
                .flex()
                .gap(px(6.))
                .child(
                    studio::compact_text_button(
                        "details-path",
                        lang.text(TextKey::CpuCallTreePath),
                        !ws.busy,
                        false,
                        colors,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.focus_in_call_tree(path_symbol.clone(), cx)
                    })),
                )
                .child(
                    studio::compact_text_button(
                        "details-flame",
                        lang.text(TextKey::CpuCallTreeFlame),
                        !ws.busy,
                        false,
                        colors,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.focus_in_flame(flame_symbol.clone(), cx)
                    })),
                )
                .child(
                    studio::compact_text_button(
                        "details-copy-symbol",
                        lang.text(TextKey::CpuWorkspaceCopySymbol),
                        true,
                        false,
                        colors,
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.copy_symbol(copy_symbol.clone(), cx)
                        }),
                    ),
                )
                .child(
                    studio::compact_text_button(
                        "details-open-source",
                        lang.text(TextKey::CpuDetailsOpenSource),
                        ws.studio.is_some(),
                        false,
                        colors,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_source(source_symbol.clone(), source_resource.clone(), window, cx)
                    })),
                )
                .child(
                    studio::compact_text_button(
                        "details-disassemble",
                        lang.text(TextKey::CpuDisassemble),
                        !disassemble_symbol.is_empty(),
                        false,
                        colors,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.disassemble(
                            disassemble_symbol.clone(),
                            disassemble_resource.clone(),
                            cx,
                        )
                    })),
                ),
        )
        .into_any_element()
}

pub(super) fn details_frame(
    ws: &CpuWorkspace,
    colors: &StudioColors,
    cx: &Context<CpuWorkspace>,
) -> AnyElement {
    let lang = ws.language;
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
    let selected = ws.row_selected.as_deref();
    if let Some(tree) = &ws.tree
        && let Some(row) = tree
            .rows
            .iter()
            .find(|row| Some(row.id.as_str()) == selected)
    {
        let share = |weight: u64| {
            if total_weight > 0 {
                format_percent(weight as f64 / total_weight as f64)
            } else {
                "—".to_owned()
            }
        };
        let children: Vec<&QueryRow> = tree
            .rows
            .iter()
            .filter(|child| child.parent_id.as_deref() == Some(row.id.as_str()))
            .take(5)
            .collect();
        let mut column = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(studio::details_heading(
                lang.text(TextKey::CpuDetailsFunctionDetails),
                colors,
            ))
            .child(
                div()
                    .text_size(px(studio::FONT_BODY))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(colors.text)
                    .child(row.name.clone()),
            )
            .child(studio::dense_label(
                format!(
                    "{}: {}",
                    lang.text(TextKey::CpuDetailsLibrary),
                    row.resource
                ),
                colors.secondary_text,
            ))
            .child(metric_grid(
                vec![
                    (
                        lang.text(TextKey::CpuDetailsTotalShare).to_owned(),
                        share(row.inclusive_weight),
                    ),
                    (
                        lang.text(TextKey::CpuDetailsSelfShare).to_owned(),
                        share(row.self_weight),
                    ),
                    (
                        lang.text(TextKey::CpuDetailsInclusive).to_owned(),
                        format_count(row.inclusive_weight),
                    ),
                    (
                        lang.text(TextKey::CpuDetailsSelf).to_owned(),
                        format_count(row.self_weight),
                    ),
                    (
                        lang.text(TextKey::CpuKpiSamples).to_owned(),
                        format_count(row.sample_count),
                    ),
                ],
                colors,
            ));
        let symbol = row.name.clone();
        let path_symbol = row.name.clone();
        let flame_symbol = row.name.clone();
        let copy_symbol = row.name.clone();
        let source_symbol = row.name.clone();
        let source_resource = row.resource.clone();
        column = column.child(
            div()
                .flex()
                .gap(px(6.))
                .child(
                    studio::compact_text_button(
                        "details-frame-path",
                        lang.text(TextKey::CpuCallTreePath),
                        !ws.busy,
                        false,
                        colors,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.focus_in_call_tree(path_symbol.clone(), cx)
                    })),
                )
                .child(
                    studio::compact_text_button(
                        "details-frame-flame",
                        lang.text(TextKey::CpuCallTreeFlame),
                        !ws.busy,
                        false,
                        colors,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.focus_in_flame(flame_symbol.clone(), cx)
                    })),
                )
                .child(
                    studio::compact_text_button(
                        "details-frame-copy",
                        lang.text(TextKey::CpuWorkspaceCopySymbol),
                        true,
                        false,
                        colors,
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.copy_symbol(copy_symbol.clone(), cx)
                        }),
                    ),
                )
                .child(
                    studio::compact_text_button(
                        "details-frame-source",
                        lang.text(TextKey::CpuDetailsOpenSource),
                        ws.studio.is_some(),
                        false,
                        colors,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_source(source_symbol.clone(), source_resource.clone(), window, cx)
                    })),
                ),
        );
        let transform_symbol = symbol.clone();
        let mut transform_row = div().flex().flex_wrap().gap(px(4.));
        for (op, key, id) in [
            (
                TransformOp::Focus(transform_symbol.clone()),
                TextKey::CpuTransformFocus,
                "details-transform-focus",
            ),
            (
                TransformOp::Merge(transform_symbol.clone()),
                TextKey::CpuTransformMerge,
                "details-transform-merge",
            ),
            (
                TransformOp::Collapse(transform_symbol.clone()),
                TextKey::CpuTransformCollapse,
                "details-transform-collapse",
            ),
            (
                TransformOp::Drop(transform_symbol.clone()),
                TextKey::CpuTransformDrop,
                "details-transform-drop",
            ),
        ] {
            let applied = ws.transforms.contains(&op);
            let op_for_click = op.clone();
            transform_row = transform_row.child(
                studio::compact_text_button(id, lang.text(key), !applied, false, colors).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.apply_transform(op_for_click.clone(), cx);
                    }),
                ),
            );
        }
        column = column.child(transform_row);
        let path = selected_path(ws);
        if !path.is_empty() {
            column = column.child(studio::details_heading(
                lang.text(TextKey::CpuDetailsCallPath),
                colors,
            ));
            // Keep path rows in one tight list; the surrounding details column
            // spaces sections by 8 px, which must not apply between rows.
            let mut path_rows = div().flex().flex_col();
            for (index, (id, name)) in path.iter().enumerate() {
                let target = id.clone();
                path_rows = path_rows.child(
                    div()
                        .id(("cpu-details-path", index))
                        .pl(px((index.saturating_mul(6)) as f32))
                        .py(px(1.))
                        .cursor_pointer()
                        .text_size(px(studio::FONT_SUPPORTING))
                        .text_color(if Some(id.as_str()) == selected {
                            colors.accent
                        } else {
                            colors.text
                        })
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(crate::studio::selectable(name.clone()))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.select_row(target.clone(), cx)),
                        ),
                );
            }
            column = column.child(path_rows);
        }
        if !children.is_empty() {
            column = column.child(studio::details_heading(
                lang.text(TextKey::CpuDetailsChildren),
                colors,
            ));
            for child in children {
                column = column.child(
                    div()
                        .text_size(px(studio::FONT_SUPPORTING))
                        .text_color(colors.text)
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(child.name.clone()),
                );
            }
        }
        return column.into_any_element();
    }
    if let Some(block) = selected_chart_block(ws)
        && ws.tab == CpuTab::FlameGraph
    {
        return div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(studio::details_heading(
                lang.text(TextKey::CpuDetailsFunctionDetails),
                colors,
            ))
            .child(
                div()
                    .text_size(px(studio::FONT_BODY))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(colors.text)
                    .child(block.label.clone()),
            )
            .child(studio::dense_label(
                format!(
                    "{}: {}",
                    lang.text(TextKey::CpuDetailsLibrary),
                    block.resource
                ),
                colors.secondary_text,
            ))
            .child(metric_grid(
                vec![
                    (
                        lang.text(TextKey::CpuDetailsInclusive).to_owned(),
                        format_count(block.inclusive_weight),
                    ),
                    (
                        lang.text(TextKey::CpuDetailsSelf).to_owned(),
                        format_count(block.self_weight),
                    ),
                    (
                        lang.text(TextKey::CpuKpiSamples).to_owned(),
                        format_count(block.sample_count),
                    ),
                    (
                        lang.text(TextKey::CpuDetailsSource).to_owned(),
                        format_count(block.source_count as u64),
                    ),
                ],
                colors,
            ))
            .child({
                let source_symbol = block.label.clone();
                let source_resource = block.resource.clone();
                let copy_symbol = block.label.clone();
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        studio::compact_text_button(
                            "details-flame-copy",
                            lang.text(TextKey::CpuWorkspaceCopySymbol),
                            true,
                            false,
                            colors,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.copy_symbol(copy_symbol.clone(), cx)
                        })),
                    )
                    .child(
                        studio::compact_text_button(
                            "details-flame-source",
                            lang.text(TextKey::CpuDetailsOpenSource),
                            ws.studio.is_some(),
                            false,
                            colors,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_source(
                                    source_symbol.clone(),
                                    source_resource.clone(),
                                    window,
                                    cx,
                                )
                            },
                        )),
                    )
                    .child({
                        let symbol = block.label.clone();
                        let resource = block.resource.clone();
                        studio::compact_text_button(
                            "details-flame-disassemble",
                            lang.text(TextKey::CpuDisassemble),
                            !symbol.is_empty(),
                            false,
                            colors,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.disassemble(symbol.clone(), resource.clone(), cx)
                        }))
                    })
            })
            .into_any_element();
    }
    details_prompt(
        ws,
        colors,
        TextKey::CpuDetailsDetails,
        TextKey::CpuDetailsSelectFrameHint,
    )
}

pub(super) fn details_stack(ws: &CpuWorkspace, colors: &StudioColors) -> AnyElement {
    let lang = ws.language;
    let Some(block) = selected_chart_block(ws) else {
        return details_prompt(
            ws,
            colors,
            TextKey::CpuDetailsDetails,
            TextKey::CpuDetailsSelectStackHint,
        );
    };
    let mut column = div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(studio::details_heading(
            lang.text(TextKey::CpuDetailsFunctionDetails),
            colors,
        ))
        .child(
            div()
                .text_size(px(studio::FONT_BODY))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors.text)
                .child(block.label.clone()),
        )
        .child(studio::dense_label(
            block.resource.clone(),
            colors.secondary_text,
        ));
    if let Some(timestamp) = block.first_timestamp_nanos {
        column = column.child(studio::dense_label(
            format!(
                "Start: {}",
                format_duration(timestamp.saturating_sub(source_start(ws)))
            ),
            colors.secondary_text,
        ));
    }
    if let Some(timestamp) = block.last_timestamp_nanos {
        column = column.child(studio::dense_label(
            format!(
                "End: {}",
                format_duration(timestamp.saturating_sub(source_start(ws)))
            ),
            colors.secondary_text,
        ));
    }
    column = column.child(metric_grid(
        vec![
            (
                lang.text(TextKey::CpuKpiSamples).to_owned(),
                format_count(block.sample_count),
            ),
            (
                lang.text(TextKey::CpuDetailsInclusive).to_owned(),
                format_count(block.inclusive_weight),
            ),
            (
                lang.text(TextKey::CpuDetailsSelf).to_owned(),
                format_count(block.self_weight),
            ),
            (
                lang.text(TextKey::CpuDetailsSource).to_owned(),
                format_count(block.source_count as u64),
            ),
        ],
        colors,
    ));
    column.into_any_element()
}

pub(super) fn metric_grid(pairs: Vec<(String, String)>, colors: &StudioColors) -> AnyElement {
    let mut column = div().flex().flex_col().gap(px(4.));
    for chunk in pairs.chunks(2) {
        let mut row = div().flex().gap(px(4.));
        for (label, value) in chunk {
            row = row.child(studio::details_metric(label.clone(), value.clone(), colors));
        }
        if chunk.len() == 1 {
            row = row.child(div().flex_1());
        }
        column = column.child(row);
    }
    column.into_any_element()
}

pub(super) fn disclaimer(ws: &CpuWorkspace, colors: &StudioColors) -> AnyElement {
    div()
        .id("cpu-status-bar")
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(12.))
        .overflow_x_scroll()
        .text_size(px(studio::FONT_SUPPORTING))
        .text_color(colors.secondary_text)
        .whitespace_nowrap()
        .child(
            div()
                .flex_shrink_0()
                .child(studio::selectable(ws.language.text(
                    TextKey::CpuSamplesAreStatisticalEvidenceNotMethodDurations,
                ))),
        )
        .children(
            ws.import_timing
                .text(ws.language)
                .map(|text| div().flex_shrink_0().child(studio::selectable(text))),
        )
        .into_any_element()
}

pub(super) fn source_start(ws: &CpuWorkspace) -> u64 {
    ws.catalog
        .as_ref()
        .and_then(|catalog| catalog.summary.first_timestamp_nanos)
        .unwrap_or(0)
}

pub(super) fn format_count(value: u64) -> String {
    let digits = value.to_string();
    let mut output = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, character) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            output.push(',');
        }
        output.push(character);
    }
    output
}

pub(super) fn format_duration(nanos: u64) -> String {
    if nanos >= 1_000_000_000 {
        format!("{:.2} s", nanos as f64 / 1_000_000_000.0)
    } else if nanos >= 1_000_000 {
        format!("{:.1} ms", nanos as f64 / 1_000_000.0)
    } else if nanos >= 1_000 {
        format!("{:.1} µs", nanos as f64 / 1_000.0)
    } else {
        format!("{nanos} ns")
    }
}

pub(super) fn format_rate(hz: f64) -> String {
    if hz >= 1_000_000.0 {
        format!("{:.2} MHz", hz / 1_000_000.0)
    } else if hz >= 1_000.0 {
        format!("{:.2} kHz", hz / 1_000.0)
    } else {
        format!("{hz:.0} Hz")
    }
}

pub(super) fn format_percent(fraction: f64) -> String {
    format!("{:.1}%", fraction * 100.0)
}
