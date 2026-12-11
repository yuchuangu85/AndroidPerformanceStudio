//! Compose Perfetto capture parity for the Trace Analyzer.
//!
//! Mirrors the Compose oracle:
//! - PerfettoCaptureConfig.kt (templates, probe groups, probes, capabilities,
//!   config, state, device) and PerfettoConfigTextBuilder.kt;
//! - PerfettoCapabilityDetector.kt (build properties + data source list);
//! - PerfettoCaptureSession.kt (explicit device capture: push config, start,
//!   stop, pull, cleanup, automatic completion, and artifact metadata).
//!
//! All templates use a common supervisor that retains the Perfetto exit status.
//!
//! Capture is explicit and device-selected: nothing here runs unless the user
//! selects an online device and presses Start Capture. ADB commands are fixed
//! argument vectors executed through aps_platform; the only device-supplied
//! value is the serial, validated by aps_adb::validate_serial. Device output
//! is parsed defensively and bounded.

mod adb_runner;
mod session;
mod textproto;
mod types;

use self::adb_runner::*;
pub(in crate::trace) use self::{textproto::*, types::*};
use super::{capture_config, capture_report};

use aps_adb::{AdbDevice, AdbLocator, validate_serial};
use aps_platform::{
    CancellationToken, MAX_OUTPUT_LIMIT, ProcessError, ProcessOutput, ProcessRequest, ProcessRunner,
};
use aps_ui_foundation::{Language, TextKey};
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::{prelude::*, *};
// page.rs entry point (also reachable as capture_page::capture_page).
#[allow(unused_imports)]
pub(in crate::trace) use super::capture_page::capture_page;

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const REMOTE_STOP_POLL_ATTEMPTS: usize = 20;
const REMOTE_STOP_POLL_DELAY: Duration = Duration::from_millis(250);
const REMOTE_GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_secs(60);
const ADB_QUERY_TIMEOUT: Duration = Duration::from_secs(15);
const ADB_START_TIMEOUT: Duration = Duration::from_secs(60);
const ADB_SHORT_TIMEOUT: Duration = Duration::from_secs(5);
const ADB_TRANSFER_TIMEOUT: Duration = Duration::from_secs(120);
const ADB_DEVICE_PUSH_TIMEOUT: Duration = Duration::from_secs(30);
const SHELL_OUTPUT_LIMIT: usize = 512 * 1024;
const STARTUP_UNCONFIRMED: &str = "Capture uses background launch without waiting for every data source's startup acknowledgement. Data-source readiness and complete coverage remain unverified.";
const CAPTURE_CONFIG_PATH_SEGMENT: &str = "captures";
const DEVICE_INFO_COMMAND: &str = "getprop ro.product.model; getprop ro.build.version.sdk";
const DEVICE_BUILD_COMMAND: &str = "getprop ro.build.version.sdk; getprop ro.build.type";
/// Runs on the device shell: adb itself has no `perfetto` command, so omitting
/// `shell` fails every query and reports all devices as Perfetto-less.
const PERFETTO_QUERY_ARGUMENTS: [&str; 3] = ["shell", "perfetto", "--query"];

static CAPTURE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// Capture runtime state owned by TraceWorkspace.
// ---------------------------------------------------------------------------

/// Config UI entities are created lazily because Capture::new has no Window.
pub(in crate::trace) struct CaptureInputs {
    pub(in crate::trace) target_package: Entity<InputState>,
    pub(in crate::trace) duration: Entity<InputState>,
    pub(in crate::trace) buffer_mb: Entity<InputState>,
    pub(in crate::trace) additional_categories: Entity<InputState>,
    pub(in crate::trace) custom_config: Entity<TextareaState>,
    _subscriptions: Vec<Subscription>,
}

pub(in crate::trace) struct Capture {
    data_dir: Option<PathBuf>,
    language: Language,
    devices: Vec<CaptureDevice>,
    devices_loaded: bool,
    selected_serial: Option<String>,
    refresh_in_progress: bool,
    refresh_error: Option<String>,
    device_generation: u64,
    capabilities: Option<DeviceCapabilities>,
    capabilities_in_progress: bool,
    capability_generation: u64,
    state: CaptureState,
    active: Option<ActiveCapture>,
    generation: u64,
    cancel: CancellationToken,
    selected_template: CaptureTemplate,
    enabled_probes: BTreeSet<Probe>,
    inputs: Option<CaptureInputs>,
    shared_target_package: Option<String>,
    applied_target_package: Option<String>,
    selected_categories: BTreeSet<String>,
    config_draft: String,
    pending_editor_text: Option<String>,
    config_generation: u64,
    config_picking: bool,
    config_notice: Option<String>,
    runtime_notice: Option<String>,
    preflight: Option<super::capture_config::PreflightReport>,
    preflight_dirty: bool,
    integrity: Option<CaptureIntegritySummary>,
}

#[cfg(test)]
const DEVICE_TRACE_PATH: &str = "/data/misc/perfetto-traces/aps-perfetto-trace.pftrace";
#[cfg(test)]
mod config_tests;
#[cfg(test)]
mod tests;
