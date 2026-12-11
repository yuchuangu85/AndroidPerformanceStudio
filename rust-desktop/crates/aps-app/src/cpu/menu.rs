use super::*;

/// In-window menu bar commands for the Cpu workspace. Each screen publishes
/// only the commands its own functionality supports.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum CpuMenuCommand {
    /// Open the active route's file picker (Compose File > Open…, Cmd+O).
    OpenFile,
    /// Open the CPU page's folder picker (Compose File > Open Folder…,
    /// Cmd+Shift+O).
    OpenFolder,
    /// Open the explicit CPU planner; never starts recording by navigation.
    CaptureCpu,
    /// Reopen the saved session an Open Recent row names.
    OpenRecent(RecentCpu),
    /// Save one export format of the open session.
    Export(ExportKind),
    /// Save the Firefox profiler JSON of the open session.
    ExportFirefox,
    OpenSelectedViewer,
    /// Open one capture-configuration section (Compose Tools > Configuration).
    Configuration(u8),
    /// Shell Settings page. macOS reaches Settings through the application menu,
    /// so this row only exists on the other platforms.
    #[cfg(not(target_os = "macos"))]
    OpenSettings,
    /// Layout row whose capability this page does not implement; stays disabled.
    Unavailable,
    /// Reload the bounded saved-session catalog page.
    RefreshRecentMetadata,
    /// Copy the active call-tree / top-functions page as CSV.
    CopyCsv,
    /// Copy the selected row or chart block's symbol.
    CopySymbol,
    /// Drop the parsed session and every published projection.
    CloseSession,
    /// Focus the stack filter input.
    FocusSearch,
    /// Expand every call-tree row.
    ExpandAll,
    /// Collapse every call-tree row that has children.
    CollapseAll,
    /// Show or hide the details pane.
    ToggleDetails,
    /// Clear the sample-time range filter.
    ResetTimeRange,
    /// Clear the flame-graph zoom.
    ResetZoom,
    /// Clear every applied transform.
    ResetTransforms,
    /// Open the indexed source of the selected function.
    OpenSource,
    /// Disassemble the selected function.
    Disassemble,
    /// Pick the folder that holds the symbols/binary_cache artifacts.
    SelectBinaryFolder,
    /// Copy the rendered disassembly lines.
    CopyDisassembly,
    /// Close the disassembly panel.
    CloseDisassembly,
}

/// Symbol and library of the row or chart block the user selected, for menu
/// commands that act on the current selection. Mirrors the details pane, which
/// reads the tree row, the top-functions row or the chart block per tab.
pub(super) fn cpu_selected_function(ws: &CpuWorkspace) -> Option<(String, String)> {
    let selected = ws.row_selected.as_deref();
    if let Some(tree) = ws.tree.as_ref()
        && let Some(row) = tree
            .rows
            .iter()
            .find(|row| Some(row.id.as_str()) == selected)
    {
        return Some((row.name.clone(), row.resource.clone()));
    }
    if let Some(page) = ws.top.as_ref()
        && let Some(row) = page
            .rows
            .iter()
            .find(|row| Some(row.id.as_str()) == selected)
    {
        return Some((row.name.clone(), row.resource.clone()));
    }
    selected_chart_block(ws).map(|block| (block.label.clone(), block.resource.clone()))
}

impl crate::shell::menubar::MenuHost for CpuWorkspace {
    type Command = CpuMenuCommand;

    fn menu_groups(
        &self,
        _language: Language,
    ) -> Vec<crate::shell::menubar::MenuGroup<Self::Command>> {
        vec![
            cpu_file_menu(self),
            cpu_view_menu(self),
            cpu_tools_menu(self),
        ]
    }

