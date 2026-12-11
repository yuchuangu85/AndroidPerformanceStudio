use super::*;

impl Studio {
    /// IDEA Recent Files (Cmd+E): opens the newest listed session of the active
    /// page. Pages without a persisted recent catalog do nothing.
    pub(super) fn recent_files_active_route(&mut self, cx: &mut Context<Self>) {
        match self.destination {
            Destination::Cpu => {
                self.cpu
                    .update(cx, |cpu, cx| cpu.open_most_recent_session(cx));
            }
            Destination::Trace => {
                self.trace
                    .update(cx, |trace, cx| trace.open_most_recent_session(cx));
            }
            _ => {}
        }
    }

    /// IDEA Close editor (Cmd+W): closes the active page's open document.
    pub(super) fn close_active_route(&mut self, cx: &mut Context<Self>) {
        match self.destination {
            Destination::Cpu => {
                self.cpu.update(cx, |cpu, cx| cpu.close_primary(cx));
            }
            Destination::Trace => {
                self.trace.update(cx, |trace, cx| trace.close_primary(cx));
            }
            Destination::MethodRecording => {
                self.method
                    .update(cx, |method, cx| method.close_primary(cx));
            }
            Destination::Memory
            | Destination::Startup
            | Destination::Battery
            | Destination::Network => {
                if let Some(workspace) = self.imports.get(&self.destination) {
                    workspace.update(cx, |workspace, cx| workspace.close_primary(cx));
                }
            }
            _ => {}
        }
    }

