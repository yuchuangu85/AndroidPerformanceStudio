use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::shell) enum SettingsPage {
    General,
    Configuration,
    LayoutInspector,
    Simpleperf,
    CpuCapture,
    Ai,
    UserGuide,
    About,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::shell) enum CaptureCompletionAction {
    OpenCpu,
    ManualOpen,
    RawOnly,
}

impl CaptureCompletionAction {
    pub(in crate::shell) fn notice_key(self) -> TextKey {
        match self {
            Self::OpenCpu => TextKey::ShellCaptureOpeningNotice,
            Self::ManualOpen => TextKey::ShellCaptureCompletedNotice,
            Self::RawOnly => TextKey::ShellRawCaptureCompletedNotice,
        }
    }
}

pub(in crate::shell) fn capture_completion_action(
    destination: Destination,
    settings_page: SettingsPage,
    has_protobuf: bool,
    cpu_available: bool,
) -> CaptureCompletionAction {
    if !has_protobuf {
        CaptureCompletionAction::RawOnly
    } else if (destination == Destination::Cpu
        || destination == Destination::Capture
        || (destination == Destination::Settings && settings_page == SettingsPage::CpuCapture))
        && cpu_available
    {
        CaptureCompletionAction::OpenCpu
    } else {
        CaptureCompletionAction::ManualOpen
    }
}

/// The title-bar selection is the only shared process identity; resolve its
/// package so Trace capture can default to it.
pub(in crate::shell) fn shared_process_package(
    processes: &[aps_adb::AndroidApplicationProcess],
    pid: Option<u32>,
) -> Option<String> {
    let pid = pid?;
    processes
        .iter()
        .find(|process| process.pid == pid && !process.package_name.is_empty())
        .map(|process| process.package_name.clone())
}

/// Keep the previous route as an alias without creating another capture owner.
pub(in crate::shell) fn resolve_capture_route(
    destination: Destination,
    settings_page: SettingsPage,
) -> (Destination, SettingsPage) {
    if destination == Destination::Capture {
        (Destination::Settings, SettingsPage::CpuCapture)
    } else {
        (destination, settings_page)
    }
}

impl SettingsPage {
    pub(in crate::shell) const ALL: [Self; 8] = [
        Self::General,
        Self::Configuration,
        Self::LayoutInspector,
        Self::Simpleperf,
        Self::CpuCapture,
        Self::Ai,
        Self::UserGuide,
        Self::About,
    ];

    /// Locale key of the section; the in-window menubar reuses it for its
    /// section items so the settings menu cannot drift from the page tabs.
    pub(in crate::shell) const fn text_key(self) -> TextKey {
        match self {
            Self::General => TextKey::CommonGeneral,
            Self::Configuration => TextKey::CommonConfiguration,
            Self::LayoutInspector => TextKey::FoundationLayoutInspector,
            Self::Simpleperf => TextKey::CommonSimpleperf,
            Self::CpuCapture => TextKey::FoundationCapturePlanning,
            Self::Ai => TextKey::CommonAi,
            Self::UserGuide => TextKey::SettingsUiGuide,
            Self::About => TextKey::CommonAbout,
        }
    }

    pub(in crate::shell) fn label(self, language: Language) -> &'static str {
        language.text(self.text_key())
    }
}

gpui_kit::actions!(
    studio,
    [
        Quit,
        OpenProfile,
        OpenHomeTrace,
        OpenHomeHprof,
        OpenBatteryReport,
        OpenFrameStats,
        ExportFrameCsv,
        ExportFrameJson,
        OpenSettings,
        FocusCpuSearch,
        PrepareCurrentAi,
        OpenInspectorArchive,
        NextInspectorWindow,
        ToggleInspectorHierarchy,
        ToggleInspectorFindings,
        ToggleInspectorDetails,
        OpenAiWorkspace,
        ToggleLayoutHideHierarchy,
        ToggleLayoutHideFindings,
        ToggleLayoutHideIndices,
        ToggleLayoutShowLayers,
        ToggleLayoutShowBounds,
        ToggleLayoutShowIds,
        OpenActiveRouteFile,
        OpenFolderActiveRoute,
        ExportActiveRoute,
        PreviousInspectorNode,
        NextInspectorNode,
        ToggleSelectedInspectorNode,
        RecentFilesActiveRoute,
        CloseActiveRoute,
        FocusActiveSearch,
        GoToSourceActiveRoute,
        ToggleAllInspectorPanes,
        StartCaptureActiveRoute,
    ]
);

