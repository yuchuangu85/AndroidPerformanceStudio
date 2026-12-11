mod charts_ui;
mod firefox_ai;
mod interactions;
mod menu;
mod page_ui;
mod panels_ui;
mod storage;
mod workspace;

pub(crate) use self::storage::{
    CpuSnapshotRef, RecentCpu, cpu_artifact, cpu_snapshot_path, validate_cpu_session,
};
use self::{charts_ui::*, page_ui::*, panels_ui::*, storage::*};

use crate::capture::CaptureWorkspace;
use crate::firefox_viewer::FirefoxViewer;
use crate::import_timing::ImportTiming;
use crate::notifications::{NoticeSnapshot, NoticeSource};
use crate::shell::menubar::MenuGroup;
use crate::simpleperf_tool::{discover_simpleperf, executable_file};
use crate::studio::call_tree;
#[cfg(test)]
use crate::studio::call_tree::{
    FirefoxChartCategory, firefox_chart_category, firefox_chart_color_values,
};
use crate::studio::flame_graph::{
    self, background as firefox_chart_background, text_color as firefox_chart_text_color,
};
use crate::studio::{self, StudioColors};

use aps_capture::CaptureState;
use aps_contracts::{
    ArtifactCompleteness, ArtifactId, Capabilities, CapabilityId, CaptureArtifact, ClockDomain,
    ClockDomainId, ClockKind, ProfilerSession, ProfilerSessionId, Provenance, ProvenanceAction,
    ProvenanceStep, SourceDigest,
};
use aps_cpu::{
    ChartBlock, ChartBlockKind, ChartDomain, ChartFrame, ChartViewport, CpuSession, Direction,
    FullCallTree, MAX_FULL_TREE_ROWS, ProfileSummary, Query, QueryPage, QueryRow, SampleTimeline,
    ThreadInfo, TimelineSample, TimelineViewport, TopFunctionsPage, TopSort, TransformSet,
    WeightType,
};
use aps_platform::{CancellationToken, ProcessRequest, ProcessRunner, TempWorkspace};
use aps_storage::{PageRequest, QueryBinding, Storage, StoredSession};
use aps_ui_foundation::{Language, TextKey};
use gpui_kit::{
    component::{
        IconName, VirtualListScrollHandle,
        input::{Input, InputState},
        menu::{DropdownMenu, PopupMenuItem},
        scroll::{Scrollbar, ScrollbarAxis},
        v_virtual_list,
    },
    prelude::*,
    *,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    hash::{Hash, Hasher},
    io::{BufReader, Cursor, Read, Write},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const PAGE_SIZE: usize = 128;
const RECENT_PAGE_SIZE: usize = 20;
pub(crate) const CPU_MEDIA_TYPE: &str = "application/x-aps-simpleperf-protobuf";
pub(crate) const CPU_SESSION_PREFIX: &str = "cpu-import-v1:";
/// One bounded probe classifies a source by content: it covers the SIMPLEPERF
/// and perf.data magic and the leading meta/threads keys of a Gecko JSON profile.
const CPU_SOURCE_PROBE_BYTES: usize = 64 * 1024;
const SIMPLEPERF_MAGIC: &[u8; 10] = b"SIMPLEPERF";
/// Chart packets are rendered at a fixed logical width and scrolled/painted by
/// the workspace; the engine viewport is independent of the window width.
const CHART_WIDTH_PX: f32 = 1024.0;
const CHART_ROW_HEIGHT_PX: f32 = 18.0;
/// Official Firefox Profiler flame-graph row height and text metrics.
const FLAME_ROW_HEIGHT_PX: f32 = flame_graph::ROW_HEIGHT;
const TIMELINE_BUCKETS: usize = 160;
/// The official Firefox Profiler expanded thread track draws an empty 6 px
/// marker lane, a 25 px activity graph, a 1 px gap and a 5 px sample strip.
const TIMELINE_MARKER_HEIGHT: f32 = 6.;
const TIMELINE_ACTIVITY_HEIGHT: f32 = 25.;
const TIMELINE_ACTIVITY_GAP: f32 = 1.;
const TIMELINE_SAMPLE_HEIGHT: f32 = 5.;
const TIMELINE_TRACK_HEIGHT: f32 = TIMELINE_MARKER_HEIGHT
    + TIMELINE_ACTIVITY_HEIGHT
    + TIMELINE_ACTIVITY_GAP
    + TIMELINE_SAMPLE_HEIGHT;
const TIMELINE_MAX_TRACKS: usize = 24;
const KPI_MAX_COLUMNS: usize = 6;
const KPI_MEDIUM_COLUMNS: usize = 3;
const KPI_NARROW_COLUMNS: usize = 2;
const CALLOUT_TOP_FUNCTIONS: usize = 8;
const OVERVIEW_ROW_LIMIT: usize = 8;
const MAX_CHART_LABELS: usize = 400;
const NAVIGATION_WIDTH_ESTIMATE: f32 = 216.0;

// Only application-owned failures carry resource keys. Engine diagnostics stay
// verbatim, even when their text happens to match an application message.
#[derive(Clone, Debug)]
pub(crate) enum CpuError {
    Local(TextKey),
    Diagnostic(String),
}

impl CpuError {
    pub(crate) fn display(&self, language: Language) -> String {
        match self {
            Self::Local(key) => language.text(*key).to_owned(),
            Self::Diagnostic(message) => message.clone(),
        }
    }
}

impl From<String> for CpuError {
    fn from(message: String) -> Self {
        Self::Diagnostic(message)
    }
}

impl From<&str> for CpuError {
    fn from(message: &str) -> Self {
        Self::Diagnostic(message.to_owned())
    }
}

impl std::ops::Deref for CpuError {
    type Target = str;

    fn deref(&self) -> &str {
        match self {
            Self::Local(key) => Language::English.text(*key),
            Self::Diagnostic(message) => message,
        }
    }
}

impl std::fmt::Display for CpuError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self)
    }
}
const TREE_ROW_HEIGHT: f32 = call_tree::ROW_HEIGHT;

