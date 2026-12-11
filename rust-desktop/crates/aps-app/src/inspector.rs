use aps_layout_inspector::{
    Bounds as LayoutBounds, ComposeEvidence, ComposeValueEvidence, DisplayInfo, EdgeInsets,
    InspectorArchive, InspectorProtocolFrame, LayoutAnalysis, LayoutNode, LayoutWindow, NodeKind,
};
use aps_platform::CancellationToken;
use aps_ui_foundation::{Language, LayoutPreferences, TextKey};
use gpui_kit::{
    base::TextSelection,
    component::{
        Disableable, IconName, Sizable,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        input::{Input, InputState},
        menu::{ContextMenuExt, DropdownMenu, PopupMenuItem},
        scroll::ScrollableElement,
    },
    prelude::*,
    *,
};
use std::{
    collections::BTreeSet,
    io::Cursor,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use crate::import_timing::ImportTiming;
use crate::notifications::{NoticeSnapshot, NoticeSource};
use crate::studio::{self, StudioColors};

mod chrome_ui;
mod compiler_reports;
mod details_ui;
mod export;
mod findings;
mod hierarchy;
mod hierarchy_list;
mod live;
mod preview_ui;
mod timeline;
mod timeline_ui;
mod windows;
mod workspace;

pub(in crate::inspector) use self::{chrome_ui::*, details_ui::*};

const MAX_CANVAS_NODES: usize = 4000;

// Compose LayoutInspectorMainPage metrics (dp), mirrored so the Rust page keeps
// the same dense layout contract.
const HEADER_TOOLBAR_HEIGHT: f32 = 40.0;
const PANEL_HEADER_HEIGHT: f32 = 29.0;
const STATUS_HEIGHT: f32 = 29.0;
const SPLITTER: f32 = 7.0;
const FINDINGS_HEIGHT: f32 = 240.0;
const HIERARCHY_WIDTH: f32 = 320.0;
const PROPERTIES_WIDTH: f32 = 300.0;
// Compose PaneLayout/FindingsLayout drag bounds.
const HIERARCHY_MIN_WIDTH: f32 = 180.0;
const HIERARCHY_MAX_WIDTH: f32 = 640.0;
const PROPERTIES_MIN_WIDTH: f32 = 200.0;
const PROPERTIES_MAX_WIDTH: f32 = 600.0;
const CANVAS_MIN_WIDTH: f32 = 320.0;
const FINDINGS_MIN_HEIGHT: f32 = 56.0;
const FINDINGS_MAX_RATIO: f32 = 0.5;
const HIERARCHY_ROW_HEIGHT: f32 = 20.0;
const HIERARCHY_INDENT: f32 = 14.0;
const DETAIL_LABEL_WIDTH: f32 = 108.0;
const TOOLBAR_BUTTON_HEIGHT: f32 = 24.0;
const TOOLBAR_BUTTON_RADIUS: f32 = 4.0;
// Compose PreviewZoomState: 50%–250% in 25% steps.
const MIN_ZOOM: f32 = 0.5;
const MAX_ZOOM: f32 = 2.5;
const ZOOM_STEP: f32 = 0.25;

const PREVIEW_SURFACE_DARK: u32 = 0x2c2c2e;
const PREVIEW_SURFACE_LIGHT: u32 = 0xffffff;

/// Compose `CaptureTargetMode`: the offline archive adapter has no live
/// capture, so the selection stays presentation state and never starts a
/// device operation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CaptureTargetMode {
    ForegroundApp,
    SystemUi,
}

impl CaptureTargetMode {
    const ALL: [Self; 2] = [Self::ForegroundApp, Self::SystemUi];