/// Opens one of the capture-configuration sections. Compose publishes three
/// Tools entries; the Rust settings page exposes one capture section today, so
/// the value keeps the menu shape while all three open that section.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = studio, no_json)]
pub struct OpenCaptureSettings {
    pub section: u8,
}

/// View-menu toggles that persist through the shared layout preferences.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::shell) enum LayoutMenuToggle {
    HideInvisibleHierarchy,
    HideInvisibleFindings,
    HideHierarchyIndices,
    ShowLayerButtons,
    ShowVisibleBounds,
    ShowIds,
}

/// Commands published by the shell-owned menus: Home, Settings, Layout
/// Inspector, Analyze and Help. Workspaces publish their own typed commands;
/// the inspector, AI and settings surfaces belong to the shell, so they stay
/// here where their state already lives.
#[derive(Clone, PartialEq, Eq)]
pub(in crate::shell) enum ShellMenu {
    OpenActiveRouteFile,
    RecentFilesActiveRoute,
    CloseActiveRoute,
    FocusActiveSearch,
    GoToSourceActiveRoute,
    ToggleAllPanes,
    StartCaptureActiveRoute,
    OpenUserGuide,
    Unavailable,
    PreviousInspectorNode,
    NextInspectorNode,
    ToggleSelectedInspectorNode,
    ImportCpuProfile,
    ImportTrace,
    ImportHprof,
    ImportBattery,
    ImportFrameTimeline,
    OpenInspectorArchive,
    ExportInspectorArchive,
    OpenRecentInspectorArchive { path: PathBuf, generation: u64 },
    ClearRecentInspectorArchives { generation: u64 },
    OpenCapturedCpu,
    ToggleInspectorHierarchy,
    ToggleInspectorFindings,
    ToggleInspectorDetails,
    ToggleInspectorAutoScan,
    NextInspectorWindow,
    ToggleLayout(LayoutMenuToggle),
    PrepareAi,
    OpenSettings,
    SettingsTab(SettingsPage),
}

pub(in crate::shell) const INSPECTOR_RECENT_LIMIT: usize = 10;

#[cfg(debug_assertions)]
pub(in crate::shell) fn debug_route_destination(route: &str) -> Option<Destination> {
    Some(match route {
        "home" => Destination::Home,
        "inspector" => Destination::LayoutInspector,
        "cpu" => Destination::Cpu,
        "capture" => Destination::Capture,
        "method" => Destination::MethodRecording,
        "trace" => Destination::Trace,
        "memory" => Destination::Memory,
        "frame" => Destination::Frame,
        "startup" => Destination::Startup,
        "battery" => Destination::Battery,
        "network" => Destination::Network,
        "gpu" => Destination::Gpu,
        "benchmark" => Destination::Benchmark,
        "source" => Destination::SourceWorkspaces,
        "ai" => Destination::Ai,
        "settings" => Destination::Settings,
        _ => return None,
    })
}

#[derive(Default)]
pub(in crate::shell) struct InspectorRecentHistory {
    pub(in crate::shell) rows: Vec<RecentPathEntry>,
    pub(in crate::shell) generation: u64,
    pub(in crate::shell) loading: bool,
    pub(in crate::shell) error: Option<String>,
}

impl InspectorRecentHistory {
    pub(in crate::shell) fn begin_load(&mut self) -> u64 {
        self.generation += 1;
        self.loading = true;
        self.error = None;
        self.generation
    }