/// Firefox-style transform operations applied to the flame graph and call tree.
#[derive(Clone, Debug, PartialEq, Eq)]
enum TransformOp {
    Focus(String),
    Merge(String),
    Collapse(String),
    Drop(String),
    CollapseRecursion,
}

#[derive(Clone, Default)]
struct DisassemblyPanel {
    symbol: String,
    binary: Option<PathBuf>,
    tool: Option<PathBuf>,
    lines: Vec<String>,
    error: Option<String>,
}
/// Standalone perf.data inputs are converted with a host simpleperf before
/// parsing; both the raw input and converted stream are byte-bounded.
const MAX_PERF_DATA_INPUT_BYTES: u64 = 512 * 1024 * 1024;
const PERF_DATA_CONVERSION_TIMEOUT: Duration = Duration::from_secs(180);

/// Export format chosen from the toolbar dropdown or the File > Export menu.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportKind {
    ReportJson,
    Folded,
    Html,
    Pprof,
    SessionPackage,
}

impl ExportKind {
    fn label(self, language: Language) -> &'static str {
        match self {
            Self::ReportJson => language.text(TextKey::CpuWorkspaceExportReportJson),
            Self::Folded => language.text(TextKey::CpuWorkspaceExportFolded),
            Self::Html => language.text(TextKey::CpuWorkspaceExportHtml),
            Self::Pprof => language.text(TextKey::CpuWorkspaceExportPprof),
            Self::SessionPackage => language.text(TextKey::CpuWorkspaceExportSessionPackage),
        }
    }

    fn saved_message(self, language: Language) -> &'static str {
        match self {
            Self::ReportJson => language.text(TextKey::CpuWorkspaceExportJsonSaved),
            Self::Folded => language.text(TextKey::CpuWorkspaceExportFoldedSaved),
            Self::Html => language.text(TextKey::CpuWorkspaceExportHtmlSaved),
            Self::Pprof => language.text(TextKey::CpuWorkspaceExportPprofSaved),
            Self::SessionPackage => language.text(TextKey::CpuWorkspaceExportSessionSaved),
        }
    }

    fn file_stem(self) -> &'static str {
        match self {
            Self::ReportJson => "cpu-report",
            Self::Folded => "cpu-folded-stacks",
            Self::Html => "cpu-report",
            Self::Pprof => "cpu-profile",
            Self::SessionPackage => "cpu-session",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::ReportJson => "json",
            Self::Folded => "folded",
            Self::Html => "html",
            Self::Pprof => "pprof",
            Self::SessionPackage => "zip",
        }
    }
}