    fn run_menu_command(
        &mut self,
        command: Self::Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            // Shell rows run their bound action, so the native menu and the
            // fallback strip share one implementation. The window defers the
            // dispatch, so this never re-enters the shell update.
            CpuMenuCommand::OpenFile => {
                window.dispatch_action(Box::new(crate::shell::OpenActiveRouteFile), cx)
            }
            CpuMenuCommand::OpenFolder => {
                window.dispatch_action(Box::new(crate::shell::OpenFolderActiveRoute), cx)
            }
            CpuMenuCommand::CaptureCpu => {
                window.dispatch_action(Box::new(crate::shell::StartCaptureActiveRoute), cx)
            }
            CpuMenuCommand::OpenRecent(recent) => self.open_recent(recent, cx),
            CpuMenuCommand::Export(kind) => self.save_export(kind, cx),
            CpuMenuCommand::ExportFirefox => self.save_firefox(cx),
            CpuMenuCommand::OpenSelectedViewer => self.open_selected_viewer(cx),
            CpuMenuCommand::Configuration(section) => {
                window.dispatch_action(Box::new(crate::shell::OpenCaptureSettings { section }), cx)
            }
            #[cfg(not(target_os = "macos"))]
            CpuMenuCommand::OpenSettings => {
                window.dispatch_action(Box::new(crate::shell::OpenSettings), cx)
            }
            CpuMenuCommand::Unavailable => {}
            CpuMenuCommand::RefreshRecentMetadata => self.refresh_recent(0, cx),
            CpuMenuCommand::CopyCsv => self.copy_csv(cx),
            CpuMenuCommand::CopySymbol => {
                if let Some((symbol, _)) = cpu_selected_function(self) {
                    self.copy_symbol(symbol, cx);
                }
            }
            CpuMenuCommand::CloseSession => self.close(cx),
            CpuMenuCommand::FocusSearch => self.focus_search(window, cx),
            CpuMenuCommand::ExpandAll => self.expand_all(cx),
            CpuMenuCommand::CollapseAll => self.collapse_all(cx),
            CpuMenuCommand::ToggleDetails => self.set_details_visible(!self.details_visible, cx),
            CpuMenuCommand::ResetTimeRange => self.reset_time_range(cx),
            CpuMenuCommand::ResetZoom => self.reset_zoom(cx),
            CpuMenuCommand::ResetTransforms => self.reset_transforms(cx),
            CpuMenuCommand::OpenSource => {
                if let Some((symbol, resource)) = cpu_selected_function(self) {
                    self.open_source(symbol, resource, window, cx);
                }
            }
            CpuMenuCommand::Disassemble => {
                if let Some((symbol, resource)) = cpu_selected_function(self) {
                    self.disassemble(symbol, resource, cx);
                }
            }
            CpuMenuCommand::SelectBinaryFolder => self.pick_binary_root(cx),
            CpuMenuCommand::CopyDisassembly => self.copy_disassembly(cx),
            CpuMenuCommand::CloseDisassembly => self.close_disassembly(cx),
        }
    }
}