    pub(in crate::shell) fn finish_load(
        &mut self,
        generation: u64,
        result: Result<Vec<RecentPathEntry>, String>,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        self.loading = false;
        match result {
            Ok(mut rows) => {
                rows.truncate(INSPECTOR_RECENT_LIMIT);
                self.rows = rows;
                self.error = None;
            }
            Err(error) => self.fail(error),
        }
        true
    }

    pub(in crate::shell) fn fail(&mut self, error: String) {
        self.loading = false;
        self.rows.clear();
        self.error = Some(error);
    }

    pub(in crate::shell) fn can_open(
        &self,
        path: &std::path::Path,
        generation: u64,
        busy: bool,
        pending: bool,
    ) -> bool {
        !busy
            && !pending
            && !self.loading
            && self.error.is_none()
            && self.generation == generation
            && self.rows.iter().any(|row| row.path == path)
    }

    pub(in crate::shell) fn can_clear(
        &self,
        generation: u64,
        busy: bool,
        clear_pending: bool,
        history_pending: bool,
    ) -> bool {
        generation == self.generation
            && !busy
            && !clear_pending
            && (!self.rows.is_empty() || self.error.is_some() || history_pending)
    }
}

/// The store already normalizes and deduplicates paths; match Compose's labels.
pub(in crate::shell) fn inspector_recent_archive_labels(rows: &[RecentPathEntry]) -> Vec<String> {
    rows.iter()
        .map(|row| {
            let basename = row.path.file_name();
            let name = basename.unwrap_or_default().to_string_lossy();
            let duplicate = rows
                .iter()
                .filter(|other| other.path.file_name() == basename)
                .take(2)
                .count()
                > 1;
            if name.trim().is_empty() || duplicate {
                row.path.to_string_lossy().into_owned()
            } else {
                name.into_owned()
            }
        })
        .collect()
}

/// Home publishes the import surface that starts every workspace.
pub(in crate::shell) fn home_menu_groups() -> Vec<MenuGroup<ShellMenu>> {
    vec![
        MenuGroup::new(TextKey::ShellMenuFile)
            .item(
                TextKey::ShellMenuImportCpuProfile,
                ShellMenu::ImportCpuProfile,
            )
            .item(TextKey::HomeImportTrace, ShellMenu::ImportTrace)
            .item(TextKey::HomeAnalyzeHprof, ShellMenu::ImportHprof)
            .item(TextKey::BatteryImportAnalysis, ShellMenu::ImportBattery)
            .item(
                TextKey::FrameImportGfxinfoFramestats,
                ShellMenu::ImportFrameTimeline,
            )
            .separator()
            .item(
                TextKey::InspectorImportArchive,
                ShellMenu::OpenInspectorArchive,
            ),
    ]
}

/// Settings publishes its own sections instead of repeating the page tabs.
pub(in crate::shell) fn settings_menu_groups(page: SettingsPage) -> Vec<MenuGroup<ShellMenu>> {
    let mut group = MenuGroup::new(TextKey::ShellMenuSettingsPage);
    for section in SettingsPage::ALL {
        group = group.check(
            section.text_key(),
            section == page,
            ShellMenu::SettingsTab(section),
        );
    }
    vec![group]
}