/// Report tabs in the commercial CPU layout order. Marker projections are not
/// produced by the Simpleperf protobuf engine, so those tabs keep their layout
/// and show the shared "not collected" empty state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CpuTab {
    Overview,
    Comparison,
    FlameGraph,
    CallTree,
    TopFunctions,
    StackChart,
    MarkerChart,
    MarkerTable,
}

impl CpuTab {
    const ALL: [Self; 8] = [
        Self::Overview,
        Self::Comparison,
        Self::FlameGraph,
        Self::CallTree,
        Self::TopFunctions,
        Self::StackChart,
        Self::MarkerChart,
        Self::MarkerTable,
    ];

    fn label(self, language: Language) -> &'static str {
        match self {
            Self::Overview => language.text(TextKey::CpuTabOverview),
            Self::Comparison => language.text(TextKey::CpuComparison),
            Self::FlameGraph => language.text(TextKey::CpuFlameGraph),
            Self::CallTree => language.text(TextKey::CpuCallTree),
            Self::TopFunctions => language.text(TextKey::CpuTopFunctions),
            Self::StackChart => language.text(TextKey::CpuTabStackChart),
            Self::MarkerChart => language.text(TextKey::CpuTabMarkerChart),
            Self::MarkerTable => language.text(TextKey::CpuTabMarkerTable),
        }
    }

    fn is_call_stack(self) -> bool {
        matches!(self, Self::FlameGraph | Self::CallTree)
    }

    fn needs_query(self) -> bool {
        matches!(
            self,
            Self::FlameGraph | Self::CallTree | Self::TopFunctions | Self::StackChart
        )
    }
}

#[derive(Clone)]
struct Catalog {
    summary: ProfileSummary,
    threads: Vec<ThreadInfo>,
    events: Vec<String>,
    source_label: String,
    source_digest: SourceDigest,
    byte_length: u64,
}

#[derive(Clone)]
struct CpuComparisonRow {
    name: String,
    resource: String,
    baseline: u64,
    current: u64,
}

#[derive(Clone)]
struct CpuComparison {
    baseline_label: String,
    current_label: String,
    rows: Vec<CpuComparisonRow>,
}

#[derive(Clone, Copy)]
enum FirefoxView {
    Bundled { handoff_to_viewer: bool },
    Online,
}

