use super::*;

impl InspectorWorkspace {
    pub fn new(language: Language, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(language.text(TextKey::InspectorSearchNodesPlaceholder))
        });
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        Self {
            language,
            compiler_reports: compiler_reports::CompilerReportUi::default(),
            export: export::ExportUi::default(),
            preferences: LayoutPreferences::default(),
            frame_show_system_composables: LayoutPreferences::default().show_system_composables,
            import_timing: ImportTiming::default(),
            hovered: None,
            archive: None,
            timeline: timeline::History::default(),
            timeline_scroll: ScrollHandle::new(),
            timeline_reveal_selected: false,
            window: 0,
            selected: None,
            isolation: hierarchy::IsolationState::default(),
            hidden: BTreeSet::new(),
            collapsed: BTreeSet::new(),
            search,
            show_hierarchy: true,
            show_findings: true,
            show_details: true,
            details_tab: DetailsTab::Overview,
            findings_tone: FindingsTone::All,
            findings: Arc::new(LayoutAnalysis::default()),
            findings_ui: findings::UiState::default(),
            selected_finding: None,
            zoom: 1.0,
            show_bounds: true,
            compatible_capture: false,
            agent_capture: false,
            auto_scan: live::ScanLoop::default(),
            auto_scan_task: None,
            resume_auto_scan_after_confirmation_pending: false,
            capturing: false,
            busy: false,
            error: None,
            generation: 0,
            cancel: CancellationToken::new(),
            studio: None,
            target_serial: None,
            capture_target: CaptureTargetMode::ForegroundApp,
            app_only: true,
            screenshot_image: None,
            screenshot_image_source: None,
            compose_agent: false,
            compose_inspection_confirmation_pending: false,
            compose_bridge: None,
            hierarchy_width: HIERARCHY_WIDTH,
            properties_width: PROPERTIES_WIDTH,
            findings_height: FINDINGS_HEIGHT,
            pane_drag: None,
            hierarchy_scroll: UniformListScrollHandle::new(),
            hierarchy_cache: hierarchy::HierarchyCache::default(),
            preview_cache: hierarchy::PreviewCache::default(),
            preview_pan: (0.0, 0.0),
            preview_drag: None,
            preview_bar_drag: None,
            preview_metrics: Arc::new(Mutex::new(None)),
        }
    }

    /// Applies presentation-only preferences without changing immutable archive
    /// evidence, selection, or temporary hidden-layer state. System-Composable
    /// visibility is latched when the next frame is published. Capture multipliers
    /// do not relax the import adapter's independent ZIP safety limits.
    pub fn apply_preferences(&mut self, preferences: LayoutPreferences, cx: &mut Context<Self>) {
        if self.preferences == preferences && self.show_bounds == preferences.show_visible_bounds {
            return;
        }
        self.preferences = preferences;
        self.show_bounds = preferences.show_visible_bounds;
        self.hovered = None;
        cx.notify();
    }

    /// Inspector targets the device's foreground app, independently of the
    /// process selected for other profilers.
    pub fn set_target(&mut self, serial: Option<String>, cx: &mut Context<Self>) {
        if self.target_serial != serial {
            self.stop_live_capture(cx);
            self.compose_bridge = None;
            self.compose_agent = false;
            self.compose_inspection_confirmation_pending = false;
            self.cancel.cancel();
            self.export.invalidate();
            self.generation += 1;
            if !self.capturing {
                self.busy = false;
            }
        }
        self.target_serial = serial;
        cx.notify();
    }

    pub fn set_studio(&mut self, studio: WeakEntity<crate::shell::Studio>) {
        self.studio = Some(studio);
    }

    pub fn set_language(
        &mut self,
        language: Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.language = language;
        let placeholder = language.text(TextKey::InspectorSearchNodesPlaceholder);
        self.search.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx)
        });
        cx.notify();
    }

    /// Publishes one already-validated host protocol frame. Transport ownership
    /// stays outside the UI entity; this method only applies the generation-safe
    /// bounded projection to the existing Inspector canvas and panes.
    pub fn publish_protocol_frame(
        &mut self,
        frame: InspectorProtocolFrame,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let source = if frame.from_agent {
            timeline::Source::Agent
        } else {
            timeline::Source::Adb
        };
        self.publish_frame(frame, source, false, cx)
    }

    pub(super) fn publish_frame(
        &mut self,
        frame: InspectorProtocolFrame,
        source: timeline::Source,
        replace_history: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if frame.generation < self.generation {
            return Err(self
                .language
                .text(TextKey::ProfilerInspectorStaleFrame)
                .into());
        }
        let findings = frame
            .archive
            .analyze_window(&frame.archive.default_window_id)
            .map_err(|error| error.to_string())?;
        self.generation = frame.generation;
        let archive = Arc::new(frame.archive);
        let show_system_composables = self.preferences.show_system_composables;
        if replace_history {
            self.timeline.replace(
                archive,
                source,
                show_system_composables,
                ImportTiming::default(),
            );
        } else {
            self.timeline.append(
                archive,
                source,
                show_system_composables,
                ImportTiming::default(),
            );
        }
        self.display_timeline_frame(self.timeline.selected().cloned(), findings, cx);
        Ok(())
    }

    pub(super) fn display_timeline_frame(
        &mut self,
        frame: Option<timeline::Frame>,
        findings: LayoutAnalysis,
        cx: &mut Context<Self>,
    ) {
        self.cancel.cancel();
        self.export.invalidate();
        let source = frame.as_ref().map(|frame| frame.source);
        self.frame_show_system_composables = frame
            .as_ref()
            .is_some_and(|frame| frame.show_system_composables);
        self.import_timing.clear();
        if let Some(frame) = &frame {
            self.import_timing = frame.import_timing;
        }
        self.archive = frame.map(|frame| frame.archive);
        self.window = self
            .archive
            .as_ref()
            .and_then(|archive| {
                archive
                    .windows
                    .iter()
                    .position(|window| window.id == archive.default_window_id)
            })
            .unwrap_or(0);
        self.screenshot_image = None;
        self.screenshot_image_source = None;
        self.findings = Arc::new(findings);
        self.findings_ui = findings::UiState::default();
        self.selected_finding = None;
        self.compatible_capture = source == Some(timeline::Source::Adb);
        self.agent_capture = source == Some(timeline::Source::Agent);
        self.compose_agent = source == Some(timeline::Source::Compose);
        self.compose_inspection_confirmation_pending = false;
        self.selected = None;
        self.isolation = hierarchy::IsolationState::default();
        self.hovered = None;
        self.hidden.clear();
        self.collapsed.clear();
        self.hierarchy_cache.invalidate();
        self.preview_cache = hierarchy::PreviewCache::default();
        if !self.auto_scan.enabled {
            self.hierarchy_scroll.scroll_to_item(0, ScrollStrategy::Top);
            self.zoom = 1.0;
            self.preview_pan = (0.0, 0.0);
        }
        self.preview_drag = None;
        self.preview_bar_drag = None;
        self.timeline_reveal_selected = true;
        self.busy = false;
        self.error = None;
        cx.notify();
    }

    pub fn analysis_request(&self) -> Result<aps_ai::AnalysisRequest, String> {
        use crate::evidence::{clipped, object, request};
        if self.busy {
            return Err(self
                .language
                .text(TextKey::ProfilerInspectorWaitQuery)
                .into());
        }
        let archive = self
            .archive
            .as_ref()
            .ok_or_else(|| self.language.text(TextKey::ProfilerInspectorImportFirst))?;
        let window = archive.windows.get(self.window).ok_or_else(|| {
            self.language
                .text(TextKey::ProfilerInspectorWindowUnavailable)
        })?;
        let rows = window
            .nodes
            .iter()
            .skip(self.selected_index().unwrap_or(0))
            .take(12)
            .map(|node| {
                object([
                    ("id", clipped(&node.id, 256).into()),
                    ("kind", format!("{:?}", node.kind).into()),
                    ("class", clipped(&node.class_name, 512).into()),
                    ("depth", node.depth.into()),
                    ("visible", node.visible.into()),
                    ("alpha", node.alpha.into()),
                    (
                        "resourceName",
                        node.resource_name
                            .as_deref()
                            .map_or(aps_json::Value::Null, |value| clipped(value, 512).into()),
                    ),
                ])
            })
            .collect();
        request(
            "layout-inspector",
            "Current bounded Inspector hierarchy projection; runtime values and screenshot pixels are excluded.",
            &format!(
                "package={} window={} nodes={}",
                archive.frame.package_name,
                window.id,
                window.nodes.len()
            ),
            rows,
        )
    }

    pub(super) fn selected_is_compose(&self) -> bool {
        self.archive
            .as_ref()
            .and_then(|archive| archive.windows.get(self.window))
            .and_then(|window| {
                self.selected
                    .as_ref()
                    .and_then(|id| window.nodes.iter().find(|node| &node.id == id))
            })
            .is_some_and(|node| node.kind == NodeKind::Compose)
    }

    pub(super) fn selected_index(&self) -> Option<usize> {
        let archive = self.archive.as_ref()?;
        let window = archive.windows.get(self.window)?;
        let selected = self.selected.as_deref()?;
        window.nodes.iter().position(|node| node.id == selected)
    }

    pub(super) fn node(&self, index: usize) -> Option<&LayoutNode> {
        self.archive
            .as_ref()?
            .windows
            .get(self.window)?
            .nodes
            .get(index)
    }

    pub fn pick(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.pause_auto_scan();
        self.busy = true;
        self.generation += 1;
        let generation = self.generation;
        cx.notify();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                self.language
                    .text(TextKey::InspectorImportInspectorArchive)
                    .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let result = picker.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.busy = false;
                match result {
                    Ok(Ok(Some(paths))) if paths.len() == 1 => this.open(paths[0].clone(), cx),
                    Ok(Err(_)) => {
                        this.error =
                            Some(this.language.text(TextKey::ProfilerFilePickerFailed).into())
                    }
                    _ => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Debug-only entry for native verification: opens a real archive without
    /// driving the platform file picker. Release builds never see this method.
    #[cfg(debug_assertions)]
    pub(crate) fn open_debug_archive(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.open(path, cx);
    }

    /// One-shot capture used when the Layout Inspector page is entered or the
    /// selected device changes: it fills an empty page without a manual Refresh
    /// click, while never re-capturing over an existing frame or racing another
    /// capture. The Refresh button keeps working for later refresh cycles.
    pub fn capture_if_idle(&mut self, cx: &mut Context<Self>) {
        if self.archive.is_some()
            || self.busy
            || self.capturing
            || self.compose_agent
            || self.compose_inspection_confirmation_pending
        {
            return;
        }
        if self
            .target_serial
            .as_deref()
            .is_none_or(|serial| serial.is_empty())
        {
            return;
        }
        self.refresh(cx);
    }

    /// One background capture at a time; cancellation keeps it busy until reaped.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.pause_auto_scan();
        self.capture_once(cx);
    }

    pub(super) fn capture_once(&mut self, cx: &mut Context<Self>) {
        if self.compose_inspection_confirmation_pending {
            return;
        }
        if self.compose_agent {
            self.capture_compose(cx);
            return;
        }
        if self.busy || self.capturing {
            return;
        }
        let Some(serial) = self
            .target_serial
            .clone()
            .filter(|serial| !serial.is_empty())
        else {
            self.error = Some(self.language.text(TextKey::InspectorNoDevice).into());
            cx.notify();
            return;
        };
        self.cancel.cancel();
        self.cancel = CancellationToken::new();
        let cancel = self.cancel.clone();
        self.generation += 1;
        let generation = self.generation;
        self.busy = true;
        self.capturing = true;
        self.error = None;
        self.compose_inspection_confirmation_pending = false;
        let target = match self.capture_target {
            CaptureTargetMode::ForegroundApp => {
                aps_layout_inspector::CompatibleTarget::ForegroundApp
            }
            CaptureTargetMode::SystemUi => aps_layout_inspector::CompatibleTarget::SystemUi,
        };
        let task = cx.background_executor().spawn(async move {
            aps_adb::validate_serial(&serial).map_err(|error| error.to_string())?;
            let adb = aps_adb::AdbLocator::new()
                .locate(None)
                .map_err(|error| error.to_string())?;
            aps_layout_inspector::capture_compatible(&adb, &serial, target, generation, &cancel)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.capturing = false;
                this.busy = false;
                if this.generation == generation {
                    match result {
                        Ok(frame) => {
                            let from_agent = frame.from_agent;
                            match this.publish_protocol_frame(frame, cx) {
                                Ok(()) => {
                                    this.agent_capture = from_agent;
                                    this.compatible_capture = !from_agent;
                                    this.compose_agent = false;
                                    this.app_only = false;
                                }
                                Err(error) => this.error = Some(error),
                            }
                        }
                        Err(error) => this.error = Some(error),
                    }
                    this.continue_auto_scan(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn prepare_compose(&mut self, cx: &mut Context<Self>) {
        self.pause_auto_scan();
        if self.busy || self.capturing {
            return;
        }
        let Some(serial) = self
            .target_serial
            .clone()
            .filter(|serial| !serial.is_empty())
        else {
            self.error = Some(self.language.text(TextKey::InspectorNoDevice).into());
            cx.notify();
            return;
        };
        if self.capture_target != CaptureTargetMode::ForegroundApp {
            self.error = Some(
                "Full Compose inspection requires an app process, not System UI capture".into(),
            );
            cx.notify();
            return;
        }
        self.cancel.cancel();
        self.cancel = CancellationToken::new();
        let cancel = self.cancel.clone();
        self.generation += 1;
        let generation = self.generation;
        self.busy = true;
        self.capturing = true;
        self.error = None;
        self.compose_bridge = None;
        let task = cx.background_executor().spawn(async move {
            let adb = aps_adb::AdbLocator::new()
                .locate(None)
                .map_err(|error| error.to_string())?;
            aps_layout_inspector::ComposeBridge::preflight_foreground(
                adb.executable,
                &serial,
                &cancel,
            )
            .map(Arc::new)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                this.capturing = false;
                if this.generation == generation {
                    match result {
                        Ok(bridge) => {
                            this.compose_bridge = Some(bridge);
                            this.compose_inspection_confirmation_pending = true;
                        }
                        Err(error) => this.error = Some(error),
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn capture_compose(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.capturing {
            return;
        }
        let Some(bridge) = self.compose_bridge.clone() else {
            self.compose_agent = false;
            self.prepare_compose(cx);
            return;
        };
        self.cancel.cancel();
        self.cancel = CancellationToken::new();
        let cancel = self.cancel.clone();
        self.generation += 1;
        let generation = self.generation;
        self.busy = true;
        self.capturing = true;
        self.error = None;
        self.compose_inspection_confirmation_pending = false;
        let task = cx
            .background_executor()
            .spawn(async move { bridge.capture(generation, &cancel) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                this.capturing = false;
                if this.generation == generation {
                    match result {
                        Ok(frame) => {
                            match this.publish_frame(frame, timeline::Source::Compose, false, cx) {
                                Ok(()) => {
                                    this.compose_agent = true;
                                    this.app_only = false;
                                }
                                Err(error) => this.error = Some(error),
                            }
                        }
                        Err(error) => {
                            this.error = Some(error);
                            this.compose_agent = false;
                            this.compose_bridge = None;
                        }
                    }
                    this.continue_auto_scan(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn cancel_operation(&mut self, cx: &mut Context<Self>) {
        self.pause_auto_scan();
        self.resume_auto_scan_after_confirmation_pending = false;
        self.cancel.cancel();
        self.export.invalidate();
        self.generation += 1;
        if !self.capturing {
            self.busy = false;
        }
        self.error = Some(
            self.language
                .text(TextKey::ImportOperationCancelledPreviousPublishedPageRetained)
                .into(),
        );
        cx.notify();
    }

    pub(super) fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.pause_auto_scan();
        let recent_path = path.clone();
        let started = std::time::Instant::now();
        self.cancel.cancel();
        self.export.invalidate();
        self.cancel = CancellationToken::new();
        let cancel = self.cancel.clone();
        self.generation += 1;
        let generation = self.generation;
        self.busy = true;
        self.error = None;
        let task = cx.background_executor().spawn(async move {
            InspectorArchive::open(&path, &cancel).map_err(|e| e.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.busy = false;
                match result {
                    Ok(archive) => {
                        if this
                            .publish_frame(
                                InspectorProtocolFrame {
                                    archive,
                                    generation,
                                    from_agent: false,
                                },
                                timeline::Source::Offline,
                                true,
                                cx,
                            )
                            .is_ok()
                        {
                            this.import_timing = ImportTiming::completed(started);
                            if let Some(frame) = this.timeline.selected_mut() {
                                frame.import_timing = this.import_timing;
                            }
                            cx.emit(crate::home_recent::RecentArtifactOpened {
                                feature: crate::home_recent::HomeFeature::Layout,
                                path: recent_path,
                            });
                        }
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn open_recent_archive(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.open(path, cx);
    }

    pub fn cycle_window(&mut self, cx: &mut Context<Self>) {
        if let Some(archive) = &self.archive
            && !archive.windows.is_empty()
        {
            let next = (self.window + 1) % archive.windows.len();
            self.select_window(next, cx);
        }
    }

    pub(super) fn select_window(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.busy || self.capturing || self.window == index {
            return;
        }
        if let Some(archive) = &self.archive
            && let Some(window) = archive.windows.get(index)
        {
            let findings = match archive.analyze_window(&window.id) {
                Ok(findings) => findings,
                Err(error) => {
                    self.error = Some(error.to_string());
                    cx.notify();
                    return;
                }
            };
            self.pause_auto_scan();
            self.window = index;
            self.findings = Arc::new(findings);
            self.findings_ui = findings::UiState::default();
            self.selected_finding = None;
            self.selected = None;
            self.isolation = hierarchy::IsolationState::default();
            self.hovered = None;
            self.hidden.clear();
            self.collapsed.clear();
            self.hierarchy_cache.invalidate();
            self.hierarchy_scroll.scroll_to_item(0, ScrollStrategy::Top);
            self.zoom = 1.0;
            self.preview_pan = (0.0, 0.0);
            cx.notify();
        }
    }

    pub fn toggle_hierarchy(&mut self, cx: &mut Context<Self>) {
        self.show_hierarchy = !self.show_hierarchy;
        cx.emit(InspectorPanelsChanged);
        cx.notify();
    }

    pub fn toggle_findings(&mut self, cx: &mut Context<Self>) {
        self.show_findings = !self.show_findings;
        cx.emit(InspectorPanelsChanged);
        cx.notify();
    }

    pub fn toggle_details(&mut self, cx: &mut Context<Self>) {
        self.show_details = !self.show_details;
        cx.emit(InspectorPanelsChanged);
        cx.notify();
    }

    /// Pane visibility for the shell-owned native menu.
    pub fn panel_visibility(&self) -> InspectorPanelVisibility {
        InspectorPanelVisibility {
            hierarchy: self.show_hierarchy,
            findings: self.show_findings,
            details: self.show_details,
        }
    }

    pub(super) fn set_capture_target(&mut self, mode: CaptureTargetMode, cx: &mut Context<Self>) {
        if self.capture_target != mode {
            self.stop_live_capture(cx);
            if self.capturing {
                self.cancel_operation(cx);
            }
            self.compose_bridge = None;
            self.compose_agent = false;
            self.compose_inspection_confirmation_pending = false;
            self.capture_target = mode;
            cx.notify();
        }
    }

    pub(super) fn header_toolbar(
        &self,
        language: Language,
        colors: &StudioColors,
        archive: Option<&Arc<InspectorArchive>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Compose order: capture target, optional window selector, status, then the
        // right-aligned scan control immediately before the trailing divider.
        let mut controls = div()
            .id("inspector-header-controls")
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .overflow_x_scroll()
            .child(capture_target_control(
                language,
                colors,
                self.capture_target,
                cx,
            ));
        if let Some(archive) = archive.filter(|archive| !archive.windows.is_empty()) {
            controls = controls.child(windows::selector(
                language,
                colors,
                archive,
                self.window,
                !self.busy && !self.capturing,
                cx,
            ));
        }
        controls = controls
            .child(header_divider(colors))
            .child(
                div()
                    .h(px(7.))
                    .w(px(7.))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(colors.warning),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(studio::FONT_SUPPORTING))
                    .text_color(colors.warning)
                    .whitespace_nowrap()
                    .child(if self.compatible_capture {
                        language.text(TextKey::InspectorCompatibleView).to_owned()
                    } else if self.agent_capture {
                        language.text(TextKey::InspectorAgentView).to_owned()
                    } else if self
                        .timeline
                        .selected()
                        .is_some_and(|frame| frame.source == timeline::Source::Compose)
                    {
                        language.text(TextKey::InspectorComposeAgent).to_owned()
                    } else if archive.is_some() {
                        language.text(TextKey::InspectorOfflineArchive).to_owned()
                    } else if let Some(serial) = &self.target_serial {
                        language.format(TextKey::InspectorDeviceLinked, &[("serial", serial)])
                    } else {
                        language
                            .text(TextKey::InspectorLiveCaptureUnavailable)
                            .to_owned()
                    }),
            )
            .children(
                (self.busy && self.capturing && !self.export.active).then(|| {
                    div()
                        .id("inspector-capture-progress")
                        .flex_shrink_0()
                        .text_size(px(studio::FONT_SUPPORTING))
                        .text_color(colors.muted_text)
                        .whitespace_nowrap()
                        .child(crate::studio::selectable(
                            language.text(TextKey::InspectorCapturingCompatible),
                        ))
                }),
            )
            .child(div().flex_1())
            .child(compose_agent_control(
                language,
                colors,
                archive
                    .and_then(|archive| archive.compose.as_ref())
                    .is_some(),
                self.compose_agent,
                !self.busy && !self.capturing,
                cx,
            ))
            .child(scan_mode_control(
                language,
                colors,
                !self.busy && self.target_serial.is_some(),
                self.auto_scan.enabled,
                cx,
            ));

        div()
            .id("inspector-header-toolbar")
            .h(px(HEADER_TOOLBAR_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .bg(colors.toolbar)
            .border_b_1()
            .border_color(colors.border)
            .child(controls)
            .child(header_divider(colors))
            .child(
                panel_toggle_button(
                    "inspector-toggle-hierarchy",
                    IconName::PanelLeft,
                    language.text(TextKey::InspectorToggleHierarchy),
                    self.show_hierarchy,
                    colors,
                )
                .flex_shrink_0()
                .on_click(cx.listener(|this, _, _, cx| this.toggle_hierarchy(cx))),
            )
            .child(
                panel_toggle_button(
                    "inspector-toggle-findings",
                    IconName::PanelBottom,
                    language.text(TextKey::InspectorToggleFindings),
                    self.show_findings,
                    colors,
                )
                .flex_shrink_0()
                .on_click(cx.listener(|this, _, _, cx| this.toggle_findings(cx))),
            )
            .child(
                panel_toggle_button(
                    "inspector-toggle-details",
                    IconName::PanelRight,
                    language.text(TextKey::InspectorToggleDetails),
                    self.show_details,
                    colors,
                )
                .flex_shrink_0()
                .on_click(cx.listener(|this, _, _, cx| this.toggle_details(cx))),
            )
            .child(
                toolbar_button(
                    "inspector-run-ai",
                    language.text(TextKey::FoundationAiAnalysis),
                    self.archive.is_some() && !self.busy,
                    false,
                    colors,
                )
                .on_click(cx.listener(|_, _, window, cx| {
                    // Route through the shell after this Inspector entity update
                    // has returned; prepare_ai reads the Inspector snapshot.
                    window.dispatch_action(Box::new(crate::shell::PrepareCurrentAi), cx)
                })),
            )
            .into_any_element()
    }

    pub(super) fn toggle_hidden(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.hidden.remove(&id) {
            self.hidden.insert(id);
        }
        self.preview_cache = hierarchy::PreviewCache::default();
        cx.notify();
    }

    pub(super) fn toggle_collapsed(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&id) {
            self.collapsed.insert(id);
        }
        self.hierarchy_cache.invalidate();
        cx.notify();
    }

    pub(super) fn isolate_selected(&mut self, cx: &mut Context<Self>) {
        let Some(nodes) = self
            .archive
            .as_ref()
            .and_then(|archive| archive.windows.get(self.window))
            .map(|window| window.nodes.as_slice())
        else {
            return;
        };
        self.isolation = self.isolation.isolate(self.selected.as_deref(), nodes);
        self.hierarchy_cache.invalidate();
        self.preview_cache = hierarchy::PreviewCache::default();
        self.preview_pan = (0.0, 0.0);
        cx.notify();
    }

    pub(super) fn isolate_parent(&mut self, cx: &mut Context<Self>) {
        let Some(nodes) = self
            .archive
            .as_ref()
            .and_then(|archive| archive.windows.get(self.window))
            .map(|window| window.nodes.as_slice())
        else {
            return;
        };
        self.isolation = self.isolation.parent(nodes);
        self.hierarchy_cache.invalidate();
        self.preview_cache = hierarchy::PreviewCache::default();
        self.preview_pan = (0.0, 0.0);
        cx.notify();
    }

    pub(super) fn clear_isolation(&mut self, cx: &mut Context<Self>) {
        if !self.isolation.active() {
            return;
        }
        self.isolation = self.isolation.clear();
        self.hierarchy_cache.invalidate();
        self.preview_cache = hierarchy::PreviewCache::default();
        self.preview_pan = (0.0, 0.0);
        cx.notify();
    }

    /// Visible hierarchy row indices: collapsed subtrees and unmatched search
    /// results are pruned, mirroring Compose HierarchyTreeState.displayRows.
    pub(super) fn visible_rows(&mut self, cx: &Context<Self>) -> Arc<Vec<usize>> {
        self.hierarchy_snapshot(cx)
            .map(|snapshot| snapshot.rows.clone())
            .unwrap_or_default()
    }

    pub(super) fn hierarchy_snapshot(
        &mut self,
        cx: &Context<Self>,
    ) -> Option<Arc<hierarchy::HierarchySnapshot>> {
        let archive = self.archive.as_ref()?;
        let query = self.search.read(cx).value().to_lowercase();
        self.hierarchy_cache.get_with_isolation(
            archive,
            self.window,
            self.preferences,
            self.frame_show_system_composables,
            &query,
            &self.collapsed,
            self.isolation.root_id.as_deref(),
        )
    }

    pub(super) fn reveal_selected_node(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.selected_index() else {
            return;
        };
        let Some(archive) = self.archive.clone() else {
            return;
        };
        let Some(nodes) = archive.windows.get(self.window).map(|window| &window.nodes) else {
            return;
        };
        if hierarchy::reveal_ancestors(nodes, index, &mut self.collapsed) {
            self.hierarchy_cache.invalidate();
        }
        let query = self.search.read(cx).value().to_lowercase();
        if !query.trim().is_empty() && !row_matches(&nodes[index], query.trim()) {
            self.search
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        let Some(snapshot) = self.hierarchy_snapshot(cx) else {
            return;
        };
        if let Some(position) = snapshot
            .rows
            .iter()
            .position(|&node_index| node_index == index)
        {
            // Non-strict Nearest preserves the current viewport when the row
            // is already fully visible, including repeated clicks on the canvas.
            self.hierarchy_scroll
                .scroll_to_item(position, ScrollStrategy::Nearest);
            let (left, right) = hierarchy_label_bounds(
                &nodes[index],
                &snapshot.numbers[index],
                snapshot.display_depths[index],
                self.preferences,
            );
            let scroll = self.hierarchy_scroll.0.borrow().base_handle.clone();
            let bounds_width = f32::from(scroll.bounds().size.width);
            let viewport_width = (if bounds_width > 0.0 {
                bounds_width
            } else {
                self.hierarchy_width
            } - hierarchy_list::SCROLLBAR_INSET)
                .max(0.0);
            let offset = scroll.offset();
            let next_x = hierarchy::reveal_horizontal_offset(
                left,
                right,
                viewport_width,
                snapshot.content_width.max(self.hierarchy_width),
                f32::from(offset.x),
            );
            scroll.set_offset(point(px(next_x), offset.y));
        }
    }

    pub(super) fn begin_pane_drag(
        &mut self,
        kind: PaneDragKind,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pane_drag = Some(PaneDrag {
            kind,
            start_x: f32::from(event.position.x),
            start_y: f32::from(event.position.y),
            start_hierarchy: self.hierarchy_width,
            start_properties: self.properties_width,
            start_findings: self.findings_height,
            available_width: f32::from(window.bounds().size.width),
            available_height: f32::from(window.bounds().size.height),
        });
        cx.notify();
    }

    /// Compose PaneLayout.dragHierarchy/dragProperties and FindingsLayout.drag:
    /// deltas are applied against the drag-start sizes and clamped so the
    /// canvas keeps at least 320 dp and findings keeps 56 dp / max 50% height.
    pub(super) fn update_pane_drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.pane_drag else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.pane_drag = None;
            cx.notify();
            return;
        }
        match drag.kind {
            PaneDragKind::Hierarchy => {
                let delta = f32::from(event.position.x) - drag.start_x;
                let maximum = (drag.available_width
                    - drag.start_properties
                    - 2.0 * SPLITTER
                    - CANVAS_MIN_WIDTH)
                    .clamp(HIERARCHY_MIN_WIDTH, HIERARCHY_MAX_WIDTH);
                self.hierarchy_width =
                    (drag.start_hierarchy + delta).clamp(HIERARCHY_MIN_WIDTH, maximum);
            }
            PaneDragKind::Properties => {
                let delta = f32::from(event.position.x) - drag.start_x;
                let maximum = (drag.available_width
                    - drag.start_hierarchy
                    - 2.0 * SPLITTER
                    - CANVAS_MIN_WIDTH)
                    .clamp(PROPERTIES_MIN_WIDTH, PROPERTIES_MAX_WIDTH);
                self.properties_width =
                    (drag.start_properties - delta).clamp(PROPERTIES_MIN_WIDTH, maximum);
            }
            PaneDragKind::Findings => {
                let delta = f32::from(event.position.y) - drag.start_y;
                let maximum = (drag.available_height * FINDINGS_MAX_RATIO).max(FINDINGS_MIN_HEIGHT);
                self.findings_height =
                    (drag.start_findings - delta).clamp(FINDINGS_MIN_HEIGHT, maximum);
            }
        }
        cx.notify();
    }

    pub(super) fn end_pane_drag(&mut self, cx: &mut Context<Self>) {
        if self.pane_drag.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn preview_limits(&self) -> (f32, f32) {
        let Ok(Some(metrics)) = self.preview_metrics.lock().map(|metrics| *metrics) else {
            return (0.0, 0.0);
        };
        let factor = if metrics.zoom > 0.0 {
            self.zoom / metrics.zoom
        } else {
            1.0
        };
        preview_pan_limits(
            metrics.content_w * factor,
            metrics.content_h * factor,
            f32::from(metrics.viewport.size.width),
            f32::from(metrics.viewport.size.height),
        )
    }

    pub(super) fn clamp_preview_pan(&self, pan: (f32, f32)) -> (f32, f32) {
        let (limit_x, limit_y) = self.preview_limits();
        (
            if limit_x == 0.0 {
                0.0
            } else {
                pan.0.clamp(-limit_x, limit_x)
            },
            if limit_y == 0.0 {
                0.0
            } else {
                pan.1.clamp(-limit_y, limit_y)
            },
        )
    }

    pub(super) fn preview_pan_at_bar(&mut self, horizontal: bool, x: f32, y: f32) {
        let Ok(Some(metrics)) = self.preview_metrics.lock().map(|metrics| *metrics) else {
            return;
        };
        let vw = f32::from(metrics.viewport.size.width);
        let vh = f32::from(metrics.viewport.size.height);
        let (limit_x, limit_y) = self.preview_limits();
        if horizontal {
            let left = f32::from(metrics.viewport.origin.x);
            let fraction = ((x - left - 6.0) / (vw - 20.0).max(1.0)).clamp(0.0, 1.0);
            let pan_x = if limit_x <= 0.0 {
                0.0
            } else {
                (2.0 * fraction - 1.0) * limit_x
            };
            self.preview_pan = self.clamp_preview_pan((pan_x, self.preview_pan.1));
        } else {
            let top = f32::from(metrics.viewport.origin.y);
            let fraction = ((y - top - 6.0) / (vh - 20.0).max(1.0)).clamp(0.0, 1.0);
            let pan_y = if limit_y <= 0.0 {
                0.0
            } else {
                (2.0 * fraction - 1.0) * limit_y
            };
            self.preview_pan = self.clamp_preview_pan((self.preview_pan.0, pan_y));
        }
    }

    /// Compose PreviewPanState.scroll: wheel pans the preview; shift+wheel pans
    /// horizontally, matching the Compose fallback that maps the wheel amount
    /// onto the horizontal axis.
    pub(super) fn preview_scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(20.0));
        let (dx, dy) = if event.modifiers.shift {
            (f32::from(delta.x) + f32::from(delta.y), 0.0)
        } else {
            (f32::from(delta.x), f32::from(delta.y))
        };
        let next = self.clamp_preview_pan((self.preview_pan.0 - dx, self.preview_pan.1 - dy));
        if next != self.preview_pan {
            self.preview_pan = next;
            cx.notify();
        }
    }

    pub(super) fn update_preview_pan_drag(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        if let Some(horizontal) = self.preview_bar_drag {
            if event.pressed_button != Some(MouseButton::Left) {
                self.preview_bar_drag = None;
                cx.notify();
                return;
            }
            self.preview_pan_at_bar(
                horizontal,
                f32::from(event.position.x),
                f32::from(event.position.y),
            );
            cx.notify();
            return;
        }
        let Some(drag) = self.preview_drag else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let dx = f32::from(event.position.x) - drag.start_x;
        let dy = f32::from(event.position.y) - drag.start_y;
        if !drag.moved && dx.abs() + dy.abs() <= 2.0 {
            return;
        }
        if !drag.moved {
            self.preview_drag = Some(PreviewDrag {
                moved: true,
                ..drag
            });
        }
        let next = self.clamp_preview_pan((drag.start_pan.0 + dx, drag.start_pan.1 + dy));
        if next != self.preview_pan {
            self.preview_pan = next;
            cx.notify();
        }
    }

    pub(super) fn end_preview_drag(&mut self, cx: &mut Context<Self>) {
        let changed = self.preview_bar_drag.take().is_some() || self.preview_drag.take().is_some();
        if changed {
            cx.notify();
        }
    }

    pub(super) fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        if zoom == self.zoom {
            return;
        }
        self.zoom = zoom;
        self.preview_pan = self.clamp_preview_pan(self.preview_pan);
        self.preview_drag = None;
        cx.notify();
    }

    pub(super) fn zoom_by(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.set_zoom(self.zoom + delta, cx);
    }

    pub(super) fn zoom_reset(&mut self, cx: &mut Context<Self>) {
        self.zoom = 1.0;
        self.preview_pan = (0.0, 0.0);
        self.preview_drag = None;
        cx.notify();
    }

    /// Compose `PreviewZoomControls`: bottom-right overlay row with a −/value/+
    /// group over the canvas, radius 8, 90% panel fill and a 65% hairline.
    pub(super) fn zoom_controls(
        &self,
        language: Language,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let zoom_out = self.zoom > MIN_ZOOM;
        let zoom_in = self.zoom < MAX_ZOOM;
        let zoom_out_button = Button::new("inspector-zoom-out")
            .ghost()
            .h(px(24.))
            .w(px(24.))
            .p(px(0.))
            .text_color(if zoom_out {
                colors.accent
            } else {
                colors.muted_text.alpha(0.45)
            })
            .disabled(!zoom_out)
            .accessibility_label(language.text(TextKey::InspectorZoomOut))
            .tooltip(language.text(TextKey::InspectorZoomOut))
            .child(
                // The glyph must not own the click: a selectable text run would
                // swallow pointer events, leaving only the button padding active.
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("−"),
            )
            .on_click(cx.listener(|this, _, _, cx| this.zoom_by(-ZOOM_STEP, cx)));
        let zoom_in_button = Button::new("inspector-zoom-in")
            .ghost()
            .h(px(24.))
            .w(px(24.))
            .p(px(0.))
            .text_color(if zoom_in {
                colors.accent
            } else {
                colors.muted_text.alpha(0.45)
            })
            .disabled(!zoom_in)
            .accessibility_label(language.text(TextKey::InspectorZoomIn))
            .tooltip(language.text(TextKey::InspectorZoomIn))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("+"),
            )
            .on_click(cx.listener(|this, _, _, cx| this.zoom_by(ZOOM_STEP, cx)));
        div()
            .id("inspector-zoom-controls")
            .absolute()
            .bottom(px(28.))
            .right(px(28.))
            .flex()
            .items_center()
            .rounded(px(8.))
            .bg(colors.panel.alpha(0.9))
            .border_1()
            .border_color(colors.border.alpha(0.65))
            .px(px(6.))
            .py(px(4.))
            .child(zoom_out_button)
            .child(
                // Compose renders the scale as a plain label; clicking it resets
                // to 100% here so the overlay always has a visible reset control
                // (the canvas header's Fit button stays the Compose-parity path).
                div()
                    .id("inspector-zoom-reset")
                    .w(px(42.))
                    .flex()
                    .justify_center()
                    .cursor_pointer()
                    .font_family("monospace")
                    .text_size(px(studio::FONT_SUPPORTING))
                    .text_color(colors.text)
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_reset(cx)))
                    .child(format!("{}%", (self.zoom * 100.0).round() as i32)),
            )
            .child(zoom_in_button)
            .into_any_element()
    }
}

impl Drop for InspectorWorkspace {
    fn drop(&mut self) {
        self.auto_scan_task = None;
        self.cancel.cancel();
    }
}

impl InspectorWorkspace {
    pub fn menu_state(&self) -> InspectorMenuState {
        InspectorMenuState {
            busy: self.busy,
            has_selection: self.selected.is_some(),
            has_archive: self.archive.is_some(),
            can_export_archive: self.can_export_archive(),
            auto_scan: self.auto_scan.enabled,
        }
    }

    /// Selects the adjacent visible hierarchy row, mirroring Compose
    /// HierarchyTreeState.adjacentNodeId (collapsed subtrees and hidden
    /// invisible views are skipped because they are not rows).
    pub(crate) fn select_previous_node(&mut self, cx: &mut Context<Self>) {
        self.select_adjacent_node(false, cx);
    }

    pub(crate) fn select_next_node(&mut self, cx: &mut Context<Self>) {
        self.select_adjacent_node(true, cx);
    }

    pub(super) fn select_adjacent_node(&mut self, forward: bool, cx: &mut Context<Self>) {
        let rows = self.visible_rows(cx);
        if rows.is_empty() {
            return;
        }
        let Some(archive) = self.archive.as_ref() else {
            return;
        };
        let Some(window) = archive.windows.get(self.window) else {
            return;
        };
        let current = self.selected.as_deref().and_then(|selected| {
            rows.iter()
                .position(|index| window.nodes[*index].id == selected)
        });
        let next = match (current, forward) {
            (None, _) => 0,
            (Some(index), true) => (index + 1) % rows.len(),
            (Some(index), false) => (index + rows.len() - 1) % rows.len(),
        };
        let Some(node) = window.nodes.get(rows[next]) else {
            return;
        };
        self.selected = Some(node.id.clone());
        self.hovered = None;
        cx.notify();
    }

    /// Expands or collapses the selected node, matching Compose
    /// TOGGLE_SELECTED_NODE (toggleExpandable), not layer visibility.
    pub(crate) fn toggle_selected_node(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        self.toggle_collapsed(id, cx);
    }
}

impl NoticeSource for InspectorWorkspace {
    fn notice_snapshot(&self) -> Vec<NoticeSnapshot> {
        let mut notices = Vec::new();
        if let Some(notice) = &self.compiler_reports.notice {
            notices.push(notice.clone());
        }
        if let Some(notice) = &self.export.notice {
            notices.push(notice.clone());
        }
        if let Some(error) = &self.error {
            notices.push(NoticeSnapshot::error(crate::evidence::clipped(error, 8192)));
        }
        if self.compatible_capture {
            // The ADB capture-mode explanation moved from the toolbar strip into
            // the title-bar notification panel so it stays available and copyable
            // without occupying layout space above the hierarchy.
            notices.push(NoticeSnapshot::warning(
                self.language
                    .text(TextKey::InspectorCompatibleNotice)
                    .to_owned(),
            ));
        }
        notices.retain(|notice| !notice.message.trim().is_empty());
        notices.truncate(8);
        notices
    }
}

/// Route-shortcut entry points (IDEA-style window shortcuts).
impl InspectorWorkspace {
    /// IDEA Find (Cmd+F): focuses the hierarchy search field.
    pub(crate) fn focus_search_primary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |state, cx| {
            state.focus_handle(cx).focus(window, cx);
        });
    }

    /// IDEA Hide All Tool Windows (Shift+Cmd+F12): hides every pane, or restores
    /// them when all panes are already hidden.
    pub(crate) fn toggle_all_panes(&mut self, cx: &mut Context<Self>) {
        let any_visible = self.show_hierarchy || self.show_findings || self.show_details;
        self.show_hierarchy = !any_visible;
        self.show_findings = !any_visible;
        self.show_details = !any_visible;
        cx.emit(InspectorPanelsChanged);
        cx.notify();
    }
}
