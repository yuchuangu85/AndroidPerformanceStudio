//! One bounded, independent ADB sampling loop per selected Android device.
mod analysis;
mod app_info;
mod archive;
mod axis;
mod detail;
mod favorites;
mod handoff;
pub(super) mod meminfo;
mod report;
mod view;

use super::ImportWorkspace;
use super::capture::transport::{HeapCaptureTarget, diagnosis::DiagnosisProbe};
use aps_adb::{AdbClient, AdbDevice, AdbLocator, AndroidApplicationProcess, validate_serial};
use aps_memory::diagnosis::DiagnosisProcess;
use aps_platform::{CancellationToken, ProcessRequest, ProcessRunner};
use aps_ui_foundation::TextKey;
use gpui_kit::*;
use meminfo::{MeminfoSample, MetricKey, MetricSection, parse_meminfo};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(8);
const HISTORY_WINDOW: Duration = Duration::from_secs(120);
const HISTORY_POINTS: usize = 121;

pub(in crate::import) struct LiveCompareUi {
    devices: Vec<DeviceRow>,
    executable: Option<PathBuf>,
    discovering: bool,
    discovery_error: Option<String>,
    discovery_cancel: Option<CancellationToken>,
    session: Option<Session>,
    next_session: u64,
    section: MetricSection,
    favorites: BTreeSet<MetricKey>,
    favorites_only: bool,
    favorites_error: Option<String>,
    favorites_loaded: bool,
    archive: archive::ArchiveUi,
}

impl Default for LiveCompareUi {
    fn default() -> Self {
        Self {
            devices: Vec::new(),
            executable: None,
            discovering: false,
            discovery_error: None,
            discovery_cancel: None,
            session: None,
            next_session: 0,
            section: MetricSection::Summary,
            favorites: BTreeSet::new(),
            favorites_only: false,
            favorites_error: None,
            favorites_loaded: false,
            archive: archive::ArchiveUi::default(),
        }
    }
}

impl Drop for LiveCompareUi {
    fn drop(&mut self) {
        if let Some(cancel) = &self.discovery_cancel {
            cancel.cancel();
        }
        if let Some(session) = &self.session {
            session.cancel.cancel();
        }
    }
}

#[derive(PartialEq, Eq)]
struct DeviceRow {
    device: AdbDevice,
    processes: Vec<AndroidApplicationProcess>,
    selected: Option<u32>,
    error: Option<String>,
}

#[derive(Clone)]
struct Target {
    serial: String,
    device_name: String,
    pid: u32,
    process_name: String,
    package_name: String,
}

#[derive(Clone)]
struct Session {
    id: u64,
    started: Instant,
    stopped_at: Option<Duration>,
    cancel: CancellationToken,
    series: Vec<Series>,
    analysis: analysis::AnalysisState,
}

impl Session {
    fn running(&self) -> bool {
        self.stopped_at.is_none()
    }

    fn latest_elapsed(&self) -> Duration {
        self.stopped_at.unwrap_or_else(|| self.started.elapsed())
    }

    fn display_range(&self, elapsed: Duration) -> analysis::TimeRange {
        self.analysis
            .selection
            .unwrap_or_else(|| analysis::window(elapsed))
    }

    fn set_baseline(&mut self) {
        for series in &mut self.series {
            series.baseline = (!series.ended && series.error.is_none())
                .then(|| {
                    series
                        .samples
                        .back()
                        .filter(|sample| sample.metrics.is_some())
                        .cloned()
                })
                .flatten();
        }
    }

    fn record(&mut self, id: u64, index: usize, observation: Observation) -> bool {
        if self.id != id || !self.running() {
            return false;
        }
        let Some(series) = self.series.get_mut(index) else {
            return false;
        };
        if !series.record(observation) {
            return false;
        }
        if self.series.iter().all(|series| series.ended) {
            self.stop();
        }
        true
    }

    fn stop(&mut self) {
        if self.running() {
            self.stopped_at = Some(self.started.elapsed());
            self.cancel.cancel();
        }
    }
}

#[derive(Clone)]
struct Series {
    target: Target,
    app_info: Option<aps_memory::live_recording::ApplicationInfo>,
    identity: Option<DiagnosisProcess>,
    ended: bool,
    baseline: Option<TimedSample>,
    samples: VecDeque<TimedSample>,
    latest_raw: Option<String>,
    error: Option<String>,
}

#[derive(Clone)]
struct TimedSample {
    /// Host-relative bounds of the verified observation, not delivery time or
    /// synchronized device timestamps. Charts place each attempt at its end.
    started: Duration,
    elapsed: Duration,
    metrics: Option<BTreeMap<MetricKey, u64>>,
    /// Original top-level PSS rows only; nested detail tables are not another
    /// accounting partition and must not be added to their parent rows.
    accounting: BTreeSet<MetricKey>,
    error: Option<String>,
}

impl TimedSample {
    fn duration(&self) -> Duration {
        self.elapsed.saturating_sub(self.started)
    }
}

struct Observation {
    identity: Option<DiagnosisProcess>,
    started: Duration,
    elapsed: Duration,
    /// Identity errors end the segment; a failed meminfo read surrounded by
    /// valid identity observations is a recoverable gap, never a numeric zero.
    outcome: Result<Result<MeminfoSample, String>, String>,
}

impl Series {
    fn current_value(&self, key: &MetricKey) -> Option<u64> {
        if self.error.is_some() {
            return None;
        }
        self.samples.back()?.metrics.as_ref()?.get(key).copied()
    }

    fn new(target: Target) -> Self {
        Self {
            target,
            app_info: None,
            identity: None,
            ended: false,
            baseline: None,
            samples: VecDeque::new(),
            latest_raw: None,
            error: None,
        }
    }