/// File menu of the CPU Profiler page: Compose SimpleperfFileMenu publishes
/// Open…, Open Folder…, Open Recent, the grouped Export rows and Close session in
/// that order, and reaches Settings outside macOS.
pub(super) fn cpu_file_menu(ws: &CpuWorkspace) -> MenuGroup<CpuMenuCommand> {
    let busy = ws.busy;
    let can_export = !busy && ws.session.is_some();
    // The saved-session catalog is the page's recent list. Each row carries the
    // session it names, so a catalog refresh between menu build and click cannot
    // reopen a different snapshot.
    let recent = ws
        .recent
        .as_ref()
        .map_or(&[][..], |page| page.rows.as_slice());
    let file = MenuGroup::new(TextKey::ShellMenuFile)
        .item_action(
            TextKey::ShellMenuOpen,
            CpuMenuCommand::OpenFile,
            crate::shell::OpenActiveRouteFile,
        )
        .item_action_when(
            !busy,
            TextKey::CpuMenuOpenFolder,
            CpuMenuCommand::OpenFolder,
            crate::shell::OpenFolderActiveRoute,
        )
        .item_action_when(
            !busy && !recent.is_empty(),
            TextKey::ShellMenuRecentFiles,
            recent
                .first()
                .map(|row| CpuMenuCommand::OpenRecent(row.clone()))
                .unwrap_or(CpuMenuCommand::Unavailable),
            crate::shell::RecentFilesActiveRoute,
        )
        .submenu(TextKey::ShellMenuOpenRecent, true, |menu| {
            if recent.is_empty() {
                return menu.item_when(
                    false,
                    TextKey::ShellMenuNoRecent,
                    CpuMenuCommand::Unavailable,
                );
            }
            let menu = recent.iter().fold(menu, |menu, row| {
                menu.item_when(
                    !busy,
                    cpu_label(row.binding.source_digest),
                    CpuMenuCommand::OpenRecent(row.clone()),
                )
            });
            // Rust keeps no recent-path list of its own: these rows come from the
            // shared session catalog, so clearing them would delete saved
            // sessions. The row keeps Compose's shape and stays disabled.
            menu.separator().item_when(
                false,
                TextKey::ShellMenuClearRecent,
                CpuMenuCommand::Unavailable,
            )
        })
        .separator()
        .export_submenu(|menu| {
            menu.item_action_when(
                can_export,
                TextKey::CpuWorkspaceExportReportJson,
                CpuMenuCommand::Export(ExportKind::ReportJson),
                crate::shell::ExportActiveRoute,
            )
            .item_when(
                can_export,
                TextKey::CpuWorkspaceExportSessionPackage,
                CpuMenuCommand::Export(ExportKind::SessionPackage),
            )
            .item_when(
                false,
                TextKey::CpuWorkspaceExportScreenshot,
                CpuMenuCommand::Unavailable,
            )
            .separator()
            .item_when(
                false,
                TextKey::CpuWorkspaceExportRawProtobuf,
                CpuMenuCommand::Unavailable,
            )
            .item_when(
                can_export,
                TextKey::CpuExportFirefoxProfile,
                CpuMenuCommand::ExportFirefox,
            )
            .item_when(
                can_export,
                TextKey::CpuWorkspaceExportFolded,
                CpuMenuCommand::Export(ExportKind::Folded),
            )
            .item_when(
                can_export,
                TextKey::CpuWorkspaceExportPprof,
                CpuMenuCommand::Export(ExportKind::Pprof),
            )
            .separator()
            .item_when(
                false,
                TextKey::CpuWorkspaceExportSimpleperfReport,
                CpuMenuCommand::Unavailable,
            )
            .item_when(
                can_export,
                TextKey::CpuWorkspaceExportHtml,
                CpuMenuCommand::Export(ExportKind::Html),
            )
            .item_when(
                can_export,
                TextKey::CpuViewerOpen,
                CpuMenuCommand::OpenSelectedViewer,
            )
        })
        .separator()
        .item_action_when(
            !busy && ws.catalog.is_some(),
            TextKey::CpuWorkspaceCloseSession,
            CpuMenuCommand::CloseSession,
            crate::shell::CloseActiveRoute,
        );
    // macOS reaches Settings through the application menu, matching Compose.
    #[cfg(not(target_os = "macos"))]
    let file = file.separator().item_action(
        TextKey::ShellMenuSettings,
        CpuMenuCommand::OpenSettings,
        crate::shell::OpenSettings,
    );
    file
}

/// View menu of the CPU page: the page's existing search, projection, details
/// and range/zoom/transform rows, which Compose publishes for this screen.
pub(super) fn cpu_view_menu(ws: &CpuWorkspace) -> MenuGroup<CpuMenuCommand> {
    let busy = ws.busy;
    let has_tree = ws.tab == CpuTab::CallTree && ws.tree.is_some();
    let has_range = ws.query.start.is_some() || ws.query.end.is_some();
    let has_zoom = ws.zoom_start > 0.0 || ws.zoom_end < 1.0;
    MenuGroup::new(TextKey::ShellMenuView)
        .item_action(
            TextKey::CpuWorkspaceFocusSearch,
            CpuMenuCommand::FocusSearch,
            crate::shell::FocusActiveSearch,
        )
        .separator()
        .item_when(
            !busy && has_tree,
            TextKey::CpuWorkspaceExpandAll,
            CpuMenuCommand::ExpandAll,
        )
        .item_when(
            !busy && has_tree,
            TextKey::CpuWorkspaceCollapseAll,
            CpuMenuCommand::CollapseAll,
        )
        .separator()
        .check(
            TextKey::CpuDetailsDetails,
            ws.details_visible,
            CpuMenuCommand::ToggleDetails,
        )
        .separator()
        .item_when(
            !busy && has_range,
            TextKey::CpuWorkspaceResetRange,
            CpuMenuCommand::ResetTimeRange,
        )
        .item_when(
            !busy && has_zoom,
            TextKey::CpuWorkspaceResetZoom,
            CpuMenuCommand::ResetZoom,
        )
        .item_when(
            !ws.transforms.is_empty(),
            TextKey::CpuTransformReset,
            CpuMenuCommand::ResetTransforms,
        )
}