/// Layout Inspector menus: archive import, pane and view toggles, and the
/// window and node tools that previously only existed in the native menu.
pub(in crate::shell) fn inspector_menu_groups(
    panels: InspectorPanelVisibility,
    layout: LayoutPreferences,
    state: crate::inspector::InspectorMenuState,
    history: &InspectorRecentHistory,
    history_pending: bool,
    clear_pending: bool,
    language: Language,
) -> Vec<MenuGroup<ShellMenu>> {
    let file = MenuGroup::new(TextKey::ShellMenuFile)
        .item_action(
            TextKey::ShellMenuOpen,
            ShellMenu::OpenInspectorArchive,
            OpenActiveRouteFile,
        )
        .submenu(TextKey::ShellMenuImport, true, |menu| {
            menu.item_when(
                false,
                TextKey::ShellMenuImportScreenshot,
                ShellMenu::Unavailable,
            )
        })
        .submenu(TextKey::ShellMenuOpenRecent, true, |mut menu| {
            if history.loading {
                menu = menu.item_when(false, TextKey::HomeRecentLoading, ShellMenu::Unavailable);
            } else if let Some(error) = &history.error {
                menu = menu.item_when(
                    false,
                    format!("{}: {error}", language.text(TextKey::HomeRecentUnavailable)),
                    ShellMenu::Unavailable,
                );
            } else if history.rows.is_empty() {
                menu = menu.item_when(false, TextKey::ShellMenuNoRecent, ShellMenu::Unavailable);
            } else {
                for (row, label) in history
                    .rows
                    .iter()
                    .zip(inspector_recent_archive_labels(&history.rows))
                {
                    menu = menu.item_when(
                        history.can_open(
                            &row.path,
                            history.generation,
                            state.busy,
                            history_pending,
                        ),
                        label,
                        ShellMenu::OpenRecentInspectorArchive {
                            path: row.path.clone(),
                            generation: history.generation,
                        },
                    );
                }
            }
            menu.separator().item_when(
                history.can_clear(
                    history.generation,
                    state.busy,
                    clear_pending,
                    history_pending,
                ),
                TextKey::ShellMenuClearRecent,
                ShellMenu::ClearRecentInspectorArchives {
                    generation: history.generation,
                },
            )
        })
        .separator()
        .export_submenu(|menu| {
            menu.item_when(
                state.can_export_archive,
                TextKey::ShellMenuExportArchive,
                ShellMenu::ExportInspectorArchive,
            )
        });
    // macOS reaches Settings through the application menu, matching Compose.
    #[cfg(not(target_os = "macos"))]
    let file = file.separator().item_action(
        TextKey::ShellMenuSettings,
        ShellMenu::OpenSettings,
        OpenSettings,
    );
    vec![
        file,
        MenuGroup::new(TextKey::ShellMenuView)
            .check_action(
                TextKey::InspectorToggleHierarchy,
                !panels.hierarchy,
                ShellMenu::ToggleInspectorHierarchy,
                ToggleInspectorHierarchy,
            )
            .check_action(
                TextKey::InspectorToggleFindings,
                !panels.findings,
                ShellMenu::ToggleInspectorFindings,
                ToggleInspectorFindings,
            )
            .check_action(
                TextKey::InspectorToggleDetails,
                !panels.details,
                ShellMenu::ToggleInspectorDetails,
                ToggleInspectorDetails,
            )
            .separator()
            .item_action(
                TextKey::ShellMenuFocusSearch,
                ShellMenu::FocusActiveSearch,
                FocusActiveSearch,
            )
            .item_action(
                if panels.hierarchy || panels.findings || panels.details {
                    TextKey::ShellMenuHideAllPanes
                } else {
                    TextKey::ShellMenuShowAllPanes
                },
                ShellMenu::ToggleAllPanes,
                ToggleAllInspectorPanes,
            )
            .separator()
            .check_action(
                TextKey::SettingsUiHideHierarchy,
                layout.hide_invisible_hierarchy,
                ShellMenu::ToggleLayout(LayoutMenuToggle::HideInvisibleHierarchy),
                ToggleLayoutHideHierarchy,
            )
            .check_action(
                TextKey::SettingsUiHideFindings,
                layout.hide_invisible_findings,
                ShellMenu::ToggleLayout(LayoutMenuToggle::HideInvisibleFindings),
                ToggleLayoutHideFindings,
            )
            .check_action(
                TextKey::SettingsUiHideIndices,
                layout.hide_indices,
                ShellMenu::ToggleLayout(LayoutMenuToggle::HideHierarchyIndices),
                ToggleLayoutHideIndices,
            )
            .separator()
            .check_action(
                TextKey::SettingsUiShowLayers,
                layout.show_layer_buttons,
                ShellMenu::ToggleLayout(LayoutMenuToggle::ShowLayerButtons),
                ToggleLayoutShowLayers,
            )
            .separator()
            .check_action(
                TextKey::SettingsUiShowBounds,
                layout.show_visible_bounds,
                ShellMenu::ToggleLayout(LayoutMenuToggle::ShowVisibleBounds),
                ToggleLayoutShowBounds,
            ),
        MenuGroup::new(TextKey::ShellMenuTools)
            .check(
                TextKey::InspectorAutoScan,
                state.auto_scan,
                ShellMenu::ToggleInspectorAutoScan,
            )
            .separator()
            .item_action_when(
                state.has_selection,
                TextKey::ShellMenuPreviousNode,
                ShellMenu::PreviousInspectorNode,
                PreviousInspectorNode,
            )
            .item_action_when(
                state.has_selection,
                TextKey::ShellMenuNextNode,
                ShellMenu::NextInspectorNode,
                NextInspectorNode,
            )
            // gpui renders the Enter key equivalent as a single character, so this
            // row keeps the command (and its real key binding) without a
            // misleading shortcut label in the native menu.
            .item_when(
                state.has_selection,
                TextKey::ShellMenuToggleSelectedNode,
                ShellMenu::ToggleSelectedInspectorNode,
            )
            .separator()
            .check_action(
                TextKey::SettingsUiShowIds,
                layout.show_ids,
                ShellMenu::ToggleLayout(LayoutMenuToggle::ShowIds),
                ToggleLayoutShowIds,
            )
            .separator()
            .item_action(
                TextKey::InspectorNextWindow,
                ShellMenu::NextInspectorWindow,
                NextInspectorWindow,
            ),
    ]
}

