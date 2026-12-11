mod actions;
mod ai_bridge;
mod chrome_ui;
mod frame_probes;
mod home_page;
mod init;
mod menu_model;
pub(crate) mod menubar;
mod settings_ai;
mod settings_page;

use crate::notifications::{NoticeSnapshot, NoticeSource, NotificationCenter};
use crate::source::memory_diagnosis::{BuildReceipt, OpenVerifiedMemoryField};
use crate::{
    ai::AiWorkspace,
    benchmark::{BenchmarkWorkspace, OpenBenchmarkTrace},
    capture::{CaptureCompleted, CaptureWorkspace},
    cpu::CpuWorkspace,
    evidence::AnalysisRequested,
    frame::{FrameLayoutInspectionRequest, FrameWorkspace},
    home_recent::{
        HistoryMutation, HistoryMutationQueue, RecentPathEntry, RecentPathStore, RecordedFeature,
    },
    import::{ImportWorkspace, OpenVerifiedArtSource, OpenVerifiedNativeSource},
    inspector::{InspectorPanelVisibility, InspectorPanelsChanged, InspectorWorkspace},
    method::MethodWorkspace,
    source::SourceWorkspace,
    targets::{TargetListsChanged, TargetSelectionChanged, TargetsWorkspace},
    trace::TraceWorkspace,
};
use aps_ui_foundation::{
    AccentColor, Destination, DisplayScale, Language, LayoutPreferences, Settings, TextKey,
    ThemeMode, typography,
};
use gpui_kit::{
    base::{TextSelection, TextSelectionLayer},
    component::{
        ActiveTheme, Disableable, IconName, Placement, Selectable, TitleBar,
        button::{Button, ButtonVariants},
        menu::{DropdownMenu, PopupMenuItem},
        tooltip::Tooltip,
    },
    prelude::*,
    *,
};
use menubar::MenuGroup;
use std::{collections::HashMap, path::PathBuf, rc::Rc};

pub(in crate::shell) use self::chrome_ui::navigation_icon_data;
pub(crate) use self::menu_model::*;

pub struct Studio {
    settings: Settings,
    settings_path: Option<PathBuf>,
    destination: Destination,
    cpu: Entity<CpuWorkspace>,
    ai: Entity<AiWorkspace>,
    capture: Entity<CaptureWorkspace>,
    method: Entity<MethodWorkspace>,
    source: Entity<SourceWorkspace>,
    trace: Entity<TraceWorkspace>,
    frame: Entity<FrameWorkspace>,
    benchmark: Entity<BenchmarkWorkspace>,
    inspector: Entity<InspectorWorkspace>,
    imports: HashMap<Destination, Entity<ImportWorkspace>>,
    focus: FocusHandle,
    notice: Option<String>,
    notifications: Entity<NotificationCenter>,
    /// Sampling task that feeds page errors into the notification center.
    notice_task: Option<Task<()>>,
    save_generation: u64,
    settings_save: Option<Task<()>>,
    targets: Entity<TargetsWorkspace>,
    ai_origin: Option<Destination>,
    /// Identity of the profiler evidence currently bound to AI. Profiler
    /// entities notify for ordinary rendering/async progress as well as for
    /// evidence changes, so invalidation must compare the bounded request.
    ai_origin_identity: Option<String>,
    ai_generation: u64,
    ai_request_epoch: AiRequestEpoch,
    memory_source_request_epoch: AiRequestEpoch,
    captured: Option<aps_capture::CapturedArtifact>,
    settings_page: SettingsPage,
    settings_scroll: ScrollHandle,
    settings_ui: settings_page::SettingsUi,
    home_recent: home_page::HomeRecentState,
    home_recent_generation: u64,
    home_recent_task: Option<Task<()>>,
    inspector_recent: InspectorRecentHistory,
    history_mutations: HistoryMutationQueue,
    home_import_pending: bool,
    /// Menus of the active route: native menu data is installed on macOS and the
    /// fallback strip is rendered elsewhere.
    route_menu: Vec<menubar::StripMenu>,
    route_menu_dispatch: Rc<Vec<menubar::RouteDispatch>>,
    /// Signature of the installed route menus; unchanged state does not reinstall
    /// the native menu bar.
    route_menu_signature: String,
    self_handle: WeakEntity<Self>,
    _subscriptions: Vec<Subscription>,
}

#[cfg(test)]
mod menubar_tests;

#[cfg(test)]
pub(crate) const SHELL_SOURCE: &str = concat!(
    include_str!("shell/menu_model.rs"),
    "\n",
    include_str!("shell/init.rs"),
    "\n",
    include_str!("shell/ai_bridge.rs"),
    "\n",
    include_str!("shell/actions.rs"),
    "\n",
    include_str!("shell/chrome_ui.rs"),
    "\n#[cfg(test)]\nmod menubar_tests",
);