pub struct CpuWorkspace {
    follow_tooltip: bool,
    viewer_engine: u8,
    viewer_epoch: u64,
    firefox_viewer: Option<FirefoxViewer>,
    /// URL of the local Firefox page already handed to the browser for the
    /// current profile. Reopening the same page must not create a second tab.
    local_viewer_url: Option<String>,
    language: Language,
    metadata_path: Option<PathBuf>,
    snapshot_root: Option<PathBuf>,
    metadata_error: Option<CpuError>,
    association: Option<QueryBinding>,
    recent: Option<RecentCpuPage>,
    recent_busy: bool,
    recent_generation: u64,
    import_cancel: Arc<AtomicBool>,
    import_timing: ImportTiming,
    pending_import_started: Option<Instant>,
    session: Option<Arc<Mutex<CpuSession>>>,
    catalog: Option<Catalog>,
    comparison: Option<CpuComparison>,
    comparison_busy: bool,
    comparison_generation: u64,
    tab: CpuTab,
    top: Option<TopFunctionsPage>,
    /// Top functions for the KPI card and Overview list, refreshed with the
    /// shared timeline instead of once per page.
    overview_top: Option<TopFunctionsPage>,
    chart: Option<ChartFrame>,
    timeline: Option<SampleTimeline>,
    timeline_selection: Option<(i32, u64, usize)>,
    timeline_focus: Option<(i32, u64)>,
    timeline_highlights: Rc<BTreeSet<usize>>,
    chart_selected: Option<String>,
    row_selected: Option<String>,
    /// Symbol requested by a cross-tab focus action; resolved after the next
    /// projection publishes its rows or chart blocks.
    pending_focus: Option<String>,
    /// Hovered chart payload for the floating facts card.
    chart_hover: Option<String>,
    top_sort: TopSort,
    top_descending: bool,
    /// In-flight chart drag: (start fraction, current fraction) of the plot width.
    chart_drag: Option<(f32, f32)>,
    /// Hover position relative to the chart viewport, for the facts card.
    chart_hover_position: Option<(f32, f32)>,
    /// Scroll state of the flame/stack chart surface; the facts card uses its
    /// viewport bounds to choose the visible side of the pointer.
    chart_scroll: ScrollHandle,
    chart_reset_scroll: bool,
    /// Open chart context menu: (x, y, block id).
    chart_menu: Option<(f32, f32, String)>,
    /// Keyboard navigation state for the call-tree table.
    tree: Option<FullCallTree>,
    tree_generation: u64,
    tree_visible: Rc<Vec<usize>>,
    tree_sizes: Rc<Vec<Size<Pixels>>>,
    tree_content_width: f32,
    tree_cache_key: Option<(u64, u64, String)>,
    /// Vertical scroll of the call-tree rows; the virtual list owns the axis.
    tree_scroll: VirtualListScrollHandle,
    /// Horizontal scroll shared by the call-tree header and rows.
    tree_h_scroll: ScrollHandle,
    /// Vertical scroll of the top-functions rows.
    top_scroll: ScrollHandle,
    tree_focus: FocusHandle,
    page_focus: FocusHandle,
    /// Optional host simpleperf executable for standalone perf.data import.
    converter: Option<PathBuf>,
    /// Applied flame/call-tree transforms, in application order.
    transforms: Vec<TransformOp>,
    disassembly: Option<DisassemblyPanel>,
    disassembly_busy: bool,
    disassembly_generation: u64,
    disassembly_cancel: Arc<AtomicBool>,
    /// Optional folder containing binary_cache/ or symbols/ artifacts for
    /// disassembly. Defaults to the Rust data root.
    binary_root: Option<PathBuf>,
    collapsed: BTreeSet<String>,
    details_visible: bool,
    timeline_height: f32,
    timeline_drag: Option<(f32, f32)>,
    export_message: Option<String>,
    zoom_start: f64,
    zoom_end: f64,
    query: Query,
    busy: bool,
    shared_busy: bool,
    generation: u64,
    shared_generation: u64,
    error: Option<CpuError>,
    search: Entity<InputState>,
    start: Entity<InputState>,
    end: Entity<InputState>,
    pending_time_input_sync: bool,
    studio: Option<WeakEntity<crate::shell::Studio>>,
    capture: Option<Entity<CaptureWorkspace>>,
    _capture_subscription: Option<Subscription>,
}

fn capture_import_available(busy: bool, shared_busy: bool) -> bool {
    !busy && !shared_busy
}

fn capture_button_state(
    capturing: bool,
    state: Option<&CaptureState>,
    can_stop: bool,
    workspace_busy: bool,
) -> (TextKey, IconName, bool) {
    if !capturing {
        return (TextKey::CaptureCpuCapture, IconName::Play, !workspace_busy);
    }
    let stoppable = can_stop
        && matches!(
            state,
            Some(
                CaptureState::Recording
                    | CaptureState::Pausing
                    | CaptureState::Paused
                    | CaptureState::Resuming
            )
        );
    (TextKey::CaptureStopAndAnalyze, IconName::Square, stoppable)
}

#[cfg(test)]
mod metadata_tests;