/// Tools menu of the CPU page: Compose's capture Configuration submenu plus the
/// page tools this screen can really perform (source/disassembly/binary folder
/// and clipboard actions).
pub(super) fn cpu_tools_menu(ws: &CpuWorkspace) -> MenuGroup<CpuMenuCommand> {
    let busy = ws.busy;
    let has_symbol = cpu_selected_function(ws).is_some_and(|(symbol, _)| !symbol.trim().is_empty());
    let has_csv = matches!(ws.tab, CpuTab::CallTree | CpuTab::TopFunctions);
    let has_disassembly = ws
        .disassembly
        .as_ref()
        .is_some_and(|panel| !panel.lines.is_empty());
    MenuGroup::new(TextKey::ShellMenuTools)
        .item_action_when(
            !busy,
            TextKey::CaptureCpuCapture,
            CpuMenuCommand::CaptureCpu,
            crate::shell::StartCaptureActiveRoute,
        )
        .separator()
        .submenu(TextKey::CommonConfiguration, true, |menu| {
            menu.item(
                TextKey::SettingsUiTemplates,
                CpuMenuCommand::Configuration(0),
            )
            .item(TextKey::SettingsUiCapture, CpuMenuCommand::Configuration(1))
            .item(
                TextKey::SettingsUiAdvanced,
                CpuMenuCommand::Configuration(2),
            )
        })
        .separator()
        .item_action_when(
            has_symbol && ws.studio.is_some(),
            TextKey::CpuDetailsOpenSource,
            CpuMenuCommand::OpenSource,
            crate::shell::GoToSourceActiveRoute,
        )
        .item_when(
            has_symbol,
            TextKey::CpuDisassemble,
            CpuMenuCommand::Disassemble,
        )
        .item_when(
            !busy,
            TextKey::CpuSelectBinaryFolder,
            CpuMenuCommand::SelectBinaryFolder,
        )
        .item_when(
            has_disassembly,
            TextKey::CpuCopyDisassembly,
            CpuMenuCommand::CopyDisassembly,
        )
        .item_when(
            ws.disassembly.is_some() || ws.disassembly_busy,
            TextKey::CpuCloseDisassembly,
            CpuMenuCommand::CloseDisassembly,
        )
        .separator()
        .item_when(
            !busy && has_csv && ws.session.is_some(),
            TextKey::CpuCopyCurrentQueryCsv,
            CpuMenuCommand::CopyCsv,
        )
        .item_when(
            !busy && has_symbol,
            TextKey::CpuWorkspaceCopySymbol,
            CpuMenuCommand::CopySymbol,
        )
        .item_when(
            !busy && !ws.recent_busy && ws.metadata_path.is_some(),
            TextKey::CpuRefreshRecentMetadata,
            CpuMenuCommand::RefreshRecentMetadata,
        )
}

/// Route-shortcut entry points (IDEA-style window shortcuts). These reuse the
/// page's existing commands so the menu rows and the shortcuts share one path.
impl CpuWorkspace {
    pub(crate) fn open_most_recent_session(&mut self, cx: &mut Context<Self>) {
        let recent = self
            .recent
            .as_ref()
            .and_then(|page| page.rows.first())
            .cloned();
        if let Some(recent) = recent {
            self.open_recent(recent, cx);
        }
    }

    pub(crate) fn close_primary(&mut self, cx: &mut Context<Self>) {
        self.close(cx);
    }

    pub(crate) fn open_selected_source_primary(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((symbol, resource)) = cpu_selected_function(self) {
            self.open_source(symbol, resource, window, cx);
        }
    }
}
