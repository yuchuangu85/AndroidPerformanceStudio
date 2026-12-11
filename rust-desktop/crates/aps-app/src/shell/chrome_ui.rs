use super::*;

pub(super) fn navigation_icon_data(destination: Destination) -> &'static [u8] {
    match destination {
        Destination::Home => include_bytes!("../../assets/navigation/ic_nav_home.svg"),
        Destination::LayoutInspector => {
            include_bytes!("../../assets/navigation/ic_nav_layout_inspector.svg")
        }
        Destination::Cpu => include_bytes!("../../assets/navigation/ic_nav_cpu_profiler.svg"),
        Destination::Trace => include_bytes!("../../assets/navigation/ic_nav_trace_analyzer.svg"),
        Destination::Memory => include_bytes!("../../assets/navigation/ic_nav_memory_profiler.svg"),
        Destination::Frame => include_bytes!("../../assets/navigation/ic_nav_frame_profiler.svg"),
        Destination::Startup => {
            include_bytes!("../../assets/navigation/ic_nav_startup_profiler.svg")
        }
        Destination::Battery => include_bytes!("../../assets/navigation/ic_nav_battery.svg"),
        Destination::Network => include_bytes!("../../assets/navigation/ic_nav_network.svg"),
        Destination::Gpu => include_bytes!("../../assets/navigation/ic_nav_gpu_inspector.svg"),
        Destination::Benchmark => include_bytes!("../../assets/navigation/ic_nav_benchmark.svg"),
        Destination::SourceWorkspaces => {
            include_bytes!("../../assets/navigation/ic_nav_source_workspaces.svg")
        }
        Destination::Ai => include_bytes!("../../assets/navigation/ic_settings_ai.svg"),
        Destination::Settings => include_bytes!("../../assets/navigation/ic_settings.svg"),
        Destination::Capture | Destination::MethodRecording => {
            include_bytes!("../../assets/navigation/ic_nav_method_recording.svg")
        }
    }
}

/// When the rail is collapsed only icons are drawn, so hovering an icon shows
/// the destination title as a tooltip placed to the right of the rail.
pub(super) fn navigation_tooltip(
    button: Button,
    destination: Destination,
    language: Language,
    collapsed: bool,
) -> Button {
    if collapsed {
        button
            .tooltip(destination.label(language).to_owned())
            .tooltip_placement(Placement::Right)
    } else {
        button
    }
}

pub(super) fn navigation_entry_content(
    destination: Destination,
    language: Language,
    collapsed: bool,
    color: Rgba,
) -> AnyElement {
    let icon = svg()
        .data(navigation_icon_data(destination))
        .size(px(18.))
        .text_color(color);
    if collapsed {
        div()
            .flex()
            .items_center()
            .justify_center()
            .size_full()
            .child(icon)
            .into_any_element()
    } else {
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .w_full()
            .child(icon)
            .child(
                div()
                    .flex_1()
                    .text_left()
                    .child(destination.label(language)),
            )
            .into_any_element()
    }
}