/// Routes that freeze profiler evidence for AI share one Analyze menu.
pub(in crate::shell) fn supports_ai(destination: Destination) -> bool {
    matches!(
        destination,
        Destination::Cpu
            | Destination::MethodRecording
            | Destination::LayoutInspector
            | Destination::Trace
            | Destination::Frame
            | Destination::SourceWorkspaces
            | Destination::Memory
            | Destination::Network
            | Destination::Startup
            | Destination::Battery
            | Destination::Benchmark
            | Destination::Gpu
    )
}

/// The Analyze menu freezes the active workspace's evidence for the AI panel.
pub(in crate::shell) fn analyze_menu_group() -> MenuGroup<ShellMenu> {
    MenuGroup::new(TextKey::ShellMenuAnalyze).item_action(
        TextKey::ShellPrepareAiAnalysis,
        ShellMenu::PrepareAi,
        PrepareCurrentAi,
    )
}

/// All routes share the guide and, outside macOS, a Settings entry.
pub(in crate::shell) fn help_menu_group() -> MenuGroup<ShellMenu> {
    let group = MenuGroup::new(TextKey::ShellMenuHelp)
        .item(TextKey::SettingsUiGuide, ShellMenu::OpenUserGuide);
    // macOS reaches Settings through the application menu.
    #[cfg(not(target_os = "macos"))]
    let group = group
        .separator()
        .item(TextKey::ShellMenuSettings, ShellMenu::OpenSettings);
    group
}

#[derive(Default)]
pub(in crate::shell) struct AiRequestEpoch {
    pub(in crate::shell) next: u64,
    pub(in crate::shell) pending: Option<u64>,
}

impl AiRequestEpoch {
    pub(in crate::shell) fn begin(&mut self) -> Result<u64, String> {
        self.cancel();
        self.next = self
            .next
            .checked_add(1)
            .ok_or("AI request epochs are exhausted")?;
        self.pending = Some(self.next);
        Ok(self.next)
    }

    pub(in crate::shell) fn cancel(&mut self) {
        self.pending = None;
    }

    pub(in crate::shell) fn accepts(
        &self,
        epoch: u64,
        origin: Destination,
        destination: Destination,
    ) -> bool {
        self.pending == Some(epoch) && origin == destination
    }

    pub(in crate::shell) fn take_current(
        &mut self,
        epoch: u64,
        origin: Destination,
        destination: Destination,
    ) -> bool {
        if !self.accepts(epoch, origin, destination) {
            return false;
        }
        self.cancel();
        true
    }
}
