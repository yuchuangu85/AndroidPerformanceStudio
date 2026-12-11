use super::*;

impl InspectorWorkspace {
    pub(super) fn preview_pane(
        &mut self,
        language: Language,
        colors: &StudioColors,
        archive: Option<Arc<InspectorArchive>>,
        nodes: Arc<Vec<(usize, LayoutNode)>>,
        hidden: &BTreeSet<String>,
        isolation_root: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dark = colors.dark;
        let display = archive.as_ref().map(|archive| archive.display);
        let window = archive
            .as_ref()
            .and_then(|archive| archive.windows.get(self.window));
        let isolation_node = window.and_then(|window| {
            isolation_root.and_then(|root| window.nodes.iter().find(|node| node.id == root))
        });
        let hidden_count = hidden.len();
        let source = display.map(|display| {
            preview_source_with_isolation(display, window, isolation_node, self.app_only)
        });
        let screenshot =
            source.and_then(|source| self.screenshot_for_source(archive.as_ref(), source, cx));
        let dimensions = source.map_or_else(
            || language.text(TextKey::InspectorNoSnapshot).to_owned(),
            |source| format!("{} × {}", source.width, source.height),
        );
        let app_only_label = if self.app_only {
            TextKey::InspectorAppOnlyOn
        } else {
            TextKey::InspectorAppOnlyOff
        };
        let hit_order_label = if self.preferences.hit_smallest {
            TextKey::InspectorSmallAreaHits
        } else {
            TextKey::InspectorZOrderHits
        };
        let mut trailing = div().flex().items_center().gap(px(6.)).child(
            div()
                .text_size(px(studio::FONT_SUPPORTING))
                .text_color(colors.muted_text)
                .child(dimensions),
        );
        trailing = trailing.child(
            toolbar_button(
                "inspector-fit-preview",
                language.text(TextKey::InspectorFitPreview),
                display.is_some(),
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.zoom_reset(cx))),
        );
        // Compose canvas header order: dimensions, Fit, app-only mode, hit order.
        trailing = trailing
            .child(
                canvas_chip(
                    "inspector-app-only",
                    language.text(app_only_label),
                    if self.app_only { 0.18 } else { 0.08 },
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.app_only = !this.app_only;
                    cx.notify();
                })),
            )
            .child(
                canvas_chip(
                    "inspector-hit-order",
                    language.text(hit_order_label),
                    0.14,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.preferences.hit_smallest = !this.preferences.hit_smallest;
                    cx.emit(InspectorPreferencesChanged(this.preferences));
                    cx.notify();
                })),
            )
            .child(
                toolbar_icon_button(
                    "inspector-show-bounds",
                    IconName::Frame,
                    language.text(TextKey::InspectorShowBounds),
                    self.show_bounds,
                    display.is_some(),
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_bounds = !this.show_bounds;
                    this.preferences.show_visible_bounds = this.show_bounds;
                    cx.emit(InspectorPreferencesChanged(this.preferences));
                    cx.notify();
                })),
            );
        if hidden_count > 0 {
            trailing = trailing.child(
                div()
                    .text_size(px(studio::FONT_SUPPORTING))
                    .text_color(colors.accent)
                    .whitespace_nowrap()
                    .child(
                        language
                            .format(TextKey::InspectorHiddenSummary, &[("count", &hidden_count)]),
                    ),
            );
        }

        let header = panel_header(
            language,
            TextKey::InspectorPreviewTitle,
            TextKey::InspectorCanvasLabel,
            trailing,
            colors,
        );

        let mut body = div()
            .id("inspector-canvas-surface")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .flex()
            .flex_col();
        if let (Some(_display), Some(_), Some(source)) = (display, window, source) {
            // Compose draws the zoom overlay at the bottom-right of the canvas
            // viewport instead of a fixed row below it.
            body = body.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(self.geometry_canvas(nodes, source, screenshot, dark, colors, cx))
                    .child(self.zoom_controls(language, colors, cx)),
            );
        } else {
            body = body
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(colors.muted_text)
                        .child(crate::studio::selectable(
                            language.text(TextKey::InspectorNoLayoutSnapshot),
                        )),
                )
                .child(
                    div()
                        .h(px(28.))
                        .flex_shrink_0()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(studio::FONT_SUPPORTING))
                        .text_color(colors.muted_text)
                        .child(crate::studio::selectable(
                            language.text(TextKey::InspectorNoMedia),
                        )),
                );
        }

        div()
            .id("inspector-canvas-pane")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(colors.panel)
            .child(header)
            .child(body)
            .into_any_element()
    }

    pub(super) fn screenshot_for_source(
        &mut self,
        archive: Option<&Arc<InspectorArchive>>,
        source: PreviewSource,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        if self.screenshot_image_source == Some(source) {
            return self.screenshot_image.clone();
        }
        let bytes = archive?.screenshot_png.as_deref()?;
        let decoded = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok()?;
        let image_width = decoded.width();
        let image_height = decoded.height();
        let left = (source.left.max(0) as u32).min(image_width);
        let top = (source.top.max(0) as u32).min(image_height);
        let right = left.saturating_add(source.width).min(image_width);
        let bottom = top.saturating_add(source.height).min(image_height);
        let width = right.saturating_sub(left);
        let height = bottom.saturating_sub(top);
        if width == 0 || height == 0 {
            self.screenshot_image = None;
            self.screenshot_image_source = Some(source);
            return None;
        }
        let cropped = decoded.crop_imm(left, top, width, height);
        let mut encoded = Cursor::new(Vec::new());
        cropped
            .write_to(&mut encoded, image::ImageFormat::Png)
            .ok()?;
        let rendered = decode_screenshot(encoded.get_ref(), cx);
        self.screenshot_image = rendered.clone();
        self.screenshot_image_source = Some(source);
        rendered
    }

    pub(super) fn geometry_canvas(
        &self,
        nodes: Arc<Vec<(usize, LayoutNode)>>,
        source: PreviewSource,
        screenshot: Option<Arc<RenderImage>>,
        dark: bool,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let metrics = self.preview_metrics.clone();
        let down_metrics = metrics.clone();
        let move_metrics = metrics.clone();
        let up_metrics = metrics.clone();
        let pan_state = self.preview_pan;
        let hit_nodes = nodes.clone();
        let hover_nodes = nodes.clone();
        let hit_smallest = self.preferences.hit_smallest;
        // Compose maps pointer coordinates back into display space, then crops
        // the frame with a 12 dp / 2 dp radius for app-only on / off.
        let source_left = source.left as f32;
        let source_top = source.top as f32;
        let corner_radius = if self.app_only { 12.0 } else { 2.0 };
        let hovered = self.hovered.clone();
        let zoom = self.zoom;
        let selected = self.selected.clone();
        let show_bounds = self.show_bounds;
        let normal = rgba(self.preferences.normal_color.rotate_left(8));
        let hover_color = rgba(self.preferences.hover_color.rotate_left(8));
        let selected_color = rgba(self.preferences.selected_color.rotate_left(8));
        let surface = preview_surface_color(dark);
        let frame_border = colors.strong_border;
        let bar_track = colors.muted_text.alpha(0.14);
        let bar_thumb = colors.muted_text.alpha(0.55);
        div()
            .id("layout-canvas")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .bg(colors.panel)
            // Canvas zoom gestures: Ctrl/Cmd/Alt+wheel steps like the overlay
            // buttons, and a trackpad pinch scales continuously. Both clamp to
            // the same 50%-250% range and keep the preview pan valid.
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                if !(event.modifiers.control || event.modifiers.platform || event.modifiers.alt) {
                    return;
                }
                let vertical = f32::from(event.delta.pixel_delta(px(16.)).y);
                if vertical.abs() < 0.01 {
                    return;
                }
                let step = if vertical < 0.0 {
                    ZOOM_STEP
                } else {
                    -ZOOM_STEP
                };
                this.zoom_by(step, cx);
            }))
            .on_pinch(cx.listener(|this, event: &PinchEvent, _, cx| {
                this.set_zoom(this.zoom * (1.0 + event.delta), cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    let Ok(Some(metrics)) = down_metrics.lock().map(|metrics| *metrics) else {
                        return;
                    };
                    let viewport = metrics.viewport;
                    let x = f32::from(event.position.x - viewport.origin.x);
                    let y = f32::from(event.position.y - viewport.origin.y);
                    let vw = f32::from(viewport.size.width);
                    let vh = f32::from(viewport.size.height);
                    if y >= vh - 7.0 && x >= 4.0 && x <= vw - 10.0 {
                        this.preview_bar_drag = Some(true);
                        this.preview_pan_at_bar(
                            true,
                            f32::from(event.position.x),
                            f32::from(event.position.y),
                        );
                        cx.notify();
                        return;
                    }
                    if x >= vw - 7.0 && y >= 4.0 && y <= vh - 10.0 {
                        this.preview_bar_drag = Some(false);
                        this.preview_pan_at_bar(
                            false,
                            f32::from(event.position.x),
                            f32::from(event.position.y),
                        );
                        cx.notify();
                        return;
                    }
                    this.preview_drag = Some(PreviewDrag {
                        start_x: f32::from(event.position.x),
                        start_y: f32::from(event.position.y),
                        start_pan: this.preview_pan,
                        moved: false,
                    });
                }),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                let Ok(Some(metrics)) = move_metrics.lock().map(|metrics| *metrics) else {
                    return;
                };
                if metrics.scale <= 0.0 {
                    return;
                }
                let x =
                    f32::from(event.position.x - metrics.origin.x) / metrics.scale + source_left;
                let y = f32::from(event.position.y - metrics.origin.y) / metrics.scale + source_top;
                let hit = canvas_hit(&hover_nodes, x, y, hit_smallest);
                if this.hovered != hit {
                    this.hovered = hit;
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseUpEvent, window, cx| {
                    if this.preview_bar_drag.take().is_some() {
                        cx.notify();
                        return;
                    }
                    let Some(drag) = this.preview_drag.take() else {
                        return;
                    };
                    if drag.moved {
                        return;
                    }
                    let Ok(Some(metrics)) = up_metrics.lock().map(|metrics| *metrics) else {
                        return;
                    };
                    if metrics.scale <= 0.0 {
                        return;
                    }
                    let x = f32::from(event.position.x - metrics.origin.x) / metrics.scale
                        + source_left;
                    let y =
                        f32::from(event.position.y - metrics.origin.y) / metrics.scale + source_top;
                    this.selected = canvas_hit(&hit_nodes, x, y, hit_smallest);
                    this.reveal_selected_node(window, cx);
                    cx.notify();
                }),
            )
            .on_mouse_exit(cx.listener(|this, _, _, cx| {
                if this.hovered.take().is_some() {
                    cx.notify();
                }
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                this.preview_scroll(event, cx);
            }))
            .child(
                canvas(
                    move |bounds, _, _| {
                        let vw = f32::from(bounds.size.width);
                        let vh = f32::from(bounds.size.height);
                        let (width, height, base_scale) =
                            canvas_dimensions(source.width, source.height, vw - 56.0, vh - 56.0);
                        let content_w = width * zoom;
                        let content_h = height * zoom;
                        let scale = base_scale * zoom;
                        let pan = preview_clamp_pan(pan_state, content_w, content_h, vw, vh);
                        let origin = point(
                            bounds.origin.x + (bounds.size.width - px(content_w)) / 2.0 + px(pan.0),
                            bounds.origin.y
                                + (bounds.size.height - px(content_h)) / 2.0
                                + px(pan.1),
                        );
                        if let Ok(mut metrics) = metrics.lock() {
                            *metrics = Some(PreviewMetrics {
                                viewport: bounds,
                                source,
                                base_scale,
                                origin,
                                scale,
                                pan,
                                content_w,
                                content_h,
                                zoom,
                            });
                        }
                        CanvasFrame {
                            origin,
                            width: content_w,
                            height: content_h,
                            scale,
                            pan,
                            viewport: bounds,
                        }
                    },
                    move |_, frame, window, _| {
                        let CanvasFrame {
                            origin,
                            width,
                            height,
                            scale,
                            pan,
                            viewport,
                        } = frame;
                        window.paint_quad(quad(
                            Bounds {
                                origin,
                                size: size(px(width), px(height)),
                            },
                            px(corner_radius),
                            surface,
                            px(1.),
                            frame_border,
                            Default::default(),
                        ));
                        if let Some(image) = screenshot.as_ref() {
                            let image_origin = origin;
                            let image_size = size(
                                px(source.width as f32 * scale),
                                px(source.height as f32 * scale),
                            );
                            window
                                .paint_image(
                                    Bounds {
                                        origin,
                                        size: size(px(width), px(height)),
                                    },
                                    Bounds {
                                        origin: image_origin,
                                        size: image_size,
                                    },
                                    Corners::all(px(corner_radius)),
                                    image.clone(),
                                    0,
                                    false,
                                )
                                .ok();
                        }
                        if show_bounds {
                            for (_, node) in nodes.iter() {
                                let b = node.bounds;
                                let active = selected.as_ref() == Some(&node.id);
                                let color = if active {
                                    selected_color
                                } else if hovered.as_ref() == Some(&node.id) {
                                    hover_color
                                } else {
                                    normal
                                };
                                let left = ((b.left as f32 - source_left) * scale).max(0.0);
                                let top = ((b.top as f32 - source_top) * scale).max(0.0);
                                let right = ((b.right as f32 - source_left) * scale).min(width);
                                let bottom = ((b.bottom as f32 - source_top) * scale).min(height);
                                if right <= left || bottom <= top {
                                    continue;
                                }
                                window.paint_quad(quad(
                                    Bounds {
                                        origin: point(origin.x + px(left), origin.y + px(top)),
                                        size: size(px(right - left), px(bottom - top)),
                                    },
                                    px(0.),
                                    transparent_black(),
                                    px(if active { 2.0 } else { 1.0 }),
                                    color,
                                    Default::default(),
                                ));
                            }
                        }
                        let vw = f32::from(viewport.size.width);
                        let vh = f32::from(viewport.size.height);
                        paint_preview_scrollbars(
                            window, viewport, vw, vh, width, height, pan, bar_track, bar_thumb,
                        );
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }
}