    fn record(&mut self, observation: Observation) -> bool {
        if self.ended {
            return false;
        }
        let Observation {
            identity,
            started,
            elapsed,
            mut outcome,
        } = observation;
        if started > elapsed
            || self
                .samples
                .back()
                .is_some_and(|last| started < last.elapsed)
        {
            outcome = Err("Invalid or overlapping observation interval; segment ended.".into());
        } else if let Some(identity) = identity {
            if identity.serial != self.target.serial
                || identity.pid != self.target.pid
                || identity.process_name != self.target.process_name
                || identity.package_name != self.target.package_name
                || identity.boot_id.is_empty()
                || identity.start_ticks == 0
                || self
                    .identity
                    .as_ref()
                    .is_some_and(|frozen| frozen != &identity)
            {
                outcome = Err("Process identity changed; observation segment ended. Refresh targets and start again.".into());
            } else if self.identity.is_none() {
                self.identity = Some(identity);
            }
        } else if outcome.is_ok() {
            outcome = Err("Process identity is unavailable; observation segment ended.".into());
        }
        self.ended = outcome.is_err();
        let outcome = outcome.unwrap_or_else(Err);
        let (metrics, accounting) = match outcome {
            Ok(sample) => {
                self.latest_raw = Some(sample.raw);
                self.error = None;
                (Some(sample.metrics), sample.accounting)
            }
            Err(error) => {
                self.latest_raw = None;
                self.error = Some(error);
                (None, BTreeSet::new())
            }
        };
        self.samples.push_back(TimedSample {
            started,
            elapsed,
            metrics,
            accounting,
            error: self.error.clone(),
        });
        let cutoff = elapsed.saturating_sub(HISTORY_WINDOW);
        while self.samples.len() > HISTORY_POINTS
            || self
                .samples
                .front()
                .is_some_and(|point| point.elapsed < cutoff)
        {
            self.samples.pop_front();
        }
        true
    }
}

impl LiveCompareUi {
    fn running(&self) -> bool {
        self.session.as_ref().is_some_and(Session::running)
    }

    fn targets_editable(&self) -> bool {
        !self.running() && !self.archive.busy && self.executable.is_some()
    }

    fn can_start(&self) -> bool {
        self.start_block_reason().is_none()
    }

    fn start_block_reason(&self) -> Option<TextKey> {
        if self.running() {
            Some(TextKey::MemoryCompareRunning)
        } else if self.archive.busy || self.archive.writer.is_some() {
            Some(TextKey::MemoryCompareStartRecordingBusy)
        } else if self.executable.is_none() {
            Some(if self.discovering {
                TextKey::MemoryCompareRefreshing
            } else {
                TextKey::MemoryCompareStartAdbUnavailable
            })
        } else if self.selected_targets().is_empty() {
            Some(TextKey::MemoryCompareChooseTargets)
        } else {
            None
        }
    }

    fn selected_targets(&self) -> Vec<Target> {
        self.devices
            .iter()
            .filter(|row| row.device.is_online() && row.error.is_none())
            .filter_map(|row| {
                let pid = row.selected?;
                let process = row.processes.iter().find(|process| process.pid == pid)?;
                Some(Target {
                    serial: row.device.serial.clone(),
                    device_name: row.device.display_name(),
                    pid,
                    process_name: process.name.clone(),
                    package_name: process.package_name.clone(),
                })
            })
            .collect()
    }

    fn update_devices(&mut self, mut devices: Vec<DeviceRow>) -> bool {
        // Retain only selections whose full process descriptor is still present
        // on the same device. Never silently pick another PID on refresh.
        for row in &mut devices {
            let retained = self
                .devices
                .iter()
                .find(|old| old.device.serial == row.device.serial)
                .and_then(|old| old.processes.iter().find(|p| Some(p.pid) == old.selected));
            row.selected = retained
                .filter(|process| row.processes.contains(process))
                .map(|process| process.pid);
        }
        if self.devices == devices {
            return false;
        }
        self.devices = devices;
        true
    }
}

impl ImportWorkspace {
    fn memory_compare_can_start(&self) -> bool {
        self.memory_compare.can_start() && self.memory_compare_start_conflict().is_none()
    }

    fn memory_compare_start_conflict(&self) -> Option<TextKey> {
        // Local imports, exports and saved-diagnosis analysis do not own this
        // workflow's ADB probes, cancellation token or recording writer.
        if self.diagnosis_is_active() {
            Some(TextKey::MemoryCompareStartDiagnosisActive)
        } else if self.memory_capture.in_progress {
            Some(TextKey::MemoryCompareStartCaptureActive)
        } else {
            None
        }
    }

    fn memory_compare_start_block_reason(&self) -> Option<TextKey> {
        self.memory_compare
            .start_block_reason()
            .or_else(|| self.memory_compare_start_conflict())
    }

    pub(in crate::import::memory) fn memory_compare_status_text(&self) -> Option<String> {
        let session = self.memory_compare.session.as_ref()?;
        let state = self.language.text(if session.running() {
            TextKey::MemoryCompareRunning
        } else {
            TextKey::MemoryCompareStopped
        });
        Some(format!(
            "{} · {}",
            state,
            self.language.format(
                TextKey::MemoryCompareElapsed,
                &[
                    (
                        "time",
                        &format!("{:.1}", session.latest_elapsed().as_secs_f64())
                    ),
                    ("window", &HISTORY_WINDOW.as_secs()),
                ],
            )
        ))
    }

    fn memory_compare_set_baseline(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.memory_compare.session {
            session.set_baseline();
            cx.notify();
        }
    }

    fn memory_compare_set_mode(&mut self, mode: analysis::DisplayMode, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.memory_compare.session {
            session.analysis.mode = mode;
            cx.notify();
        }
    }

    fn memory_compare_set_cursor(&mut self, cursor: Option<Duration>, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.memory_compare.session {
            session.analysis.cursor = cursor;
            cx.notify();
        }
    }

    fn memory_compare_set_range(
        &mut self,
        range: Option<analysis::TimeRange>,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = &mut self.memory_compare.session {
            session.analysis.selection = range;
            cx.notify();
        }
    }

    fn memory_compare_toggle_favorite(&mut self, key: MetricKey, cx: &mut Context<Self>) {
        let mut favorites = self.memory_compare.favorites.clone();
        if !favorites.remove(&key) {
            favorites.insert(key);
        }
        // A corrupt or unwritable preference must not look successfully saved.
        match favorites_path().and_then(|path| favorites::save(&path, &favorites)) {
            Ok(()) => {
                self.memory_compare.favorites = favorites;
                self.memory_compare.favorites_error = None;
            }
            Err(error) => self.memory_compare.favorites_error = Some(error),
        }
        cx.notify();
    }