    /// IDEA Find (Cmd+F): focuses the active page's search field.
    pub(super) fn focus_active_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.destination {
            Destination::Cpu => {
                self.cpu.update(cx, |cpu, cx| cpu.focus_search(window, cx));
            }
            Destination::LayoutInspector => {
                self.inspector.update(cx, |inspector, cx| {
                    inspector.focus_search_primary(window, cx)
                });
            }
            _ => {}
        }
    }

    /// IDEA Go to Declaration (Cmd+B): navigates from the current evidence to its
    /// source. CPU opens the selected frame's source, Frame correlates the
    /// selected frame with the Layout Inspector, Source opens the selected
    /// location in the IDE.
    pub(super) fn go_to_source_active_route(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.destination {
            Destination::Cpu => {
                self.cpu
                    .update(cx, |cpu, cx| cpu.open_selected_source_primary(window, cx));
            }
            Destination::Frame => {
                self.frame
                    .update(cx, |frame, cx| frame.inspect_layout_primary(cx));
            }
            Destination::SourceWorkspaces => {
                self.source
                    .update(cx, |source, cx| source.open_location_in_ide(cx));
            }
            _ => {}
        }
    }

    /// IDEA Hide All Tool Windows (Shift+Cmd+F12): hides every Layout Inspector
    /// pane, or restores them when they are already hidden.
    pub(super) fn toggle_all_inspector_panes(&mut self, cx: &mut Context<Self>) {
        if self.destination == Destination::LayoutInspector {
            self.inspector
                .update(cx, |inspector, cx| inspector.toggle_all_panes(cx));
        }
    }

    /// The CPU page's primary capture action starts recording with the current
    /// capture draft; configuration remains available through Tools > Configuration.
    pub(super) fn start_capture_active_route(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.destination {
            Destination::Cpu => {
                let converter = self.cpu.read(cx).selected_converter();
                self.capture.update(cx, |capture, cx| {
                    capture.set_converter_if_empty(converter, window, cx);
                    capture.start_capture(cx);
                });
            }
            Destination::MethodRecording => {
                self.method
                    .update(cx, |method, cx| method.start_capture(cx));
            }
            Destination::Trace => {
                self.trace
                    .update(cx, |trace, cx| trace.toggle_capture_primary(cx));
            }
            Destination::Frame => {
                self.frame
                    .update(cx, |frame, cx| frame.start_capture_primary(cx));
            }
            Destination::Memory => {
                if let Some(memory) = self.imports.get(&Destination::Memory) {
                    memory.update(cx, |memory, cx| memory.capture_memory_active(cx));
                }
            }
            Destination::Startup => {
                if let Some(workspace) = self.imports.get(&Destination::Startup) {
                    workspace.update(cx, |workspace, cx| {
                        workspace.request_startup_start(window, cx)
                    });
                }
            }
            Destination::Battery => {
                if let Some(workspace) = self.imports.get(&Destination::Battery) {
                    workspace.update(cx, |workspace, cx| workspace.capture_battery(window, cx));
                }
            }
            Destination::Network => {
                if let Some(workspace) = self.imports.get(&Destination::Network) {
                    workspace.update(cx, |workspace, cx| workspace.network_start_live(cx));
                }
            }
            _ => {}
        }
    }

    /// Opens the active page's folder picker (Compose Open Folder…, Cmd+Shift+O).
    pub(super) fn open_folder_active_route(&mut self, cx: &mut Context<Self>) {
        if self.destination == Destination::Cpu {
            self.cpu.update(cx, |cpu, cx| cpu.open_folder_primary(cx));
        }
    }

    /// Runs the active page's primary export (Compose assigns Cmd+E to the most
    /// common export of each page). Pages without a Compose export shortcut keep
    /// the current document instead.
    pub(super) fn export_active_route(&mut self, cx: &mut Context<Self>) {
        match self.destination {
            Destination::Cpu => {
                self.cpu.update(cx, |cpu, cx| cpu.export_primary(cx));
            }
            Destination::Trace => {
                self.trace.update(cx, |trace, cx| trace.export_primary(cx));
            }
            _ => {}
        }
    }

    /// Opens the capture-configuration settings section from Tools > Configuration.
    pub(super) fn open_capture_settings(&mut self, section: u8, cx: &mut Context<Self>) {
        let _ = section;
        self.settings_page = SettingsPage::Simpleperf;
        self.set_destination(Destination::Settings, cx);
        self.refresh_route_menus(cx);
        cx.notify();
    }

    /// Opens the file picker of the active route. The window menu publishes one
    /// Open… row per page, so Cmd+O keeps matching the visible page instead of a
    /// single global import.
    pub(super) fn open_active_route_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.destination {
            Destination::LayoutInspector => {
                self.open_inspector_archive(&OpenInspectorArchive, window, cx)
            }
            Destination::Trace => {
                self.trace.update(cx, |trace, cx| trace.pick_trace(cx));
            }
            Destination::Frame => {
                self.frame
                    .update(cx, |frame, cx| frame.pick_import_frame_stats(cx));
            }
            Destination::Benchmark => {
                self.benchmark
                    .update(cx, |benchmark, cx| benchmark.import_run(cx));
            }
            Destination::Memory
            | Destination::Network
            | Destination::Startup
            | Destination::Battery
            | Destination::Gpu => {
                if let Some(workspace) = self.imports.get(&self.destination) {
                    workspace.update(cx, |workspace, cx| workspace.pick(cx));
                }
            }
            Destination::Cpu
            | Destination::Home
            | Destination::Capture
            | Destination::MethodRecording => self.open_cpu(&OpenProfile, window, cx),
            Destination::SourceWorkspaces | Destination::Ai | Destination::Settings => {}
        }
    }

    pub(super) fn open_captured(&mut self, cx: &mut Context<Self>) {
        if let Some(artifact) = &self.captured {
            if !self.cpu.read(cx).can_accept_captured_profile() {
                self.notice = Some(
                    self.settings
                        .language
                        .text(TextKey::ShellCaptureCompletedNotice)
                        .into(),
                );
                cx.notify();
                return;
            }
            self.cpu.update(cx, |cpu, cx| {
                cpu.open_artifact(artifact.path.clone(), artifact.digest, cx)
            });
            self.navigate(Destination::Cpu, cx);
        }
    }
    pub(super) fn open_cpu(&mut self, _: &OpenProfile, _: &mut Window, cx: &mut Context<Self>) {
        self.set_destination(Destination::Cpu, cx);
        self.cpu.update(cx, |cpu, cx| cpu.pick_file(cx));
        cx.notify();
    }

    pub(super) fn open_inspector_archive(
        &mut self,
        _: &OpenInspectorArchive,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_destination(Destination::LayoutInspector, cx);
        self.refresh_inspector_recent(cx);
        self.inspector
            .update(cx, |inspector, cx| inspector.pick(cx));
        cx.notify();
    }

    pub(super) fn enter_inspector_for_action(&mut self, cx: &mut Context<Self>) {
        let entering = self.destination != Destination::LayoutInspector;
        self.set_destination(Destination::LayoutInspector, cx);
        if entering {
            self.refresh_inspector_recent(cx);
        }
    }

    pub(super) fn open_settings(
        &mut self,
        _: &OpenSettings,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_destination(Destination::Settings, cx);
        cx.notify();
    }

    /// Opens the AI settings page from a profiler page action button.
    pub(crate) fn open_ai_settings(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.settings_page = SettingsPage::Ai;
        self.set_destination(Destination::Settings, cx);
        cx.notify();
    }

    /// Opens a persisted source candidate from a validated AI finding.
    pub(crate) fn open_source_candidate(
        &mut self,
        candidate_id: String,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_destination(Destination::SourceWorkspaces, cx);
        self.source.update(cx, |source, cx| {
            source.open_candidate_hex(&candidate_id, cx)
        });
        cx.notify();
    }

    pub(super) fn toggle_layout_menu(
        &mut self,
        toggle: LayoutMenuToggle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let layout = &mut self.settings.layout;
        match toggle {
            LayoutMenuToggle::HideInvisibleHierarchy => {
                layout.hide_invisible_hierarchy = !layout.hide_invisible_hierarchy;
            }
            LayoutMenuToggle::HideInvisibleFindings => {
                layout.hide_invisible_findings = !layout.hide_invisible_findings;
            }
            LayoutMenuToggle::HideHierarchyIndices => {
                layout.hide_indices = !layout.hide_indices;
            }
            LayoutMenuToggle::ShowLayerButtons => {
                layout.show_layer_buttons = !layout.show_layer_buttons;
            }
            LayoutMenuToggle::ShowVisibleBounds => {
                layout.show_visible_bounds = !layout.show_visible_bounds;
            }
            LayoutMenuToggle::ShowIds => {
                layout.show_ids = !layout.show_ids;
            }
        }
        self.persist_settings(window, cx);
    }

    pub(super) fn open_ai_workspace(
        &mut self,
        _: &OpenAiWorkspace,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_destination(Destination::Ai, cx);
        cx.notify();
    }

    /// Builds the menu bar of the active route from live workspace state.
    ///
    /// Each workspace publishes its own groups, so the bar always describes the
    /// functionality of the screen that is showing; the shell adds the shared
    /// Analyze and Help menus. One build feeds both the native macOS menu bar and
    /// the fallback strip, so the two platforms cannot drift apart.
    pub(super) fn route_menu_build(&self, language: Language, cx: &App) -> menubar::RouteMenuBuild {
        let mut build = menubar::RouteMenuBuild::default();
        match self.destination {
            Destination::Home => self.push_shell_menus(home_menu_groups(), language, &mut build),
            Destination::Settings => {
                self.push_shell_menus(
                    settings_menu_groups(self.settings_page),
                    language,
                    &mut build,
                );
                if self.settings_page == SettingsPage::CpuCapture {
                    self.push_workspace_menus(&self.capture, language, &mut build, cx);
                    self.push_shell_menus(
                        vec![MenuGroup::new(TextKey::ShellMenuFile).item_when(
                            self.captured.is_some(),
                            TextKey::ShellOpenCapturedCpu,
                            ShellMenu::OpenCapturedCpu,
                        )],
                        language,
                        &mut build,
                    );
                }
            }
            Destination::LayoutInspector => {
                let inspector = self.inspector.read(cx);
                let groups = inspector_menu_groups(
                    inspector.panel_visibility(),
                    self.settings.layout,
                    inspector.menu_state(),
                    &self.inspector_recent,
                    self.history_mutations.has_feature(RecordedFeature::Layout),
                    self.history_mutations.has_clear(RecordedFeature::Layout),
                    language,
                );
                self.push_shell_menus(groups, language, &mut build);
                // Menu signatures otherwise include labels only. Equal filenames
                // must not keep an older path/generation in the dispatch table.
                build.signature.push_str(&format!(
                    ":inspector-recent:{}",
                    self.inspector_recent.generation
                ));
            }
            Destination::Cpu => self.push_workspace_menus(&self.cpu, language, &mut build, cx),
            Destination::Trace => self.push_workspace_menus(&self.trace, language, &mut build, cx),
            Destination::Frame => self.push_workspace_menus(&self.frame, language, &mut build, cx),
            Destination::SourceWorkspaces => {
                self.push_workspace_menus(&self.source, language, &mut build, cx)
            }
            Destination::Ai => self.push_workspace_menus(&self.ai, language, &mut build, cx),
            Destination::Capture => {
                self.push_workspace_menus(&self.capture, language, &mut build, cx)
            }
            Destination::MethodRecording => {
                self.push_workspace_menus(&self.method, language, &mut build, cx)
            }
            Destination::Benchmark => {
                self.push_workspace_menus(&self.benchmark, language, &mut build, cx)
            }
            Destination::Memory
            | Destination::Network
            | Destination::Startup
            | Destination::Battery
            | Destination::Gpu => {
                if let Some(workspace) = self.imports.get(&self.destination) {
                    self.push_workspace_menus(workspace, language, &mut build, cx);
                }
            }
        }
        if supports_ai(self.destination) {
            self.push_shell_menus(vec![analyze_menu_group()], language, &mut build);
        }
        self.push_shell_menus(vec![help_menu_group()], language, &mut build);
        build
    }

    /// Adds a workspace's menus; commands route back into the workspace that
    /// published them.
    pub(super) fn push_workspace_menus<H: menubar::MenuHost>(
        &self,
        entity: &Entity<H>,
        language: Language,
        build: &mut menubar::RouteMenuBuild,
        cx: &App,
    ) {
        for group in entity.read(cx).menu_groups(language) {
            let entity = entity.clone();
            build.push(group, language, move |command, window, cx| {
                entity.update(cx, |this, cx| this.run_menu_command(command, window, cx));
            });
        }
    }

    /// Adds shell-owned groups (Home, Settings, Layout Inspector, Analyze, Help)
    /// and routes their commands back to the shell.
    pub(super) fn push_shell_menus(
        &self,
        groups: Vec<MenuGroup<ShellMenu>>,
        language: Language,
        build: &mut menubar::RouteMenuBuild,
    ) {
        for group in groups {
            if group.is_empty() {
                continue;
            }
            let studio = self.self_handle.clone();
            build.push(group, language, move |command, window, cx| {
                if let Some(studio) = studio.upgrade() {
                    studio.update(cx, |this, cx| this.run_shell_menu(command, window, cx));
                }
            });
        }
    }

    /// Rebuilds the route menus and reinstalls them only when their content
    /// changed, so notifications do not close the menu the user has open.
    pub(super) fn refresh_route_menus(&mut self, cx: &mut Context<Self>) {
        let mut build = self.route_menu_build(self.settings.language, cx);
        if build.signature == self.route_menu_signature {
            return;
        }
        self.route_menu_signature = build.signature;
        self.route_menu_dispatch = Rc::new(std::mem::take(&mut build.dispatch));
        self.route_menu = std::mem::take(&mut build.strip);
        #[cfg(target_os = "macos")]
        menubar::install_native_menus(build.menus, self.settings.language, cx);
        #[cfg(not(target_os = "macos"))]
        let _ = build.menus;
    }

    /// Runs a command chosen in the native menu bar. Deferred to the next frame
    /// so a workspace command can write back through its shell handle without
    /// re-entering the shell update that dispatched the menu action.
    pub(super) fn run_route_menu(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(run) = self.route_menu_dispatch.get(id as usize).cloned() else {
            return;
        };
        window.defer(cx, move |window, cx| run(window, cx));
    }

    pub(super) fn run_shell_menu(
        &mut self,
        command: ShellMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            ShellMenu::OpenActiveRouteFile => self.open_active_route_file(window, cx),
            ShellMenu::OpenUserGuide => self.open_user_guide(cx),
            ShellMenu::RecentFilesActiveRoute => self.recent_files_active_route(cx),
            ShellMenu::CloseActiveRoute => self.close_active_route(cx),
            ShellMenu::FocusActiveSearch => self.focus_active_search(window, cx),
            ShellMenu::GoToSourceActiveRoute => self.go_to_source_active_route(window, cx),
            ShellMenu::ToggleAllPanes => self.toggle_all_inspector_panes(cx),
            ShellMenu::StartCaptureActiveRoute => self.start_capture_active_route(window, cx),
            ShellMenu::Unavailable => {}
            ShellMenu::PreviousInspectorNode => {
                self.inspector
                    .update(cx, |inspector, cx| inspector.select_previous_node(cx));
            }
            ShellMenu::NextInspectorNode => {
                self.inspector
                    .update(cx, |inspector, cx| inspector.select_next_node(cx));
            }
            ShellMenu::ToggleSelectedInspectorNode => {
                self.inspector
                    .update(cx, |inspector, cx| inspector.toggle_selected_node(cx));
            }
            ShellMenu::ImportCpuProfile => self.open_cpu(&OpenProfile, window, cx),
            ShellMenu::ImportTrace => self.open_home_import(Destination::Trace, cx),
            ShellMenu::ImportHprof => self.open_home_import(Destination::Memory, cx),
            ShellMenu::ImportBattery => self.open_home_import(Destination::Battery, cx),
            ShellMenu::ImportFrameTimeline => {
                self.navigate(Destination::Frame, cx);
                self.frame
                    .update(cx, |frame, cx| frame.pick_import_frame_stats(cx));
            }
            ShellMenu::OpenInspectorArchive => {
                self.open_inspector_archive(&OpenInspectorArchive, window, cx)
            }
            ShellMenu::ExportInspectorArchive => {
                if self.destination == Destination::LayoutInspector {
                    self.inspector
                        .update(cx, |inspector, cx| inspector.export_archive(cx));
                }
            }
            ShellMenu::OpenRecentInspectorArchive { path, generation } => {
                if self.destination == Destination::LayoutInspector
                    && self.inspector_recent.can_open(
                        &path,
                        generation,
                        self.inspector.read(cx).menu_state().busy,
                        self.history_mutations.has_feature(RecordedFeature::Layout),
                    )
                {
                    self.inspector
                        .update(cx, |inspector, cx| inspector.open_recent_archive(path, cx));
                }
            }
            ShellMenu::ClearRecentInspectorArchives { generation } => {
                self.clear_inspector_recent(generation, cx)
            }
            ShellMenu::OpenCapturedCpu => self.open_captured(cx),
            ShellMenu::ToggleInspectorHierarchy => {
                self.inspector
                    .update(cx, |inspector, cx| inspector.toggle_hierarchy(cx));
            }
            ShellMenu::ToggleInspectorFindings => {
                self.inspector
                    .update(cx, |inspector, cx| inspector.toggle_findings(cx));
            }
            ShellMenu::ToggleInspectorDetails => {
                self.inspector
                    .update(cx, |inspector, cx| inspector.toggle_details(cx));
            }
            ShellMenu::ToggleInspectorAutoScan => {
                self.inspector
                    .update(cx, |inspector, cx| inspector.toggle_auto_scan(cx));
            }
            ShellMenu::NextInspectorWindow => {
                self.inspector
                    .update(cx, |inspector, cx| inspector.cycle_window(cx));
            }
            ShellMenu::ToggleLayout(toggle) => self.toggle_layout_menu(toggle, window, cx),
            ShellMenu::PrepareAi => self.prepare_ai(window, cx),
            ShellMenu::OpenSettings => self.open_settings(&OpenSettings, window, cx),
            ShellMenu::SettingsTab(page) => {
                self.select_settings_page(page);
                self.set_destination(Destination::Settings, cx);
            }
        }
        self.refresh_route_menus(cx);
        cx.notify();
    }

    pub(crate) fn set_startup_skip_confirm(
        &mut self,
        skip: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.startup_skip_confirm == skip {
            return;
        }
        self.settings.startup_skip_confirm = skip;
        self.persist_settings(window, cx);
    }

    pub(super) fn persist_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        crate::apply_theme(&self.settings, cx);
        window.set_rem_size(px(16. * self.settings.display_scale.multiplier()));
        self.inspector.update(cx, |inspector, cx| {
            inspector.apply_preferences(self.settings.layout, cx)
        });
        self.cpu.update(cx, |cpu, cx| {
            cpu.set_follow_tooltip(self.settings.simpleperf_follow_tooltip, cx);
            cpu.set_viewer_engine(self.settings.simpleperf_viewer_engine, cx);
        });
        self.capture.update(cx, |capture, cx| {
            capture.set_defaults(
                self.settings.capture_duration_seconds,
                self.settings.capture_frequency_hz,
                window,
                cx,
            )
        });
        let language = self.settings.language.resolved();
        self.notifications.update(cx, |notifications, cx| {
            notifications.set_language(language, cx)
        });
        self.cpu
            .update(cx, |cpu, cx| cpu.set_language(language, window, cx));
        self.ai.update(cx, |ai, cx| {
            ai.set_language(self.settings.language.resolved(), window, cx)
        });
        self.capture.update(cx, |capture, cx| {
            capture.set_language(self.settings.language.resolved(), window, cx)
        });
        self.targets.update(cx, |targets, cx| {
            targets.set_language(self.settings.language.resolved(), cx)
        });
        self.method.update(cx, |method, cx| {
            method.set_language(self.settings.language.resolved(), cx)
        });
        self.source.update(cx, |source, cx| {
            source.set_language(self.settings.language.resolved(), window, cx);
            source.set_lsp_enabled(self.settings.source_lsp_enabled, cx);
        });
        self.trace.update(cx, |trace, cx| {
            trace.set_language(self.settings.language.resolved(), window, cx)
        });
        self.frame.update(cx, |frame, cx| {
            frame.set_language(self.settings.language.resolved(), window, cx)
        });
        self.benchmark.update(cx, |benchmark, cx| {
            benchmark.set_language(self.settings.language.resolved(), window, cx)
        });
        self.inspector.update(cx, |inspector, cx| {
            inspector.set_language(self.settings.language.resolved(), window, cx)
        });
        for import in self.imports.values() {
            import.update(cx, |import, cx| {
                import.set_language(self.settings.language.resolved(), cx);
                import.set_startup_skip_confirm(self.settings.startup_skip_confirm);
            });
        }
        let Some(path) = self.settings_path.clone() else {
            self.notice = Some(
                self.settings
                    .language
                    .text(TextKey::ShellSettingsDirectoryUnavailable)
                    .into(),
            );
            return;
        };
        let settings = self.settings;
        self.save_generation += 1;
        let generation = self.save_generation;
        // Serialize persistence: a slower old write can never overwrite a newer setting.
        let previous = self.settings_save.take();
        self.settings_save = Some(cx.spawn(async move |this, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let result = cx
                .background_executor()
                .spawn(async move { settings.save(&path).map_err(|error| error.to_string()) })
                .await;
            this.update(cx, |this, cx| {
                if generation == this.save_generation {
                    this.notice = result.err();
                    cx.notify();
                }
            })
            .ok();
        }));
        self.refresh_route_menus(cx);
        cx.notify();
    }

    /// Home activation refreshes only the Rust-owned history projection. Device
    /// refresh remains owned by the shared title bar and cannot reload history.
    /// Samples every page workspace and forwards changed user-visible messages to
    /// the notification center. Workspaces only expose current state through
    /// NoticeSource; they do not know about the title-bar surface.
    pub(super) fn collect_notices(&mut self, cx: &mut Context<Self>) {
        let language = self.settings.language.resolved();
        let mut batches: Vec<(String, Vec<NoticeSnapshot>)> = vec![
            (
                Destination::Cpu.label(language).to_owned(),
                self.cpu.read(cx).notice_snapshot(),
            ),
            (
                Destination::Ai.label(language).to_owned(),
                self.ai.read(cx).notice_snapshot(),
            ),
            (
                Destination::Frame.label(language).to_owned(),
                self.frame.read(cx).notice_snapshot(),
            ),
            (
                Destination::Benchmark.label(language).to_owned(),
                self.benchmark.read(cx).notice_snapshot(),
            ),
            (
                Destination::SourceWorkspaces.label(language).to_owned(),
                self.source.read(cx).notice_snapshot(),
            ),
            (
                Destination::Capture.label(language).to_owned(),
                self.capture.read(cx).notice_snapshot(),
            ),
            (
                Destination::MethodRecording.label(language).to_owned(),
                self.method.read(cx).notice_snapshot(),
            ),
            (
                Destination::Trace.label(language).to_owned(),
                self.trace.read(cx).notice_snapshot(),
            ),
            (
                Destination::LayoutInspector.label(language).to_owned(),
                self.inspector.read(cx).notice_snapshot(),
            ),
        ];
        for (destination, workspace) in &self.imports {
            batches.push((
                destination.label(language).to_owned(),
                workspace.read(cx).notice_snapshot(),
            ));
        }
        let mut app = self.targets.read(cx).notice_snapshot();
        if let Some(notice) = &self.notice {
            app.push(NoticeSnapshot::error(notice.clone()));
        }
        if let Some(error) = &self.inspector_recent.error {
            app.push(NoticeSnapshot::error(format!(
                "{}: {error}",
                language.text(TextKey::HomeRecentUnavailable)
            )));
        }
        batches.push((
            language
                .text(TextKey::ShellNotificationSourceApp)
                .to_owned(),
            app,
        ));
        self.notifications.update(cx, |notifications, cx| {
            for (source, notices) in batches {
                notifications.sync_source(&source, notices);
            }
            cx.notify();
        });
    }

    pub(super) fn set_destination(&mut self, destination: Destination, cx: &mut Context<Self>) {
        if self.destination == Destination::Memory
            && destination != Destination::Memory
            && let Some(memory) = self.imports.get(&Destination::Memory)
        {
            memory.update(cx, |memory, cx| memory.stop_memory_live_agent(cx));
        }
        self.ai_request_epoch.cancel();
        self.memory_source_request_epoch.cancel();
        self.destination = destination;
    }

    /// Automatic handoff to an external viewer leaves no second profile view
    /// behind in the application: the profile is owned by the external viewer,
    /// so the shell returns to Home instead of presenting native analysis.
    pub(crate) fn show_home_after_external_viewer(&mut self, cx: &mut Context<Self>) {
        self.navigate(Destination::Home, cx);
    }

    pub(super) fn navigate(&mut self, destination: Destination, cx: &mut Context<Self>) {
        let (destination, settings_page) = resolve_capture_route(destination, self.settings_page);
        if destination != Destination::LayoutInspector {
            self.inspector
                .update(cx, |inspector, cx| inspector.stop_live_capture(cx));
        }
        self.select_settings_page(settings_page);
        let entering_home = destination == Destination::Home && self.destination != destination;
        let route = destination;
        self.set_destination(destination, cx);
        self.refresh_route_menus(cx);
        if destination == Destination::LayoutInspector {
            self.refresh_inspector_recent(cx);
            // Entering the page with a connected device fills an empty page once,
            // so "device linked" is followed by the foreground app's layout
            // instead of empty panes; the Refresh button remains the manual path.
            self.inspector
                .update(cx, |inspector, cx| inspector.capture_if_idle(cx));
        }
        if self.entered_route(route, cx) {
            cx.notify();
            return;
        }
        if entering_home {
            self.refresh_home_recent(cx);
        }
        cx.notify();
    }

    pub(super) fn select_settings_page(&mut self, page: SettingsPage) {
        if matches!(
            page,
            SettingsPage::LayoutInspector | SettingsPage::UserGuide
        ) {
            self.settings_scroll.set_offset(point(px(0.), px(0.)));
        }
        self.settings_page = page;
    }

    pub(super) fn entered_route(
        &mut self,
        destination: Destination,
        _cx: &mut Context<Self>,
    ) -> bool {
        matches!(destination, Destination::Trace | Destination::Frame)
    }

    pub(crate) fn refresh_home_recent(&mut self, cx: &mut Context<Self>) {
        self.home_recent_generation += 1;
        let generation = self.home_recent_generation;
        self.home_recent = home_page::HomeRecentState::Loading;
        self.home_recent_task = None;
        if self.history_mutations.is_pending() {
            cx.notify();
            return;
        }
        let root = self
            .settings_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(PathBuf::from);
        self.home_recent_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let root = root.ok_or_else(|| {
                        "Rust application data location is unavailable".to_owned()
                    })?;
                    Ok::<_, String>(crate::home_recent::load_snapshot(
                        &root.join(aps_storage::DATABASE_FILE_NAME),
                        &root.join("cpu-artifacts"),
                        &root.join("recent-artifacts"),
                        crate::home_recent::MAX_HOME_RECENT_ITEMS,
                    ))
                })
                .await;
            this.update(cx, |this, cx| {
                if generation != this.home_recent_generation {
                    return;
                }
                this.home_recent = match result {
                    Ok(snapshot) => home_page::HomeRecentState::Available(snapshot),
                    Err(error) => home_page::HomeRecentState::Unavailable(error),
                };
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub(super) fn record_recent_artifact(
        &mut self,
        event: crate::home_recent::RecentArtifactOpened,
        cx: &mut Context<Self>,
    ) {
        let feature = match RecordedFeature::try_from(event.feature) {
            Ok(feature) => feature,
            Err(error) => {
                self.notice = Some(error);
                cx.notify();
                return;
            }
        };
        self.enqueue_history_mutation(
            HistoryMutation::Record(
                feature,
                RecentPathEntry {
                    path: event.path,
                    package_name: None,
                    captured_at_unix_ms: None,
                },
            ),
            cx,
        );
    }

    pub(super) fn recent_path_store(&self) -> Result<RecentPathStore, String> {
        self.settings_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(|root| RecentPathStore::new(root.join("recent-artifacts")))
            .ok_or_else(|| "Rust application data location is unavailable".into())
    }

    pub(super) fn refresh_inspector_recent(&mut self, cx: &mut Context<Self>) {
        if self.history_mutations.has_feature(RecordedFeature::Layout) {
            return;
        }
        let generation = self.inspector_recent.begin_load();
        let store = self.recent_path_store();
        let task = cx
            .background_executor()
            .spawn(async move { store?.load(RecordedFeature::Layout, INSPECTOR_RECENT_LIMIT) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.inspector_recent.finish_load(generation, result) {
                    this.refresh_route_menus(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        self.refresh_route_menus(cx);
        cx.notify();
    }

    pub(super) fn clear_inspector_recent(&mut self, generation: u64, cx: &mut Context<Self>) {
        if self.destination != Destination::LayoutInspector
            || !self.inspector_recent.can_clear(
                generation,
                self.inspector.read(cx).menu_state().busy,
                self.history_mutations.has_clear(RecordedFeature::Layout),
                self.history_mutations.has_feature(RecordedFeature::Layout),
            )
        {
            return;
        }
        self.enqueue_history_mutation(HistoryMutation::Clear(RecordedFeature::Layout), cx);
    }

    pub(super) fn enqueue_history_mutation(
        &mut self,
        mutation: HistoryMutation,
        cx: &mut Context<Self>,
    ) {
        if mutation.feature() == RecordedFeature::Layout {
            self.inspector_recent.begin_load();
        }
        self.history_mutations.enqueue(mutation);
        // Reject Home snapshots begun before the mutation. The drain below
        // refreshes it only after all already-accepted shell writes complete.
        self.refresh_home_recent(cx);
        self.refresh_route_menus(cx);
        self.run_next_history_mutation(cx);
    }

    pub(super) fn run_next_history_mutation(&mut self, cx: &mut Context<Self>) {
        let Some(operation) = self.history_mutations.start_next() else {
            return;
        };
        let feature = operation.mutation.feature();
        let sequence = operation.sequence;
        let store = self.recent_path_store();
        let task = cx
            .background_executor()
            .spawn(async move { operation.mutation.apply(&store?) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if !this.history_mutations.complete(sequence) {
                    return;
                }
                if feature == RecordedFeature::Layout {
                    if !this.history_mutations.has_feature(feature) {
                        match result {
                            Ok(()) => this.refresh_inspector_recent(cx),
                            Err(error) => this.inspector_recent.fail(error),
                        }
                    }
                } else if let Err(error) = result {
                    this.notice = Some(error);
                }
                if this.history_mutations.is_pending() {
                    this.run_next_history_mutation(cx);
                } else {
                    this.refresh_home_recent(cx);
                }
                this.refresh_route_menus(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn open_home_import(&mut self, destination: Destination, cx: &mut Context<Self>) {
        if self.home_import_pending {
            return;
        }
        if destination == Destination::Trace {
            self.navigate(Destination::Trace, cx);
            self.trace.update(cx, |trace, cx| trace.pick_trace(cx));
            return;
        }
        if destination == Destination::Frame {
            self.navigate(Destination::Frame, cx);
            self.frame
                .update(cx, |frame, cx| frame.pick_import_frame_stats(cx));
            return;
        }
        if !matches!(destination, Destination::Memory | Destination::Battery) {
            return;
        }
        let Some(workspace) = self.imports.get(&destination).cloned() else {
            return;
        };
        if !workspace.read(cx).can_open_home_artifact() {
            return;
        }
        self.home_import_pending = true;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                self.settings
                    .language
                    .text(match destination {
                        Destination::Memory => TextKey::HomeAnalyzeHprof,
                        Destination::Battery => TextKey::BatteryImportAnalysis,
                        _ => TextKey::HomeImportTrace,
                    })
                    .into(),
            ),
        });
        // A cancelled picker must leave Home (and any later user navigation)
        // unchanged. Only an accepted ordinary file activates the target page.
        cx.spawn(async move |this, cx| {
            let result = picker.await;
            this.update(cx, |this, cx| {
                this.home_import_pending = false;
                match result {
                    Ok(Ok(Some(paths))) if paths.len() == 1 => {
                        if workspace.update(cx, |workspace, cx| {
                            workspace.open_home_artifact(paths[0].clone(), cx)
                        }) {
                            this.navigate(destination, cx);
                        }
                    }
                    Ok(Err(_)) => {
                        this.notice = Some(
                            this.settings
                                .language
                                .text(TextKey::ImportUiFilePickerFailed)
                                .into(),
                        );
                    }
                    _ => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn open_home_recent(
        &mut self,
        item: crate::home_recent::HomeOverviewItem,
        cx: &mut Context<Self>,
    ) {
        use crate::home_recent::HomeRecentTarget;
        match item.target {
            HomeRecentTarget::Cpu(cpu) => {
                self.cpu
                    .update(cx, |workspace, cx| workspace.open_home_recent(cpu, cx));
                self.navigate(Destination::Cpu, cx);
            }
            HomeRecentTarget::Layout(path) => {
                self.inspector
                    .update(cx, |workspace, cx| workspace.open_recent_archive(path, cx));
                self.navigate(Destination::LayoutInspector, cx);
            }
            HomeRecentTarget::Trace(path) => {
                self.trace
                    .update(cx, |workspace, cx| workspace.open_trace_path(path, cx));
                self.navigate(Destination::Trace, cx);
            }
            HomeRecentTarget::Memory(path) => {
                if self
                    .imports
                    .get(&Destination::Memory)
                    .is_some_and(|workspace| {
                        workspace.update(cx, |workspace, cx| workspace.open_home_artifact(path, cx))
                    })
                {
                    self.navigate(Destination::Memory, cx);
                }
            }
        }
    }
}