    fn label(self, language: Language) -> &'static str {
        match self {
            Self::ForegroundApp => language.text(TextKey::InspectorCaptureForeground),
            Self::SystemUi => language.text(TextKey::InspectorCaptureSystemUi),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DetailsTab {
    Overview,
    Layout,
    Drawing,
    Accessibility,
    Compose,
    Evidence,
}

impl DetailsTab {
    const ALL: [Self; 6] = [
        Self::Overview,
        Self::Layout,
        Self::Drawing,
        Self::Accessibility,
        Self::Compose,
        Self::Evidence,
    ];

    fn label(self, language: Language) -> &'static str {
        match self {
            Self::Overview => language.text(TextKey::InspectorDetailsOverview),
            Self::Layout => language.text(TextKey::InspectorDetailsLayout),
            Self::Drawing => language.text(TextKey::InspectorDetailsDrawing),
            Self::Accessibility => language.text(TextKey::InspectorDetailsAccessibility),
            Self::Compose => language.text(TextKey::InspectorDetailsCompose),
            Self::Evidence => language.text(TextKey::InspectorDetailsEvidence),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FindingsTone {
    All,
    Info,
    Warning,
    Error,
}

impl FindingsTone {
    const ALL: [Self; 4] = [Self::All, Self::Info, Self::Warning, Self::Error];

    fn label(self, language: Language, count: usize) -> String {
        match self {
            Self::All => language.format(TextKey::InspectorFindingsAll, &[("count", &count)]),
            Self::Info => language.format(TextKey::InspectorFindingsInfo, &[("count", &count)]),
            Self::Warning => {
                language.format(TextKey::InspectorFindingsWarning, &[("count", &count)])
            }
            Self::Error => language.format(TextKey::InspectorFindingsError, &[("count", &count)]),
        }
    }

    fn color(self, colors: &StudioColors) -> Rgba {
        match self {
            Self::All => colors.accent,
            Self::Info => colors.info,
            Self::Warning => colors.warning,
            Self::Error => colors.error,
        }
    }
}

/// Shared preference changes from the preview toolbar are persisted by the shell.
#[derive(Clone, Copy)]
pub struct InspectorPreferencesChanged(pub LayoutPreferences);
impl EventEmitter<InspectorPreferencesChanged> for InspectorWorkspace {}

/// Pane visibility changed; the shell mirrors it in the native View menu.
pub struct InspectorPanelsChanged;
impl EventEmitter<InspectorPanelsChanged> for InspectorWorkspace {}
impl EventEmitter<crate::home_recent::RecentArtifactOpened> for InspectorWorkspace {}

/// One pane splitter drag; deltas are applied against the start sizes so a
/// clamped pane never accumulates rounding drift (Compose PaneLayout drags).
#[derive(Clone, Copy, PartialEq, Eq)]
enum PaneDragKind {
    Hierarchy,
    Properties,
    Findings,
}

#[derive(Clone, Copy)]
struct PreviewDrag {
    start_x: f32,
    start_y: f32,
    start_pan: (f32, f32),
    moved: bool,
}

/// Viewport/content geometry captured while the canvas paints, so wheel, drag
/// and scrollbar handlers share one clamping model (Compose
/// PreviewPanState.clamp).
#[derive(Clone, Copy)]
struct PreviewMetrics {
    viewport: Bounds<Pixels>,
    source: PreviewSource,
    base_scale: f32,
    origin: Point<Pixels>,
    scale: f32,
    pan: (f32, f32),
    content_w: f32,
    content_h: f32,
    zoom: f32,
}

#[derive(Clone, Copy)]
struct CanvasFrame {
    origin: Point<Pixels>,
    width: f32,
    height: f32,
    scale: f32,
    pan: (f32, f32),
    viewport: Bounds<Pixels>,
}

fn preview_pan_limits(content_w: f32, content_h: f32, vw: f32, vh: f32) -> (f32, f32) {
    (
        ((content_w - vw) / 2.0).max(0.0),
        ((content_h - vh) / 2.0).max(0.0),
    )
}

fn preview_clamp_pan(
    pan: (f32, f32),
    content_w: f32,
    content_h: f32,
    vw: f32,
    vh: f32,
) -> (f32, f32) {
    let (limit_x, limit_y) = preview_pan_limits(content_w, content_h, vw, vh);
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

fn paint_preview_scrollbars(
    window: &mut Window,
    viewport: Bounds<Pixels>,
    vw: f32,
    vh: f32,
    content_w: f32,
    content_h: f32,
    pan: (f32, f32),
    track: Rgba,
    thumb: Rgba,
) {
    let track_w = (vw - 20.0).max(1.0);
    let track_x = viewport.origin.x + px(6.0);
    let bar_y = viewport.origin.y + viewport.size.height - px(5.0);
    window.paint_quad(quad(
        Bounds {
            origin: point(track_x, bar_y),
            size: size(px(track_w), px(2.0)),
        },
        px(1.0),
        track,
        px(0.0),
        transparent_black(),
        Default::default(),
    ));
    let limit_x = ((content_w - vw) / 2.0).max(0.0);
    let thumb_w = if limit_x <= 0.0 {
        track_w
    } else {
        (vw / content_w.max(1.0) * track_w).clamp(24.0, track_w)
    };
    let fraction_x = if limit_x <= 0.0 {
        0.0
    } else {
        ((pan.0 + limit_x) / (2.0 * limit_x)).clamp(0.0, 1.0)
    };
    window.paint_quad(quad(
        Bounds {
            origin: point(
                track_x + px(fraction_x * (track_w - thumb_w)),
                bar_y - px(1.0),
            ),
            size: size(px(thumb_w), px(4.0)),
        },
        px(2.0),
        thumb,
        px(0.0),
        transparent_black(),
        Default::default(),
    ));
    let track_h = (vh - 20.0).max(1.0);
    let track_y = viewport.origin.y + px(6.0);
    let bar_x = viewport.origin.x + viewport.size.width - px(5.0);
    window.paint_quad(quad(
        Bounds {
            origin: point(bar_x, track_y),
            size: size(px(2.0), px(track_h)),
        },
        px(1.0),
        track,
        px(0.0),
        transparent_black(),
        Default::default(),
    ));
    let limit_y = ((content_h - vh) / 2.0).max(0.0);
    let thumb_h = if limit_y <= 0.0 {
        track_h
    } else {
        (vh / content_h.max(1.0) * track_h).clamp(24.0, track_h)
    };
    let fraction_y = if limit_y <= 0.0 {
        0.0
    } else {
        ((pan.1 + limit_y) / (2.0 * limit_y)).clamp(0.0, 1.0)
    };
    window.paint_quad(quad(
        Bounds {
            origin: point(
                bar_x - px(1.0),
                track_y + px(fraction_y * (track_h - thumb_h)),
            ),
            size: size(px(4.0), px(thumb_h)),
        },
        px(2.0),
        thumb,
        px(0.0),
        transparent_black(),
        Default::default(),
    ));
}

#[derive(Clone, Copy)]
struct PaneDrag {
    kind: PaneDragKind,
    start_x: f32,
    start_y: f32,
    start_hierarchy: f32,
    start_properties: f32,
    start_findings: f32,
    available_width: f32,
    available_height: f32,
}

/// Pane visibility projected for the shell-owned native menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InspectorPanelVisibility {
    pub hierarchy: bool,
    pub findings: bool,
    pub details: bool,
}

pub struct InspectorWorkspace {
    language: Language,
    compiler_reports: compiler_reports::CompilerReportUi,
    export: export::ExportUi,
    preferences: LayoutPreferences,
    /// Visibility for the published frame. Preference changes affect the next
    /// successful capture/import, not the hierarchy currently being inspected.
    frame_show_system_composables: bool,
    import_timing: ImportTiming,
    hovered: Option<String>,
    archive: Option<Arc<InspectorArchive>>,
    timeline: timeline::History,
    timeline_scroll: ScrollHandle,
    timeline_reveal_selected: bool,
    window: usize,
    selected: Option<String>,
    isolation: hierarchy::IsolationState,
    hidden: BTreeSet<String>,
    collapsed: BTreeSet<String>,
    search: Entity<InputState>,
    show_hierarchy: bool,
    show_findings: bool,
    show_details: bool,
    details_tab: DetailsTab,
    findings_tone: FindingsTone,
    findings: Arc<LayoutAnalysis>,
    findings_ui: findings::UiState,
    selected_finding: Option<usize>,
    zoom: f32,
    show_bounds: bool,
    compatible_capture: bool,
    /// True when the current live frame came from the in-app agent transport
    /// instead of the ADB View/UIAutomator projection.
    agent_capture: bool,
    auto_scan: live::ScanLoop,
    auto_scan_task: Option<Task<()>>,
    resume_auto_scan_after_confirmation_pending: bool,
    capturing: bool,
    busy: bool,
    error: Option<String>,
    generation: u64,
    cancel: CancellationToken,
    studio: Option<WeakEntity<crate::shell::Studio>>,
    target_serial: Option<String>,
    capture_target: CaptureTargetMode,
    /// Compose `CanvasPane` local state: crop the preview to the app window
    /// instead of the full display. Presentation-only; never persisted.
    app_only: bool,
    screenshot_image: Option<Arc<RenderImage>>,
    screenshot_image_source: Option<PreviewSource>,
    /// Compose Agent opt-in, mirroring the Compose toolbar checkbox. Offline
    /// archives have no live injection; checking it reveals the Compose
    /// inspection sidecar (Compose category/summary) captured in the archive.
    compose_agent: bool,
    /// The explicit confirmation dialog shown before enabling full Compose inspection.
    compose_inspection_confirmation_pending: bool,
    compose_bridge: Option<Arc<aps_layout_inspector::ComposeBridge>>,
    /// Resizable pane sizes, mirroring Compose's remembered pane widths and
    /// findings height. Session state only, like Compose's remember state.
    hierarchy_width: f32,
    properties_width: f32,
    findings_height: f32,
    pane_drag: Option<PaneDrag>,
    hierarchy_scroll: UniformListScrollHandle,
    hierarchy_cache: hierarchy::HierarchyCache,
    preview_cache: hierarchy::PreviewCache,
    /// Preview pan offset from the centred content, in window pixels
    /// (Compose PreviewPanState).
    preview_pan: (f32, f32),
    /// Canvas drag/selection state: a left press pans the canvas and only
    /// selects on release when the pointer did not move.
    preview_drag: Option<PreviewDrag>,
    preview_bar_drag: Option<bool>,
    preview_metrics: Arc<Mutex<Option<PreviewMetrics>>>,
}

/// Menu-relevant Layout Inspector state: the native menu enables tree
/// navigation only while a node is selected and ignores archive operations while
/// an import is in flight.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InspectorMenuState {
    pub busy: bool,
    pub has_selection: bool,
    pub has_archive: bool,
    pub can_export_archive: bool,
    pub auto_scan: bool,
}

#[cfg(test)]
mod indentation_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) const INSPECTOR_SOURCE: &str = concat!(
    include_str!("inspector/workspace.rs"),
    "\n",
    include_str!("inspector/chrome_ui.rs"),
    "\n",
    include_str!("inspector/preview_ui.rs"),
    "\n",
    include_str!("inspector/details_ui.rs"),
    "\n#[cfg(test)]\nmod tests",
);