    pub(super) fn memory_live_comparison_running(&self) -> bool {
        self.memory_compare.running()
    }
    pub(super) fn memory_compare_enter(&mut self, cx: &mut Context<Self>) {
        if !self.memory_compare.favorites_loaded {
            self.memory_compare.favorites_loaded = true;
            match favorites_path().and_then(|path| favorites::load(&path)) {
                Ok(favorites) => self.memory_compare.favorites = favorites,
                Err(error) => self.memory_compare.favorites_error = Some(error),
            }
        }
        // Discovery is explicit: entering the view refreshes once and the Refresh
        // button re-runs it. A background poll cannot detect attach/detach through
        // this ADB layer without re-running `cmd package list packages` and `ps`
        // for every device; that kept Refresh disabled and rebuilt each process
        // menu (closing an open search) while the operator was picking a target.
        self.memory_compare_refresh(cx);
    }

    fn memory_compare_refresh(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.memory_compare;
        if state.discovering || state.running() {
            return;
        }
        state.discovering = true;
        let cancel = CancellationToken::new();
        state.discovery_cancel = Some(cancel.clone());
        let discovery = cx.background_executor().spawn({
            let cancel = cancel.clone();
            async move {
                let location = AdbLocator::new()
                    .locate(None)
                    .map_err(|error| error.to_string())?;
                let client = AdbClient::new(location).with_timeout(COMMAND_TIMEOUT);
                let devices = client
                    .list_devices(&cancel)
                    .map_err(|error| error.to_string())?;
                Ok::<_, String>((client, devices))
            }
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = match discovery.await {
                Ok((client, devices)) => {
                    let executable = client.location().executable.clone();
                    let tasks = devices.into_iter().map(|device| {
                        let client = client.clone();
                        let cancel = cancel.clone();
                        cx.background_executor()
                            .spawn(async move { discover_processes(&client, device, &cancel) })
                    });
                    let devices = futures::future::join_all(tasks).await;
                    Ok((executable, devices))
                }
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |this, cx| {
                let state = &mut this.memory_compare;
                state.discovering = false;
                state.discovery_cancel = None;
                // Once Start captured the selected targets, discovery may not
                // rebuild the controls or alter the target list for the active run.
                if !state.running() {
                    match result {
                        Ok((executable, devices)) => {
                            state.executable = Some(executable);
                            state.discovery_error = None;
                            state.update_devices(devices);
                        }
                        Err(error) => {
                            state.executable = None;
                            state.discovery_error = Some(error);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn memory_compare_select(&mut self, serial: &str, pid: Option<u32>, cx: &mut Context<Self>) {
        let state = &mut self.memory_compare;
        if !state.targets_editable() {
            return;
        }
        if let Some(row) = state
            .devices
            .iter_mut()
            .find(|row| row.device.serial == serial)
        {
            row.selected =
                pid.filter(|pid| row.processes.iter().any(|process| process.pid == *pid));
            cx.notify();
        }
    }

    fn memory_compare_start(&mut self, cx: &mut Context<Self>) {
        if !self.memory_compare_can_start() {
            return;
        }
        let state = &self.memory_compare;
        let Some(executable) = state.executable.clone() else {
            return;
        };
        let targets = state.selected_targets();
        self.memory_compare_create_recording(executable, targets, cx);
    }

    fn memory_compare_begin(
        &mut self,
        executable: PathBuf,
        targets: Vec<Target>,
        app_infos: Vec<aps_memory::live_recording::ApplicationInfo>,
        recording: archive::RecordingHandle,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.memory_compare;
        let id = state.next_session;
        state.next_session = id.wrapping_add(1);
        let started = Instant::now();
        let cancel = CancellationToken::new();
        state.session = Some(Session {
            id,
            started,
            stopped_at: None,
            cancel: cancel.clone(),
            series: targets
                .iter()
                .cloned()
                .zip(app_infos)
                .map(|(target, app_info)| {
                    let mut series = Series::new(target);
                    series.app_info = Some(app_info);
                    series
                })
                .collect(),
            analysis: analysis::AnalysisState::default(),
        });
        state.section = MetricSection::Summary;
        let executable = Arc::new(executable);
        for (index, target) in targets.into_iter().enumerate() {
            let executable = executable.clone();
            let cancel = cancel.clone();
            let recording = recording.clone();
            cx.spawn(async move |this, cx| {
                let mut probe = None;
                while !cancel.is_cancelled() {
                    let begun = Instant::now();
                    let (next_probe, observation, persisted) = cx
                        .background_executor()
                        .spawn({
                            let target = target.clone();
                            let executable = executable.clone();
                            let cancel = cancel.clone();
                            let recording = recording.clone();
                            async move {
                                let (probe, observation) =
                                    observe_target(&executable, &target, probe, started, &cancel);
                                let persisted = archive::append_observation(
                                    &recording,
                                    index,
                                    &observation,
                                    &cancel,
                                );
                                (probe, observation, persisted)
                            }
                        })
                        .await;
                    probe = next_probe;
                    let ended = observation.outcome.is_err();
                    let accepted = this
                        .update(cx, |this, cx| {
                            if let Err(error) = persisted {
                                if this
                                    .memory_compare
                                    .session
                                    .as_ref()
                                    .is_some_and(|session| session.id == id && session.running())
                                {
                                    this.memory_compare.archive.error = Some(error);
                                    this.memory_compare_finish_recording(false, None, cx);
                                }
                                return false;
                            }
                            let accepted = this
                                .memory_compare
                                .session
                                .as_mut()
                                .is_some_and(|session| session.record(id, index, observation));
                            if accepted {
                                if !this.memory_compare.running() {
                                    this.memory_compare_finish_recording(true, None, cx);
                                }
                                cx.notify();
                            }
                            accepted
                        })
                        .unwrap_or(false);
                    if !accepted || ended {
                        break;
                    }
                    // Devices are independent. A timeout must not delay other devices
                    // or cause back-to-back probes on the stalled one.
                    let delay = POLL_INTERVAL
                        .saturating_sub(begun.elapsed())
                        .max(Duration::from_millis(100));
                    cx.background_executor().timer(delay).await;
                }
            })
            .detach();
        }
        cx.notify();
    }

    fn memory_compare_stop(&mut self, cx: &mut Context<Self>) {
        self.memory_compare_finish_recording(true, None, cx);
    }

    fn memory_compare_export_ready(&self) -> bool {
        !self.busy
            && !self.export_busy
            && self.memory_compare.session.as_ref().is_some_and(|session| {
                session
                    .series
                    .iter()
                    .any(|series| !series.samples.is_empty())
            })
    }

    fn memory_compare_export_html(&mut self, cx: &mut Context<Self>) {
        if !self.memory_compare_export_ready() {
            return;
        }
        let Some(session) = self.memory_compare.session.clone() else {
            return;
        };
        // Freeze the retained samples when the user clicks Export. A running
        // comparison can keep sampling while the picker and report are open.
        let elapsed = session.latest_elapsed();
        let directory = aps_platform::home_directory().unwrap_or_else(|_| PathBuf::from("."));
        let filename = format!(
            "{}-{}.html",
            safe_report_stem(
                session
                    .series
                    .first()
                    .map(|series| series.target.package_name.as_str())
                    .unwrap_or("memory"),
            ),
            report_timestamp(),
        );
        let picker = cx.prompt_for_new_path(&directory, Some(&filename));
        self.export_busy = true;
        self.export_generation = self.export_generation.wrapping_add(1);
        self.memory_state.notice = None;
        self.memory_state.error = None;
        let generation = self.export_generation;
        let language = self.language;
        cx.spawn(async move |this, cx| {
            let chosen = picker.await;
            let target = this
                .update(cx, |this, cx| {
                    if this.export_generation != generation {
                        return None;
                    }
                    match chosen {
                        Ok(Ok(Some(path))) => Some(path),
                        Ok(Err(_)) => {
                            this.memory_state.error =
                                Some(language.text(TextKey::ImportUiSavePickerFailed).to_owned());
                            this.export_busy = false;
                            cx.notify();
                            None
                        }
                        _ => {
                            this.export_busy = false;
                            cx.notify();
                            None
                        }
                    }
                })
                .ok()
                .flatten();
            let Some(target) = target else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    let target = html_report_path(target).ok_or_else(|| {
                        language
                            .text(TextKey::MemoryCompareReportExtension)
                            .to_owned()
                    })?;
                    let html = report::render_html(&session, elapsed, language)?;
                    crate::import::export::write_new_file(&target, html.as_bytes())?;
                    Ok::<_, String>(target)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.export_generation != generation {
                    return;
                }
                this.export_busy = false;
                match result {
                    Ok(path) => {
                        this.memory_state.notice = Some(language.format(
                            TextKey::MemoryCompareReportSaved,
                            &[("path", &path.display())],
                        ));
                        this.memory_state.error = None;
                    }
                    Err(error) => this.memory_state.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

fn safe_report_stem(package: &str) -> String {
    let mut stem: String = package
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    while stem.ends_with('.') || stem.ends_with(' ') {
        stem.pop();
    }
    if stem.is_empty() || stem == "." || stem == ".." {
        "memory".into()
    } else {
        stem.chars().take(96).collect()
    }
}

fn report_timestamp() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as i64);
    let days = millis.div_euclid(86_400_000);
    let day_millis = millis.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let hour = day_millis / 3_600_000;
    let minute = (day_millis / 60_000) % 60;
    let second = (day_millis / 1_000) % 60;
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    (year, month as u32, day as u32)
}

fn html_report_path(mut path: PathBuf) -> Option<PathBuf> {
    let Some(extension) = path.extension() else {
        return path.set_extension("html").then_some(path);
    };
    let is_html = extension.eq_ignore_ascii_case("html") || extension.eq_ignore_ascii_case("htm");
    is_html.then_some(path)
}

fn discover_processes(
    client: &AdbClient,
    device: AdbDevice,
    cancel: &CancellationToken,
) -> DeviceRow {
    let mut row = DeviceRow {
        device,
        processes: Vec::new(),
        selected: None,
        error: None,
    };
    if row.device.is_online() {
        match client.target_snapshot(&row.device.serial, cancel) {
            Ok(snapshot) => row.processes = snapshot.application_processes(),
            Err(error) => row.error = Some(error.to_string()),
        }
    }
    row
}

pub(super) struct DiagnosisMeminfo {
    pub raw: String,
    pub pss: Option<u64>,
    pub rss: Option<u64>,
    pub swap_pss: Option<u64>,
    pub breakdown: aps_memory::diagnosis::usage::MemoryBreakdown,
}

pub(super) fn diagnosis_meminfo(
    executable: &Path,
    target: &super::capture::transport::HeapCaptureTarget,
    cancel: &CancellationToken,
) -> Result<DiagnosisMeminfo, String> {
    let sample = read_sample(
        executable,
        &Target {
            serial: target.serial.clone(),
            device_name: target.serial.clone(),
            pid: target.pid,
            process_name: target.process_name.clone(),
            package_name: target.package_name.clone(),
        },
        cancel,
    )?;
    let metric = |measure: &str| {
        [MetricSection::Summary, MetricSection::Detail]
            .into_iter()
            .find_map(|section| {
                sample
                    .metrics
                    .get(&MetricKey {
                        section,
                        category: "Total".into(),
                        measure: measure.into(),
                        unit: meminfo::MetricUnit::Kib,
                    })
                    .copied()
            })
    };
    Ok(DiagnosisMeminfo {
        breakdown: summary_pss_breakdown(&sample),
        pss: metric("PSS"),
        rss: metric("RSS"),
        swap_pss: metric("Swap PSS"),
        raw: sample.raw,
    })
}

fn summary_pss_breakdown(sample: &MeminfoSample) -> aps_memory::diagnosis::usage::MemoryBreakdown {
    let pss = |category: &str| {
        sample
            .metrics
            .get(&MetricKey {
                section: MetricSection::Summary,
                category: category.into(),
                measure: "PSS".into(),
                unit: meminfo::MetricUnit::Kib,
            })
            .copied()
    };
    aps_memory::diagnosis::usage::MemoryBreakdown {
        java_heap_kib: pss("Java Heap"),
        native_heap_kib: pss("Native Heap"),
        graphics_kib: pss("Graphics"),
        code_kib: pss("Code"),
        stack_kib: pss("Stack"),
        private_other_kib: pss("Private Other"),
        system_kib: pss("System"),
    }
}

fn favorites_path() -> Result<PathBuf, String> {
    crate::settings_path()?
        .parent()
        .map(|root| root.join("memory-live-favorites.json"))
        .ok_or_else(|| "Missing application preference directory".into())
}

fn observe_target(
    executable: &Path,
    target: &Target,
    probe: Option<DiagnosisProbe>,
    session_started: Instant,
    cancel: &CancellationToken,
) -> (Option<DiagnosisProbe>, Observation) {
    let started = session_started.elapsed();
    let probe = probe.map_or_else(
        || {
            DiagnosisProbe::open_at(
                HeapCaptureTarget {
                    serial: target.serial.clone(),
                    pid: target.pid,
                    process_name: target.process_name.clone(),
                    package_name: target.package_name.clone(),
                },
                executable.to_owned(),
                cancel,
            )
        },
        Ok,
    );
    let (probe, identity, outcome) = match probe {
        Ok(probe) => {
            let identity = Some(probe.process());
            let outcome = probe.observe(cancel, || read_sample(executable, target, cancel));
            (Some(probe), identity, outcome)
        }
        Err(error) => (None, None, Err(error)),
    };
    (
        probe,
        Observation {
            identity,
            started,
            elapsed: session_started.elapsed(),
            outcome,
        },
    )
}

fn sample_request(executable: &Path, target: &Target) -> Result<ProcessRequest, String> {
    validate_serial(&target.serial).map_err(|error| error.to_string())?;
    if target.pid == 0 {
        return Err("Invalid Android process ID".into());
    }
    let mut request = ProcessRequest::new(executable).args([
        "-s",
        &target.serial,
        "shell",
        "dumpsys",
        "meminfo",
        "-a",
        &target.pid.to_string(),
    ]);
    request.timeout = COMMAND_TIMEOUT;
    request.stdout_limit = 1024 * 1024;
    request.stderr_limit = 64 * 1024;
    Ok(request)
}

fn read_sample(
    executable: &Path,
    target: &Target,
    cancel: &CancellationToken,
) -> Result<MeminfoSample, String> {
    let request = sample_request(executable, target)?;
    let output = ProcessRunner
        .run(&request, cancel)
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        let detail = detail
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or_default();
        return if detail.is_empty() {
            Err(format!("adb meminfo exited with {}", output.status))
        } else {
            Err(detail.chars().take(240).collect())
        };
    }
    let text = String::from_utf8_lossy(&output.stdout);
    if let Some(message) = text
        .lines()
        .find(|line| line.trim_start().starts_with("No process found for:"))
    {
        return Err(message.trim().chars().take(240).collect());
    }
    parse_meminfo(&text, target.pid, &target.process_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aps_adb::parse_devices;

    #[::core::prelude::v1::test]
    fn footer_status_tracks_sampling_and_freezes_elapsed_time_after_stop() {
        for language in [
            aps_ui_foundation::Language::English,
            aps_ui_foundation::Language::SimplifiedChinese,
        ] {
            let mut workspace =
                ImportWorkspace::new(aps_ui_foundation::Destination::Memory, language);
            assert!(workspace.memory_compare_status_text().is_none());
            workspace.memory_compare.session = Some(Session {
                id: 1,
                started: Instant::now(),
                stopped_at: None,
                cancel: CancellationToken::new(),
                series: Vec::new(),
                analysis: analysis::AnalysisState::default(),
            });
            let running = workspace.memory_compare_status_text().unwrap();
            assert!(running.starts_with(language.text(TextKey::MemoryCompareRunning)));
            assert!(running.contains("120"));
            workspace
                .memory_compare
                .session
                .as_mut()
                .unwrap()
                .stopped_at = Some(Duration::from_millis(1500));
            let stopped = workspace.memory_compare_status_text().unwrap();
            assert!(stopped.starts_with(language.text(TextKey::MemoryCompareStopped)));
            assert!(stopped.contains("1.5"));
            workspace.memory_compare.session.as_mut().unwrap().started =
                Instant::now() - Duration::from_secs(30);
            assert_eq!(workspace.memory_compare_status_text().unwrap(), stopped);
        }
    }

    fn target(serial: &str, pid: u32) -> Target {
        Target {
            serial: serial.into(),
            device_name: serial.into(),
            pid,
            process_name: "com.example.app".into(),
            package_name: "com.example.app".into(),
        }
    }

    fn identity(target: &Target) -> DiagnosisProcess {
        DiagnosisProcess {
            serial: target.serial.clone(),
            pid: target.pid,
            process_name: target.process_name.clone(),
            package_name: target.package_name.clone(),
            boot_id: "12345678-1234-1234-1234-123456789abc".into(),
            start_ticks: 123,
        }
    }

    fn observation(
        target: &Target,
        elapsed: Duration,
        outcome: Result<MeminfoSample, String>,
    ) -> Observation {
        Observation {
            identity: Some(identity(target)),
            started: elapsed,
            elapsed,
            outcome: Ok(outcome),
        }
    }

    fn record(series: &mut Series, elapsed: Duration, outcome: Result<MeminfoSample, String>) {
        let observation = observation(&series.target, elapsed, outcome);
        assert!(series.record(observation));
    }

    pub(super) fn row(serial: &str, pid: u32, name: &str) -> DeviceRow {
        let device = parse_devices(&format!(
            "List of devices attached\n{serial} device model:Example\n"
        ))
        .unwrap()
        .remove(0);
        DeviceRow {
            device,
            processes: vec![AndroidApplicationProcess {
                pid,
                parent_pid: 1,
                user: "u0_a123".into(),
                name: name.into(),
                package_name: name.into(),
            }],
            selected: Some(pid),
            error: None,
        }
    }

    #[::core::prelude::v1::test]
    fn an_in_flight_refresh_does_not_disable_previously_discovered_targets() {
        let mut state = LiveCompareUi::default();
        state.discovering = true;
        assert!(
            !state.targets_editable(),
            "initial discovery has no published ADB target"
        );
        state.executable = Some("adb".into());
        state.devices = vec![row("first", 1, "com.same"), row("second", 2, "com.same")];
        assert_eq!(state.selected_targets().len(), 2);
        assert!(
            state.targets_editable(),
            "background refresh must not consume Start or process selection"
        );
    }

    #[::core::prelude::v1::test]
    fn one_device_is_sufficient_but_an_empty_or_active_target_set_cannot_start() {
        let mut ui = LiveCompareUi::default();
        ui.executable = Some("adb".into());
        assert!(!ui.can_start());
        ui.devices = vec![row("single", 42, "com.example.app")];
        assert!(ui.can_start());
        assert_eq!(ui.selected_targets().len(), 1);
        ui.session = Some(Session {
            id: 1,
            started: Instant::now(),
            stopped_at: None,
            cancel: CancellationToken::new(),
            series: ui.selected_targets().into_iter().map(Series::new).collect(),
            analysis: analysis::AnalysisState::default(),
        });
        assert!(!ui.can_start());
        ui.session.as_mut().unwrap().stop();
        assert!(ui.can_start());
        ui.devices[0].selected = None;
        assert!(!ui.can_start());
    }

    fn selected_comparison_workspace() -> ImportWorkspace {
        let mut workspace = ImportWorkspace::new(
            aps_ui_foundation::Destination::Memory,
            aps_ui_foundation::Language::English,
        );
        workspace.memory_compare.executable = Some("adb".into());
        workspace.memory_compare.devices =
            vec![row("first", 42, "com.same"), row("second", 42, "com.same")];
        workspace
    }

    #[::core::prelude::v1::test]
    fn comparison_start_is_independent_of_local_import_export_and_retest_work() {
        for task in ["import", "export", "retest"] {
            let mut workspace = selected_comparison_workspace();
            match task {
                "import" => workspace.busy = true,
                "export" => workspace.export_busy = true,
                "retest" => workspace.memory_diagnosis.retest.busy = true,
                _ => unreachable!(),
            }
            assert_eq!(workspace.memory_compare.selected_targets().len(), 2);
            assert!(!workspace.diagnosis_handoff_ready());
            assert!(
                workspace.memory_compare_can_start(),
                "local {task} must not disable independent ADB observation"
            );
            assert!(workspace.memory_compare_start_block_reason().is_none());
            workspace.memory_compare.archive.busy = true;
            assert!(
                workspace.memory_compare_start_conflict().is_none(),
                "local {task} must not abort a prepared recording"
            );
        }
    }

    #[::core::prelude::v1::test]
    fn comparison_start_waits_for_capture_and_recording_operations() {
        let mut workspace = selected_comparison_workspace();
        assert!(workspace.memory_compare_can_start());
        workspace.memory_capture.in_progress = true;
        assert!(!workspace.memory_compare_can_start());
        workspace.memory_capture.in_progress = false;
        workspace.memory_compare.archive.busy = true;
        assert!(!workspace.memory_compare_can_start());
        workspace.memory_compare.archive.busy = false;
        workspace.memory_compare.discovering = true;
        assert!(workspace.memory_compare_can_start());
    }

    #[::core::prelude::v1::test]
    fn comparison_start_reason_matches_eligibility_after_refresh_and_recording_changes() {
        let mut workspace = selected_comparison_workspace();
        workspace.memory_compare.discovery_error = Some("ADB server unavailable".into());
        workspace.memory_compare.executable = None;
        assert_eq!(workspace.memory_compare.selected_targets().len(), 2);
        assert_eq!(
            workspace.memory_compare_start_block_reason(),
            Some(TextKey::MemoryCompareStartAdbUnavailable)
        );
        assert!(!workspace.memory_compare_can_start());
        workspace.memory_compare.discovering = true;
        assert_eq!(
            workspace.memory_compare_start_block_reason(),
            Some(TextKey::MemoryCompareRefreshing)
        );
        workspace.memory_compare.executable = Some("adb".into());
        assert!(workspace.memory_compare_can_start());
        assert!(workspace.memory_compare_start_block_reason().is_none());
        workspace.memory_capture.in_progress = true;
        assert_eq!(
            workspace.memory_compare_start_block_reason(),
            Some(TextKey::MemoryCompareStartCaptureActive)
        );
        assert!(!workspace.memory_compare_can_start());
        workspace.memory_capture.in_progress = false;
        workspace.memory_compare.archive.busy = true;
        assert_eq!(
            workspace.memory_compare_start_block_reason(),
            Some(TextKey::MemoryCompareStartRecordingBusy)
        );
        assert!(!workspace.memory_compare_can_start());
        workspace.memory_compare.archive.busy = false;
        assert!(workspace.memory_compare_can_start());
        for row in &mut workspace.memory_compare.devices {
            row.selected = None;
        }
        assert_eq!(
            workspace.memory_compare_start_block_reason(),
            Some(TextKey::MemoryCompareChooseTargets)
        );
        assert!(!workspace.memory_compare_can_start());
    }

    #[::core::prelude::v1::test]
    fn same_or_different_apps_are_routed_to_their_own_serial_and_pid() {
        let mut ui = LiveCompareUi::default();
        ui.devices = vec![
            row("first", 90, "com.same"),
            row("second", 90, "com.same"),
            row("third", 91, "com.other"),
        ];
        let targets = ui.selected_targets();
        assert_eq!(targets.len(), 3);
        assert_eq!(targets[0].process_name, targets[1].process_name);
        assert_ne!(targets[0].process_name, targets[2].process_name);
        for target in targets {
            let request = sample_request(Path::new("adb"), &target).unwrap();
            let expected = [
                "-s",
                &target.serial,
                "shell",
                "dumpsys",
                "meminfo",
                "-a",
                &target.pid.to_string(),
            ];
            assert!(
                request
                    .arguments
                    .iter()
                    .map(|arg| arg.to_str().unwrap())
                    .eq(expected)
            );
        }
    }

    #[::core::prelude::v1::test]
    fn refresh_retains_only_the_same_descriptor_on_the_same_device() {
        let mut ui = LiveCompareUi::default();
        ui.devices = vec![
            row("first", 90, "com.same"),
            row("second", 90, "com.same"),
            row("third", 91, "com.other"),
        ];
        ui.update_devices(vec![
            row("second", 90, "com.changed"),
            row("first", 90, "com.same"),
            row("third", 92, "com.other"),
        ]);
        assert_eq!(
            ui.devices
                .iter()
                .map(|row| row.selected)
                .collect::<Vec<_>>(),
            [None, Some(90), None]
        );
    }

    #[::core::prelude::v1::test]
    fn an_unchanged_refresh_reports_no_change_and_keeps_every_selection() {
        // An identical discovery must not rebuild rows: rebuilding drops the
        // open process menu and the query the operator is typing.
        let mut ui = LiveCompareUi::default();
        ui.devices = vec![row("first", 90, "com.same"), row("second", 91, "com.other")];
        let unchanged = vec![row("first", 90, "com.same"), row("second", 91, "com.other")];
        assert!(!ui.update_devices(unchanged));
        assert_eq!(
            ui.devices
                .iter()
                .map(|row| row.selected)
                .collect::<Vec<_>>(),
            [Some(90), Some(91)]
        );
    }

    #[::core::prelude::v1::test]
    fn a_failed_device_adds_a_gap_clears_raw_and_does_not_affect_other_devices() {
        let mut first = Series::new(target("first", 42));
        let mut second = Series::new(target("second", 42));
        let sample = || {
            Ok(MeminfoSample {
                accounting: BTreeSet::new(),
                raw: "dumpsys".into(),
                metrics: BTreeMap::new(),
            })
        };
        record(&mut first, Duration::ZERO, sample());
        record(&mut second, Duration::ZERO, sample());
        record(&mut first, POLL_INTERVAL, Err("meminfo timed out".into()));
        assert!(first.samples.front().unwrap().metrics.is_some());
        assert!(first.samples.back().unwrap().metrics.is_none());
        assert!(first.latest_raw.is_none());
        assert_eq!(first.error.as_deref(), Some("meminfo timed out"));
        assert_eq!(first.samples.back().unwrap().error, first.error);
        assert!(!first.ended, "a verified meminfo failure is only a gap");
        assert_eq!(second.latest_raw.as_deref(), Some("dumpsys"));
        record(&mut first, POLL_INTERVAL * 2, sample());
        assert!(first.error.is_none());
        assert!(first.samples.back().unwrap().metrics.is_some());
        assert_eq!(first.samples[1].error.as_deref(), Some("meminfo timed out"));
    }

    #[::core::prelude::v1::test]
    fn stopped_or_replaced_sessions_reject_late_worker_results() {
        let mut session = Session {
            id: 2,
            started: Instant::now(),
            stopped_at: None,
            cancel: CancellationToken::new(),
            series: vec![Series::new(target("first", 42))],
            analysis: analysis::AnalysisState::default(),
        };
        let attempt =
            |message: &str| observation(&target("first", 42), Duration::ZERO, Err(message.into()));
        assert!(!session.record(1, 0, attempt("old run")));
        assert!(!session.record(2, 99, attempt("invalid device")));
        assert!(session.record(2, 0, attempt("active run")));
        session.stop();
        assert!(session.cancel.is_cancelled());
        assert!(!session.record(2, 0, attempt("stopped run")));
        assert_eq!(session.series[0].samples.len(), 1);
        assert_eq!(session.series[0].error.as_deref(), Some("active run"));
    }

    #[::core::prelude::v1::test]
    fn report_filename_uses_safe_package_and_timestamp() {
        assert_eq!(
            safe_report_stem("com.example.app:remote"),
            "com.example.app_remote"
        );
        assert_eq!(safe_report_stem("C:/bad\\name"), "C__bad_name");
        assert!(report_timestamp().contains('-'));
    }

    #[::core::prelude::v1::test]
    fn export_target_has_an_html_extension() {
        assert_eq!(
            html_report_path("comparison".into()),
            Some("comparison.html".into())
        );
        assert_eq!(
            html_report_path("comparison.HTM".into()),
            Some("comparison.HTM".into())
        );
        assert!(html_report_path("comparison.svg".into()).is_none());
    }

    #[::core::prelude::v1::test]
    fn live_numeric_values_refresh_and_never_reuse_missing_observations() {
        let key = MetricKey {
            section: MetricSection::Summary,
            category: "Total".into(),
            measure: "PSS".into(),
            unit: meminfo::MetricUnit::Kib,
        };
        let mut series = Series::new(target("first", 42));
        assert_eq!(series.current_value(&key), None);
        for (seconds, value) in [(1, 123), (2, 456), (3, 0)] {
            record(
                &mut series,
                Duration::from_secs(seconds),
                Ok(MeminfoSample {
                    accounting: BTreeSet::new(),
                    metrics: BTreeMap::from([(key.clone(), value)]),
                    raw: String::new(),
                }),
            );
            assert_eq!(series.current_value(&key), Some(value));
        }
        record(&mut series, Duration::from_secs(4), Err("timeout".into()));
        assert_eq!(series.current_value(&key), None);
        record(
            &mut series,
            Duration::from_secs(5),
            Ok(MeminfoSample {
                accounting: BTreeSet::new(),
                metrics: BTreeMap::new(),
                raw: String::new(),
            }),
        );
        assert_eq!(series.current_value(&key), None);
    }

    #[::core::prelude::v1::test]
    fn history_is_bounded_by_both_time_and_count() {
        let mut series = Series::new(target("device", 42));
        for tick in 0..(HISTORY_POINTS * 2) {
            record(
                &mut series,
                Duration::from_millis(tick as u64),
                Err("test".into()),
            );
        }
        assert_eq!(series.samples.len(), HISTORY_POINTS);
        record(&mut series, HISTORY_WINDOW * 2, Err("test".into()));
        assert_eq!(series.samples.len(), 1);
    }

    #[::core::prelude::v1::test]
    fn a_changed_process_identity_permanently_ends_only_its_series() {
        let original = target("first", 42);
        let successful = || {
            Ok(MeminfoSample {
                accounting: BTreeSet::new(),
                raw: "verified".into(),
                metrics: BTreeMap::new(),
            })
        };
        for change in ["serial", "pid", "name", "package", "boot", "ticks"] {
            let mut series = Series::new(original.clone());
            record(&mut series, Duration::from_secs(1), successful());
            let frozen = series.identity.clone();
            let mut changed = observation(&original, Duration::from_secs(2), successful());
            let process = changed.identity.as_mut().unwrap();
            match change {
                "serial" => process.serial = "second".into(),
                "pid" => process.pid += 1,
                "name" => process.process_name.push_str(":remote"),
                "package" => process.package_name = "com.other".into(),
                "boot" => process.boot_id = "12345678-1234-1234-1234-123456789abd".into(),
                "ticks" => process.start_ticks += 1,
                _ => unreachable!(),
            }
            assert!(series.record(changed), "{change}");
            assert!(series.ended, "{change}");
            assert_eq!(series.identity, frozen);
            assert!(series.samples.back().unwrap().metrics.is_none());
            assert!(series.samples.back().unwrap().error.is_some());
            assert!(series.latest_raw.is_none());
            assert!(!series.record(observation(&original, Duration::from_secs(3), successful())));
            assert_eq!(series.samples.len(), 2, "ended series must never reconnect");
        }
    }

    #[::core::prelude::v1::test]
    fn unverified_values_are_discarded_and_terminal_errors_are_not_recoverable_gaps() {
        for bound in [true, false] {
            let target = target("first", 42);
            let mut series = Series::new(target.clone());
            if bound {
                record(
                    &mut series,
                    Duration::ZERO,
                    Ok(MeminfoSample {
                        accounting: BTreeSet::new(),
                        raw: "old".into(),
                        metrics: BTreeMap::new(),
                    }),
                );
            }
            let mut failure = observation(
                &target,
                Duration::from_secs(1),
                Ok(MeminfoSample {
                    accounting: BTreeSet::new(),
                    raw: "unverified".into(),
                    metrics: BTreeMap::new(),
                }),
            );
            if bound {
                failure.outcome = Err("identity access denied after reading meminfo".into());
            } else {
                failure.identity = None;
            }
            assert!(series.record(failure));
            assert!(series.ended);
            assert!(series.latest_raw.is_none());
            assert!(series.samples.back().unwrap().metrics.is_none());
            assert!(!series.record(observation(
                &target,
                Duration::from_secs(2),
                Err("timeout".into())
            )));
        }
    }

    #[::core::prelude::v1::test]
    fn session_stops_only_after_every_observation_segment_has_ended() {
        let mut session = Session {
            id: 1,
            started: Instant::now(),
            stopped_at: None,
            cancel: CancellationToken::new(),
            series: vec![
                Series::new(target("first", 42)),
                Series::new(target("second", 42)),
            ],
            analysis: analysis::AnalysisState::default(),
        };
        let terminal = |target: &Target| Observation {
            identity: Some(identity(target)),
            started: Duration::ZERO,
            elapsed: Duration::ZERO,
            outcome: Err("device rebooted".into()),
        };
        assert!(session.record(1, 0, terminal(&target("first", 42))));
        assert!(session.running());
        assert!(!session.cancel.is_cancelled());
        assert!(!session.record(1, 0, terminal(&target("first", 42))));
        assert!(session.record(1, 1, terminal(&target("second", 42))));
        assert!(!session.running());
        assert!(session.cancel.is_cancelled());
    }

    #[::core::prelude::v1::test]
    fn records_worker_intervals_and_per_attempt_errors_without_erasing_time_skew() {
        let mut session = Session {
            id: 1,
            started: Instant::now() - Duration::from_secs(60),
            stopped_at: None,
            cancel: CancellationToken::new(),
            series: vec![
                Series::new(target("first", 42)),
                Series::new(target("second", 42)),
            ],
            analysis: analysis::AnalysisState::default(),
        };
        for (index, start_ms, end_ms) in [(0, 1_000, 9_000), (1, 1_500, 2_000)] {
            let mut attempt = observation(
                &session.series[index].target,
                Duration::from_millis(end_ms),
                Err("meminfo timeout".into()),
            );
            attempt.started = Duration::from_millis(start_ms);
            assert!(session.record(1, index, attempt));
        }
        let slow = session.series[0].samples.back().unwrap();
        let fast = session.series[1].samples.back().unwrap();
        assert_eq!(slow.duration(), Duration::from_secs(8));
        assert_eq!(fast.duration(), Duration::from_millis(500));
        assert_eq!(slow.elapsed - fast.elapsed, Duration::from_secs(7));
        assert_eq!(slow.error.as_deref(), Some("meminfo timeout"));
        assert!(slow.metrics.is_none());
        assert!(fast.metrics.is_none());
    }
}

#[cfg(test)]
mod diagnosis_categories_tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn categories_only_use_app_summary_pss_and_keep_absence_distinct_from_zero() {
        let mut sample = MeminfoSample {
            accounting: BTreeSet::new(),
            raw: String::new(),
            metrics: BTreeMap::new(),
        };
        for (section, category, measure, value) in [
            (MetricSection::Detail, "Native Heap", "PSS", 310),
            (MetricSection::Summary, "Native Heap", "RSS", 300),
            (MetricSection::Summary, "Java Heap", "PSS", 0),
            (MetricSection::Summary, "Graphics", "PSS", 42),
        ] {
            sample.metrics.insert(
                MetricKey {
                    section,
                    category: category.into(),
                    measure: measure.into(),
                    unit: meminfo::MetricUnit::Kib,
                },
                value,
            );
        }
        let values = summary_pss_breakdown(&sample);
        assert_eq!(values.java_heap_kib, Some(0));
        assert_eq!(values.native_heap_kib, None);
        assert_eq!(values.graphics_kib, Some(42));
    }
}