impl Focusable for Studio {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Bell button at the trailing edge of the title bar. The badge counts unseen
/// cards; clicking toggles the popover owned by the notification center.
pub(super) fn titlebar_notification_button(
    notifications: &Entity<NotificationCenter>,
    unread: usize,
    open: bool,
    colors: &crate::studio::StudioColors,
    language: Language,
) -> AnyElement {
    let entity = notifications.clone();
    let badge = (unread > 0).then(|| {
        if unread > 9 {
            "9+".to_owned()
        } else {
            unread.to_string()
        }
    });
    let hover = colors.section_background;
    let mut button = div()
        .id("titlebar-notifications")
        .relative()
        .flex_shrink_0()
        .size(px(26.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .cursor_pointer()
        .text_color(colors.text)
        .text_size(px(16.))
        .when(open, |this| this.bg(hover))
        .hover(move |style| style.bg(hover))
        .tooltip(move |window, cx| {
            Tooltip::new(language.text(TextKey::ShellNotificationTitle)).build(window, cx)
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            entity.update(cx, |notifications, cx| {
                notifications.toggle();
                cx.notify();
            });
        })
        .child(IconName::Bell);
    if let Some(badge) = badge {
        button = button.child(
            div()
                .absolute()
                .top(px(1.))
                .right(px(0.))
                .min_w(px(14.))
                .h(px(14.))
                .px(px(3.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .bg(colors.error)
                .text_size(px(9.))
                .text_color(rgb(0xffffff))
                .child(badge),
        );
    }
    button.into_any_element()
}

impl Render for Studio {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let language = self.settings.language;
        let selected = self.destination;
        let dark = cx.theme().is_dark();
        // Shell chrome stays on the title-bar surface; workspace cards paint the
        // neutral panel/section surfaces from StudioColors.
        let background = crate::studio::titlebar_background(dark);
        let border = crate::studio::divider_color(dark);
        let selected_row = if dark { rgb(0x163d66) } else { rgb(0xd6eaff) };
        let primary_text = if dark { rgb(0xf5f5f7) } else { rgb(0x1d1d1f) };
        let secondary_text = if dark { rgb(0xaeaeb2) } else { rgb(0x6e6e73) };
        let accent = Rgba::from(cx.theme().accent);
        let collapsed = self.settings.navigation_rail_collapsed;
        let primary_navigation = [
            Destination::Home,
            Destination::LayoutInspector,
            Destination::Cpu,
            Destination::Trace,
            Destination::Memory,
            Destination::Frame,
            Destination::Startup,
            Destination::Battery,
            Destination::Network,
            Destination::Gpu,
            Destination::Benchmark,
            Destination::SourceWorkspaces,
        ];
        let body = match selected {
            Destination::Home => self.home(window, cx),
            Destination::Cpu => self.cpu.clone().into_any_element(),
            Destination::Ai => self.ai.clone().into_any_element(),
            Destination::Capture => self.settings_page(cx),
            Destination::MethodRecording => self.method.clone().into_any_element(),
            Destination::SourceWorkspaces => self.source.clone().into_any_element(),
            Destination::Trace => self.trace.clone().into_any_element(),
            Destination::Frame => self.frame.clone().into_any_element(),
            Destination::LayoutInspector => self.inspector.clone().into_any_element(),
            Destination::Settings => self.settings_page(cx),
            Destination::Benchmark => self.benchmark.clone().into_any_element(),
            Destination::Memory
            | Destination::Network
            | Destination::Startup
            | Destination::Battery
            | Destination::Gpu => self
                .imports
                .get(&selected)
                .expect("registered workspace")
                .clone()
                .into_any_element(),
        };
        let studio_colors = crate::studio::StudioColors::from_theme(cx);
        let menubar = menubar::strip(
            &self.route_menu,
            self.route_menu_dispatch.clone(),
            &studio_colors,
        );
        // Only macOS reserves leading space for native traffic lights. Other
        // platforms place their controls at the trailing edge of TitleBar.
        const TITLEBAR_LEADING_INSET: f32 = if cfg!(target_os = "macos") { 78. } else { 16. };
        const TITLEBAR_TRAILING_INSET: f32 = 16.;
        // Narrower windows cannot fit the fixed 200 px target selectors on both
        // sides of a centred label, so the strip keeps the simple leading-name
        // layout there instead of overlapping.
        const PAGE_TITLE_MIN_WIDTH: f32 = if cfg!(target_os = "macos") {
            1140.
        } else {
            1240.
        };
        let show_page_title = f32::from(window.viewport_size().width) >= PAGE_TITLE_MIN_WIDTH;
        let app_name = |flex: bool| {
            let zone = div().min_w_0().flex().items_center();
            let zone = if flex { zone.flex_1() } else { zone };
            zone.child(
                div()
                    .text_color(primary_text)
                    .text_size(px(typography::BODY))
                    .whitespace_nowrap()
                    .child(crate::studio::selectable(
                        language.text(TextKey::FoundationAndroidPerformanceStudio),
                    )),
            )
        };
        let notifications_open = self.notifications.read(cx).is_open();
        let unread_notifications = self.notifications.read(cx).unread_count();
        let notification_button = || {
            titlebar_notification_button(
                &self.notifications,
                unread_notifications,
                notifications_open,
                &studio_colors,
                language,
            )
        };
        let mut titlebar = div()
            .id("studio-titlebar")
            .h(px(36.))
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(TITLEBAR_LEADING_INSET))
            .pr(px(TITLEBAR_TRAILING_INSET));
        if show_page_title {
            // Compose retitles its native window per destination; the Rust window
            // title is hidden, so the app-drawn strip carries the active page name
            // in the middle while the product name and targets keep their edges.
            titlebar = titlebar
                .child(app_name(true))
                .child(
                    div()
                        .flex_shrink_0()
                        .pr(px(TITLEBAR_LEADING_INSET - TITLEBAR_TRAILING_INSET))
                        .text_color(primary_text)
                        .text_size(px(typography::BODY))
                        .font_weight(FontWeight::MEDIUM)
                        .whitespace_nowrap()
                        .child(selected.label(language)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .justify_end()
                        // The AI Analysis window has its own chat surface and no
                        // device target; Compose's conversation window does not
                        // show one either.
                        .when(selected != Destination::Ai, |this| {
                            this.child(self.targets.clone())
                        })
                        .child(notification_button()),
                );
        } else {
            titlebar = titlebar
                .child(app_name(false))
                .child(div().flex_1())
                .when(selected != Destination::Ai, |this| {
                    this.child(self.targets.clone())
                })
                .child(notification_button());
        }
        // Popover surface: a full-window transparent backdrop closes the panel,
        // and the notification center renders the cards above it.
        let notification_backdrop = div()
            .id("notification-backdrop")
            .absolute()
            .inset_0()
            .bg(rgba(0x00000026))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.notifications.update(cx, |notifications, cx| {
                        notifications.close();
                        cx.notify();
                    });
                    cx.notify();
                }),
            );
        let notification_panel = div()
            .id("notification-popover")
            .absolute()
            .top(px(40.))
            .right(px(10.))
            .w(px(440.))
            // Block pointer events from reaching the closing backdrop underneath
            // so selecting or copying card text never dismisses the panel.
            .occlude()
            .child(self.notifications.clone());
        div()
            .id("studio-root")
            .key_context(if selected == Destination::LayoutInspector {
                "Inspector"
            } else {
                "Studio"
            })
            .track_focus(&self.focus)
            // Window-wide text selection: the layer owns the drag/copy state for
            // every selectable run the pages project into the window.
            .on_key_down(|event: &KeyDownEvent, window, cx| {
                if !event.keystroke.modifiers.secondary(cx) {
                    return;
                }
                if event.keystroke.key.to_ascii_lowercase().as_str() == "c" {
                    let text = TextSelection::selected_text(window, cx);
                    if !text.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        cx.stop_propagation();
                    }
                }
            })
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key.eq_ignore_ascii_case("escape")
                    && this.notifications.read(cx).is_open()
                {
                    this.notifications.update(cx, |notifications, cx| {
                        notifications.close();
                        cx.notify();
                    });
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(Self::open_cpu))
            .on_action(cx.listener(|this, _: &OpenActiveRouteFile, window, cx| {
                this.open_active_route_file(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RecentFilesActiveRoute, _, cx| {
                this.recent_files_active_route(cx);
            }))
            .on_action(cx.listener(|this, _: &CloseActiveRoute, _, cx| {
                this.close_active_route(cx);
            }))
            .on_action(cx.listener(|this, _: &FocusActiveSearch, window, cx| {
                this.focus_active_search(window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoToSourceActiveRoute, window, cx| {
                this.go_to_source_active_route(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleAllInspectorPanes, _, cx| {
                this.toggle_all_inspector_panes(cx);
            }))
            .on_action(
                cx.listener(|this, _: &StartCaptureActiveRoute, window, cx| {
                    this.start_capture_active_route(window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &OpenFolderActiveRoute, _, cx| {
                this.open_folder_active_route(cx);
            }))
            .on_action(cx.listener(|this, _: &ExportActiveRoute, _, cx| {
                this.export_active_route(cx);
            }))
            .on_action(cx.listener(|this, action: &OpenCaptureSettings, _, cx| {
                this.open_capture_settings(action.section, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousInspectorNode, _, cx| {
                this.inspector
                    .update(cx, |inspector, cx| inspector.select_previous_node(cx));
            }))
            .on_action(cx.listener(|this, _: &NextInspectorNode, _, cx| {
                this.inspector
                    .update(cx, |inspector, cx| inspector.select_next_node(cx));
            }))
            .on_action(cx.listener(|this, _: &ToggleSelectedInspectorNode, _, cx| {
                this.inspector
                    .update(cx, |inspector, cx| inspector.toggle_selected_node(cx));
            }))
            .on_action(
                cx.listener(|this, action: &menubar::RouteMenuAction, window, cx| {
                    this.run_route_menu(action.id, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &OpenBatteryReport, _, cx| {
                this.open_home_import(Destination::Battery, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenFrameStats, _, cx| {
                this.navigate(Destination::Frame, cx);
                this.frame
                    .update(cx, |frame, cx| frame.pick_import_frame_stats(cx));
            }))
            .on_action(cx.listener(|this, _: &ExportFrameCsv, _, cx| {
                this.navigate(Destination::Frame, cx);
                this.frame.update(cx, |frame, cx| frame.export_csv(cx));
            }))
            .on_action(cx.listener(|this, _: &ExportFrameJson, _, cx| {
                this.navigate(Destination::Frame, cx);
                this.frame.update(cx, |frame, cx| frame.export_json(cx));
            }))
            .on_action(cx.listener(Self::open_settings))
            .when(selected == Destination::Home, |this| {
                this.on_action(cx.listener(|this, _: &OpenHomeTrace, _, cx| {
                    this.open_home_import(Destination::Trace, cx);
                }))
                .on_action(cx.listener(|this, _: &OpenHomeHprof, _, cx| {
                    this.open_home_import(Destination::Memory, cx);
                }))
            })
            .on_action(cx.listener(Self::open_inspector_archive))
            .on_action(cx.listener(|this, _: &NextInspectorWindow, _, cx| {
                this.enter_inspector_for_action(cx);
                this.inspector
                    .update(cx, |inspector, cx| inspector.cycle_window(cx));
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleInspectorHierarchy, _, cx| {
                this.enter_inspector_for_action(cx);
                this.inspector
                    .update(cx, |inspector, cx| inspector.toggle_hierarchy(cx));
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleInspectorFindings, _, cx| {
                this.enter_inspector_for_action(cx);
                this.inspector
                    .update(cx, |inspector, cx| inspector.toggle_findings(cx));
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleInspectorDetails, _, cx| {
                this.enter_inspector_for_action(cx);
                this.inspector
                    .update(cx, |inspector, cx| inspector.toggle_details(cx));
                cx.notify();
            }))
            .on_action(cx.listener(Self::open_ai_workspace))
            .on_action(
                cx.listener(|this, _: &ToggleLayoutHideHierarchy, window, cx| {
                    this.toggle_layout_menu(LayoutMenuToggle::HideInvisibleHierarchy, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &ToggleLayoutHideFindings, window, cx| {
                    this.toggle_layout_menu(LayoutMenuToggle::HideInvisibleFindings, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &ToggleLayoutHideIndices, window, cx| {
                    this.toggle_layout_menu(LayoutMenuToggle::HideHierarchyIndices, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &ToggleLayoutShowLayers, window, cx| {
                this.toggle_layout_menu(LayoutMenuToggle::ShowLayerButtons, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleLayoutShowBounds, window, cx| {
                this.toggle_layout_menu(LayoutMenuToggle::ShowVisibleBounds, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleLayoutShowIds, window, cx| {
                this.toggle_layout_menu(LayoutMenuToggle::ShowIds, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusCpuSearch, window, cx| {
                if this.destination == Destination::Cpu {
                    this.cpu.update(cx, |cpu, cx| cpu.focus_search(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &PrepareCurrentAi, window, cx| {
                this.prepare_ai(window, cx);
            }))
            .size_full()
            .flex()
            .bg(background)
            .text_color(primary_text)
            .text_size(px(typography::BODY))
            .flex_col()
            .child(TextSelectionLayer)
            .child(
                TitleBar::new()
                    .h(px(36.))
                    .pl_0()
                    .bg(background)
                    .border_b_1()
                    .border_color(border)
                    .child(titlebar),
            )
            .child(menubar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .id("navigation")
                            .overflow_y_scroll()
                            .w(px(if collapsed { 54. } else { 216. }))
                            .flex_shrink_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .p_2()
                            .bg(background)
                            .border_r_1()
                            .border_color(border)
                            .children(primary_navigation.into_iter().map(|destination| {
                                let is_selected = destination == selected;
                                div()
                                    .h(px(36.))
                                    .w_full()
                                    .rounded_md()
                                    .bg(if is_selected {
                                        selected_row
                                    } else {
                                        rgba(0x00000000)
                                    })
                                    .child(
                                        navigation_tooltip(
                                            Button::new(("destination", destination as usize))
                                                .ghost()
                                                .h(px(36.))
                                                .w_full()
                                                .text_color(if is_selected {
                                                    accent
                                                } else {
                                                    secondary_text
                                                })
                                                .child(navigation_entry_content(
                                                    destination,
                                                    language,
                                                    collapsed,
                                                    if is_selected {
                                                        accent
                                                    } else {
                                                        secondary_text
                                                    },
                                                )),
                                            destination,
                                            language,
                                            collapsed,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.navigate(destination, cx);
                                            }),
                                        ),
                                    )
                            }))
                            .child(div().flex_1())
                            .child(
                                div().h(px(36.)).w_full().rounded_md().child(
                                    navigation_tooltip(
                                        Button::new("navigation-ai")
                                            .ghost()
                                            .h(px(36.))
                                            .w_full()
                                            .text_color(secondary_text)
                                            .child(navigation_entry_content(
                                                Destination::Ai,
                                                language,
                                                collapsed,
                                                secondary_text,
                                            )),
                                        Destination::Ai,
                                        language,
                                        collapsed,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.set_destination(Destination::Ai, cx);
                                            cx.notify();
                                        },
                                    )),
                                ),
                            )
                            .child(div().h(px(1.)).my_2().bg(border))
                            .child(
                                div()
                                    .h(px(36.))
                                    .w_full()
                                    .rounded_md()
                                    .bg(if selected == Destination::Settings {
                                        selected_row
                                    } else {
                                        rgba(0x00000000)
                                    })
                                    .child(
                                        navigation_tooltip(
                                            Button::new("navigation-settings")
                                                .ghost()
                                                .h(px(36.))
                                                .w_full()
                                                .text_color(if selected == Destination::Settings {
                                                    accent
                                                } else {
                                                    secondary_text
                                                })
                                                .child(navigation_entry_content(
                                                    Destination::Settings,
                                                    language,
                                                    collapsed,
                                                    if selected == Destination::Settings {
                                                        accent
                                                    } else {
                                                        secondary_text
                                                    },
                                                )),
                                            Destination::Settings,
                                            language,
                                            collapsed,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.set_destination(Destination::Settings, cx);
                                                cx.notify();
                                            }),
                                        ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .bg(background)
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            // CPU, Inspector, Source Workspaces, Benchmark and Settings
                            // render their own headers directly below the title bar, so they
                            // have no shell page-title row; other pages keep the page chrome.
                            .children(
                                (selected != Destination::Home
                                    && selected != Destination::Cpu
                                    && selected != Destination::Memory
                                    && selected != Destination::MethodRecording
                                    && selected != Destination::LayoutInspector
                                    && selected != Destination::Network
                                    && selected != Destination::Startup
                                    && selected != Destination::Gpu
                                    && selected != Destination::Battery
                                    && selected != Destination::Trace
                                    && selected != Destination::Frame
                                    && selected != Destination::SourceWorkspaces
                                    && selected != Destination::Benchmark
                                    && selected != Destination::Settings
                                    && selected != Destination::Ai)
                                    .then(|| {
                                        div()
                                            .h(px(56.))
                                            .flex()
                                            .items_center()
                                            .px_4()
                                            .border_b_1()
                                            .border_color(border)
                                            .bg(background)
                                            .gap_3()
                                            .child(
                                                div()
                                                    .text_color(primary_text)
                                                    .child(selected.label(language)),
                                            )
                                            .child(
                                                Button::new("prepare-current-ai")
                                                    .label(
                                                        language
                                                            .text(TextKey::ShellPrepareAiAnalysis),
                                                    )
                                                    .disabled(matches!(
                                                        selected,
                                                        Destination::Home
                                                            | Destination::Settings
                                                            | Destination::Ai
                                                            | Destination::Capture
                                                    ))
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.prepare_ai(window, cx)
                                                        },
                                                    )),
                                            )
                                            .child(
                                                Button::new("open-captured-cpu")
                                                    .label(
                                                        language
                                                            .text(TextKey::ShellOpenCapturedCpu),
                                                    )
                                                    .disabled(self.captured.is_none())
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.open_captured(cx)
                                                    })),
                                            )
                                    }),
                            )
                            .child({
                                // The CPU report is a fill-height layout with its
                                // own internal viewports; every other page keeps
                                // the page-level vertical scroll.
                                let workspace = div()
                                    .id("workspace")
                                    .bg(background)
                                    .flex_1()
                                    .min_h_0()
                                    .child(body);
                                if matches!(
                                    selected,
                                    Destination::Home
                                        | Destination::Gpu
                                        | Destination::Battery
                                        | Destination::Network
                                        | Destination::Startup
                                        | Destination::Cpu
                                        | Destination::Memory
                                        | Destination::LayoutInspector
                                        | Destination::Settings
                                ) {
                                    workspace.overflow_hidden()
                                } else {
                                    workspace.overflow_y_scroll()
                                }
                            }),
                    ),
            )
            .when(notifications_open, |this| {
                this.child(notification_backdrop).child(notification_panel)
            })
    }
}
