//! One single-device investigation. Live Compare remains a separate workflow.
use super::capture::transport::{HeapCaptureTarget, diagnosis::DiagnosisProbe};
use super::{ImportWorkspace, MemoryViewMode, widgets::toolbar_button};
use crate::source::memory_diagnosis::OpenVerifiedMemoryField;
use crate::studio::{self, StudioColors};
use aps_contracts::SourceDigest;
use aps_memory::diagnosis::{
    DiagnosisBuild, DiagnosisComparison, DiagnosisHeap, DiagnosisOrigin, DiagnosisProcess,
    DiagnosisSample, DiagnosisSession, DiagnosisStage, DiagnosisState, HeapObservation,
    HoldingFieldObservation, MAX_SESSION_MS, MetricComparison, automation,
};
use aps_platform::CancellationToken;
use aps_ui_foundation::Language;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::{
    component::input::{Input, InputState},
    prelude::*,
    *,
};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const INTERVAL_MS: u64 = 2_000;

impl EventEmitter<OpenVerifiedMemoryField> for ImportWorkspace {}

#[derive(Default)]
pub(in crate::import) struct DiagnosisUi {
    pub(super) impact: super::advanced::MemoryImpactUi,
    pub(super) retest: super::retest::RetestUi,
    current: Option<Arc<DiagnosisSession>>,
    terminal_saved: bool,
    active: Option<Live>,
    pending_end: Option<(DiagnosisState, Option<String>)>,
    scenario: Option<Entity<InputState>>,
    handoff_scenario: Option<String>,
    recent: Vec<String>,
    loading: bool,
    reading_heap: bool,
    pub(super) error: Option<String>,
    before: BTreeSet<String>,
    after: BTreeSet<String>,
    comparison: Option<DiagnosisComparison>,
    usage_category: Option<aps_memory::diagnosis::usage::MemoryCategory>,
    // Paths are registered only after verification, by the application-owned
    // capture/reopen path. Arbitrary file-picker imports do not grant this.
    verified_heaps: HashMap<PathBuf, String>,
    sources: HashMap<PathBuf, SourceBinding>,
}

impl DiagnosisUi {
    fn register_heap(&mut self, run: &DiagnosisSession, heap: &DiagnosisHeap, path: PathBuf) {
        self.verified_heaps
            .insert(path.clone(), heap.sha256.clone());
        if heap.build_verified
            && let Some(build) = &run.build
        {
            self.sources.insert(
                path,
                SourceBinding {
                    hprof: heap.sha256.clone(),
                    package: run.process.package_name.clone(),
                    apk: build.apk_sha256.clone(),
                },
            );
        }
    }

    fn owns_heap(&self, path: &Path, digest: &str) -> bool {
        self.current.as_ref().is_some_and(|run| {
            !self.active.as_ref().is_some_and(|live| live.id != run.id)
                && run.heaps.iter().any(|heap| heap.sha256 == digest)
                && self
                    .verified_heaps
                    .get(path)
                    .is_some_and(|value| value == digest)
        })
    }

    fn comparison_pair<'a>(
        &self,
        tabs: impl IntoIterator<Item = (u64, &'a Path, &'a str)>,
    ) -> Option<(u64, u64)> {
        let run = self.current.as_ref()?;
        let tabs: Vec<_> = tabs
            .into_iter()
            .filter(|(_, path, digest)| self.owns_heap(path, digest))
            .collect();
        // Use the same last-per-stage evidence as compare_runs, never tab-open
        // order or a reproduction heap in place of baseline/cooldown.
        let tab_for_stage = |stage| {
            let heap = run.heaps.iter().rfind(|heap| heap.stage == stage)?;
            tabs.iter()
                .find(|(_, _, digest)| *digest == heap.sha256)
                .map(|(id, _, _)| *id)
        };
        let before = tab_for_stage(DiagnosisStage::Baseline)?;
        let after = tab_for_stage(DiagnosisStage::Cooldown)?;
        (before != after).then_some((before, after))
    }

    pub(super) fn automation_evidence(&self) -> Result<Option<aps_json::Value>, String> {
        if self.loading || self.active.is_some() || self.reading_heap {
            return Ok(None);
        }
        if let Some(report) = &self.comparison {
            return automation::comparison(report).map(Some);
        }
        self.current
            .as_deref()
            .filter(|run| self.terminal_saved && run.state != DiagnosisState::Recording)
            .map(automation::summary)
            .transpose()
    }
}

struct Live {
    id: String,
    started: Option<Instant>,
    cancel: CancellationToken,
    probing: bool,
    capturing: bool,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Clone)]
struct SourceBinding {
    hprof: String,
    package: String,
    apk: Vec<String>,
}

pub(super) struct DiagnosisCapture {
    run: Arc<DiagnosisSession>,
    started: Instant,
    root: PathBuf,
}

impl DiagnosisCapture {
    pub(super) fn expects(&self, target: &HeapCaptureTarget) -> bool {
        same_target(&self.run.process, Some(target))
    }

    pub(super) fn expected_instance(&self) -> (&str, u64) {
        (&self.run.process.boot_id, self.run.process.start_ticks)
    }

    pub(super) fn retain(
        self,
        artifact: &super::capture::transport::CapturedHeap,
        snapshot: &aps_memory::MemorySnapshot,
        cancel: &CancellationToken,
    ) -> Result<(DiagnosisSession, PathBuf), String> {
        if !self.expects(&artifact.target)
            || artifact.boot_id != self.run.process.boot_id
            || artifact.start_ticks != self.run.process.start_ticks
            || cancel.is_cancelled()
        {
            return Err("The heap does not belong to this diagnostic process instance.".into());
        }
        // A build observed when recording started is useful for comparing runs,
        // but must also match at capture before allowing a source jump.
        let mut run = Arc::unwrap_or_clone(self.run);
        let snapshot_build_verified = run
            .build
            .as_ref()
            .is_some_and(|build| artifact.apk_digests.as_ref() == Some(&build.apk_sha256));
        if run.build.is_some() && artifact.apk_digests.is_some() && !snapshot_build_verified {
            return Err("Installed APK identity changed during diagnosis.".into());
        }
        let path = run.retain_heap(
            &self.root,
            &artifact.path,
            &snapshot.source_digest,
            elapsed(self.started, artifact.dump_started),
            elapsed(self.started, artifact.dump_finished),
            Some(observation(snapshot)),
            snapshot_build_verified,
        )?;
        Ok((run, path))
    }
}

fn observation(snapshot: &aps_memory::MemorySnapshot) -> HeapObservation {
    let activity = &snapshot.findings.activities;
    let mut fields = std::collections::BTreeMap::<(String, String), BTreeSet<u64>>::new();
    let mut coverage = activity.rows.len() as u64 == activity.total;
    for candidate in activity
        .rows
        .iter()
        .filter(|row| row.destroyed_instance_count > 0)
    {
        coverage &= candidate.destroyed_instance_count == 1;
        let Some(edge) = candidate.reference_chain.last() else {
            coverage = false;
            continue;
        };
        let (Some(class), Some(field)) = (&edge.declaring_class_name, &edge.field_name) else {
            coverage = false;
            continue;
        };
        let field = field.strip_prefix("static ").unwrap_or(field);
        if class.len() > 200
            || field.len() > 200
            || class.is_empty()
            || field.is_empty()
            || class.chars().chain(field.chars()).any(char::is_control)
        {
            coverage = false;
            continue;
        }
        fields
            .entry((class.clone(), field.to_owned()))
            .or_default()
            .insert(edge.object_id);
    }
    coverage &= fields.len() <= 200;
    HeapObservation {
        object_count: Some(snapshot.summary.object_count),
        shallow_bytes: Some(snapshot.summary.shallow_size),
        retained_bytes: snapshot.summary.retained_size,
        leak_suspects: Some(snapshot.findings.leak_suspects.total),
        destroyed_activity_count: (activity.rows.len() as u64 == activity.total)
            .then(|| {
                activity.rows.iter().try_fold(0u64, |sum, item| {
                    sum.checked_add(item.destroyed_instance_count)
                })
            })
            .flatten(),
        holding_fields: fields
            .into_iter()
            .take(200)
            .map(
                |((declaring_class, field_name), objects)| HoldingFieldObservation {
                    declaring_class,
                    field_name,
                    candidate_count: objects.len() as u64,
                },
            )
            .collect(),
        holding_fields_complete: coverage,
    }
}

pub(super) fn root() -> Result<PathBuf, String> {
    crate::settings_path()?
        .parent()
        .map(|p| p.join("memory-diagnoses"))
        .ok_or_else(|| "Diagnosis storage is unavailable.".into())
}

fn elapsed(start: Instant, end: Instant) -> u64 {
    end.saturating_duration_since(start)
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

fn same_target(process: &DiagnosisProcess, target: Option<&HeapCaptureTarget>) -> bool {
    target.is_some_and(|target| {
        target.serial == process.serial
            && target.pid == process.pid
            && target.process_name == process.process_name
            && target.package_name == process.package_name
    })
}

fn verify_live_process(
    expected: &DiagnosisProcess,
    observed: &DiagnosisProcess,
) -> Result<(), String> {
    expected.identity()?;
    observed.identity()?;
    if expected != observed {
        return Err("The live recording process exited, rebooted or reused its PID. Start a new live observation before diagnosis.".into());
    }
    Ok(())
}

fn same_live_origin(
    origin: Option<&DiagnosisOrigin>,
    recording_id: &str,
    recording_digest: &str,
    target_index: usize,
) -> bool {
    origin.is_some_and(|origin| {
        origin.recording_id == recording_id
            && origin.recording_digest == recording_digest
            && origin.target_index == target_index
    })
}

fn observation_sample(
    start: Instant,
    outcome: Result<super::live_compare::DiagnosisMeminfo, String>,
) -> DiagnosisSample {
    let mut result = DiagnosisSample {
        start_ms: 0,
        end_ms: 0,
        raw: None,
        pss_kib: None,
        rss_kib: None,
        swap_pss_kib: None,
        breakdown: Default::default(),
        error: None,
    };
    match outcome {
        Ok(sample) => {
            result.raw = Some(sample.raw);
            result.pss_kib = sample.pss;
            result.rss_kib = sample.rss;
            result.swap_pss_kib = sample.swap_pss;
            result.breakdown = sample.breakdown;
        }
        Err(error) => {
            let message = error
                .chars()
                .filter(|c| !c.is_control())
                .take(240)
                .collect::<String>();
            result.error = Some(if message.is_empty() {
                "meminfo failed".into()
            } else {
                message
            });
        }
    }
    result.end_ms = elapsed(start, Instant::now());
    result
}

impl ImportWorkspace {
    pub(in crate::import) fn diagnosis_owns_heap(&self) -> bool {
        self.memory_diagnosis
            .active
            .as_ref()
            .is_some_and(|live| live.capturing)
    }

    pub(super) fn diagnosis_current_id(&self) -> Option<&str> {
        self.memory_diagnosis
            .current
            .as_ref()
            .map(|run| run.id.as_str())
    }

    pub(super) fn diagnosis_matches_live_origin(
        &self,
        recording_id: &str,
        recording_digest: &str,
        target_index: usize,
    ) -> bool {
        let ui = &self.memory_diagnosis;
        if ui.loading
            || ui.reading_heap
            || ui.retest.busy
            || self.busy
            || self.memory_capture.in_progress
        {
            return false;
        }
        let Some(run) = &ui.current else {
            return false;
        };
        if ui
            .active
            .as_ref()
            .is_some_and(|live| live.id != run.id || live.started.is_none())
        {
            return false;
        }
        same_live_origin(
            run.origin.as_ref(),
            recording_id,
            recording_digest,
            target_index,
        )
    }

    pub(super) fn diagnosis_owns_current_snapshot(&self) -> bool {
        let (Some(path), Some(snapshot)) = (&self.path, &self.memory_state.snapshot) else {
            return false;
        };
        self.memory_diagnosis
            .owns_heap(path, &snapshot.source_digest)
    }

    pub(super) fn diagnosis_open_comparison_pair(&self) -> Option<(u64, u64)> {
        let tabs = self.memory_snapshots.iter().filter_map(|tab| {
            let snapshot = tab.state.snapshot.as_ref()?;
            Some((tab.id, tab.path.as_path(), snapshot.source_digest.as_str()))
        });
        let current = self
            .memory_snapshot_id
            .zip(self.path.as_deref())
            .zip(self.memory_state.snapshot.as_ref())
            .map(|((id, path), snapshot)| (id, path, snapshot.source_digest.as_str()));
        self.memory_diagnosis.comparison_pair(tabs.chain(current))
    }

    pub(super) fn completed_retest_run(&self) -> Option<Arc<DiagnosisSession>> {
        let ui = &self.memory_diagnosis;
        if !ui.terminal_saved || ui.active.is_some() || ui.loading || ui.retest.busy {
            return None;
        }
        ui.current
            .as_ref()
            .filter(|run| run.state == DiagnosisState::Completed)
            .cloned()
    }

    pub(super) fn diagnosis_is_active(&self) -> bool {
        self.memory_diagnosis.active.is_some()
    }

    pub(in crate::import::memory) fn diagnosis_handoff_ready(&self) -> bool {
        self.memory_diagnosis.active.is_none()
            && !self.memory_diagnosis.loading
            && !self.memory_diagnosis.reading_heap
            && !self.memory_diagnosis.retest.busy
            && !self.memory_capture.in_progress
            && !self.export_busy
            && !self.busy
    }

    pub(super) fn bitmap_diagnosis_context(
        &self,
    ) -> Option<(DiagnosisProcess, aps_memory::bitmap::BitmapCapturePhase)> {
        let live = self.memory_diagnosis.active.as_ref()?;
        if elapsed(live.started?, Instant::now()) >= MAX_SESSION_MS {
            return None;
        }
        let run = self.memory_diagnosis.current.as_ref()?;
        if live.id != run.id || !same_target(&run.process, self.memory_capture.target()) {
            return None;
        }
        Some((
            run.process.clone(),
            aps_memory::bitmap::BitmapCapturePhase {
                session_id: run.id.clone(),
                stage: run.stage(),
            },
        ))
    }

    pub(super) fn diagnosis_heap_unavailable(&self) -> bool {
        self.memory_diagnosis
            .active
            .as_ref()
            .is_some_and(|live| live.started.is_none() || live.capturing || live.probing)
    }

    pub(in crate::import) fn diagnosis_cancel_heap_task(&mut self, cx: &mut Context<Self>) {
        self.diagnosis_end(DiagnosisState::Cancelled, None, cx);
    }

    pub(super) fn diagnosis_refresh(&mut self, cx: &mut Context<Self>) {
        if self.memory_diagnosis.loading {
            return;
        }
        self.memory_diagnosis.loading = true;
        let task = cx
            .background_executor()
            .spawn(async { DiagnosisSession::list(&root()?) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.memory_diagnosis.loading = false;
                match result {
                    Ok(ids) => this.memory_diagnosis.recent = ids,
                    Err(error) => this.memory_diagnosis.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn diagnosis_start(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.memory_capture.target().cloned() else {
            return;
        };
        let Some(input) = &self.memory_diagnosis.scenario else {
            return;
        };
        let scenario = input.read(cx).value().trim().to_owned();
        self.diagnosis_start_with(target, scenario, None, cx);
    }

    pub(in crate::import::memory) fn diagnosis_start_from_live(
        &mut self,
        origin: DiagnosisOrigin,
        target: HeapCaptureTarget,
        expected: DiagnosisProcess,
        scenario: String,
        cx: &mut Context<Self>,
    ) {
        self.diagnosis_start_with(target, scenario, Some((origin, expected)), cx);
    }

    fn diagnosis_start_with(
        &mut self,
        target: HeapCaptureTarget,
        scenario: String,
        origin: Option<(DiagnosisOrigin, DiagnosisProcess)>,
        cx: &mut Context<Self>,
    ) {
        if self.memory_live_comparison_running() {
            return;
        }
        if !self.diagnosis_handoff_ready() {
            return;
        }
        let scenario = scenario.trim().to_owned();
        if scenario.is_empty() || scenario.len() > 256 {
            return;
        }
        if let Some((origin, expected)) = &origin {
            if let Err(error) = origin
                .validate()
                .and_then(|()| expected.identity().map(|_| ()))
            {
                self.memory_diagnosis.error = Some(error);
                cx.notify();
                return;
            }
            if !same_target(expected, Some(&target)) {
                self.memory_diagnosis.error =
                    Some("Live recording target differs from the requested diagnosis.".into());
                cx.notify();
                return;
            }
            self.memory_capture.bind_diagnosis_target(target.clone());
            self.memory_diagnosis.handoff_scenario = Some(scenario.clone());
            self.memory_set_view_mode(MemoryViewMode::Diagnosis, cx);
        }
        let id = super::super::new_session_id();
        let cancel = CancellationToken::new();
        self.memory_diagnosis.active = Some(Live {
            id: id.clone(),
            started: None,
            cancel: cancel.clone(),
            probing: false,
            capturing: false,
        });
        self.memory_diagnosis.error = None;
        let task = cx.background_executor().spawn({
            let id = id.clone();
            let cancel = cancel.clone();
            let target = target.clone();
            async move {
                let root = root()?;
                let probe = DiagnosisProbe::open(target, &root, &cancel)?;
                if let Some((_, expected)) = &origin {
                    verify_live_process(expected, &probe.process())?;
                }
                let build = probe.apk_digests(&cancel);
                probe.verify(&cancel)?;
                if cancel.is_cancelled() {
                    return Err("Diagnosis cancelled.".into());
                }
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_err(|e| e.to_string())?
                    .as_millis() as u64;
                let mut run =
                    DiagnosisSession::new(id, scenario, probe.process(), INTERVAL_MS, now)?;
                if let Some((origin, _)) = origin {
                    run.set_origin(origin)?;
                }
                let warning = match build {
                    Ok(apk_sha256) => {
                        run.set_build(DiagnosisBuild {
                            apk_sha256,
                            version_code: None,
                            source_snapshot_sha256: None,
                            mapping_sha256: None,
                        })?;
                        None
                    }
                    Err(error) => Some(error),
                };
                // From this instant both captures and markers share one clock.
                let started = Instant::now();
                run.save(&root)?;
                Ok::<_, String>((root, Arc::new(probe), run, started, warning))
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let ready = this
                .update(cx, |this, cx| {
                    if !this.diagnosis_active_id(&id) {
                        return None;
                    }
                    match result {
                        Ok((root, probe, run, started, warning))
                            if same_target(&run.process, this.memory_capture.target()) =>
                        {
                            this.memory_diagnosis.active.as_mut().unwrap().started = Some(started);
                            this.memory_diagnosis
                                .recent
                                .retain(|existing| *existing != id);
                            this.memory_diagnosis.recent.insert(0, id.clone());
                            this.memory_diagnosis.current = Some(Arc::new(run));
                            this.memory_diagnosis.terminal_saved = false;
                            this.memory_diagnosis.error = warning;
                            cx.notify();
                            Some((root, probe, started))
                        }
                        Ok(_) => {
                            this.memory_diagnosis.active = None;
                            this.memory_capture.release_diagnosis_target();
                            this.memory_diagnosis.error =
                                Some("Selected process changed before recording.".into());
                            cx.notify();
                            None
                        }
                        Err(error) => {
                            this.memory_diagnosis.active = None;
                            this.memory_capture.release_diagnosis_target();
                            this.memory_diagnosis.error = Some(error);
                            cx.notify();
                            None
                        }
                    }
                })
                .ok()
                .flatten();
            let Some((root, probe, started)) = ready else {
                return;
            };
            loop {
                if cancel.is_cancelled() {
                    break;
                }
                let should_probe = this
                    .update(cx, |this, cx| {
                        if !this.diagnosis_active_id(&id) {
                            return None;
                        }
                        if elapsed(started, Instant::now()) >= MAX_SESSION_MS {
                            if this.memory_diagnosis.active.as_ref().unwrap().capturing {
                                return Some(false);
                            }
                            this.diagnosis_end(
                                DiagnosisState::Partial,
                                Some("Diagnosis time budget reached.".into()),
                                cx,
                            );
                            return None;
                        }
                        let live = this.memory_diagnosis.active.as_mut().unwrap();
                        // A Bitmap dump also stops the app to capture an HPROF.
                        // Do not schedule a competing diagnostic device probe.
                        if live.capturing || this.memory_capture.in_progress {
                            return Some(false);
                        }
                        live.probing = true;
                        Some(true)
                    })
                    .ok()
                    .flatten();
                match should_probe {
                    None => break,
                    Some(false) => {}
                    Some(true) => {
                        let task = cx.background_executor().spawn({
                            let cancel = cancel.clone();
                            let probe = probe.clone();
                            async move {
                                let start_ms = elapsed(started, Instant::now());
                                probe.sample(&cancel).map(|outcome| {
                                    let mut row = observation_sample(started, outcome);
                                    row.start_ms = start_ms;
                                    row
                                })
                            }
                        });
                        let result = task.await;
                        let keep = this
                            .update(cx, |this, cx| {
                                if !this.diagnosis_active_id(&id) {
                                    return false;
                                }
                                this.memory_diagnosis.active.as_mut().unwrap().probing = false;
                                let record = match result {
                                    Ok(row) => Arc::make_mut(
                                        this.memory_diagnosis.current.as_mut().unwrap(),
                                    )
                                    .record_sample(row),
                                    Err(error) => Err(error),
                                };
                                if let Err(error) = record {
                                    this.diagnosis_end(DiagnosisState::Partial, Some(error), cx);
                                    return false;
                                }
                                cx.notify();
                                true
                            })
                            .unwrap_or(false);
                        if !keep {
                            break;
                        }
                    }
                }
                // No simultaneous writes of the same revision. Phase and heap
                // commits may race this checkpoint, but stale revisions cannot replace newer ones.
                let checkpoint = this
                    .update(cx, |this, _| {
                        let run = this.memory_diagnosis.current.as_ref()?;
                        (this.diagnosis_active_id(&id)
                            && run.samples.len() % 5 == 0
                            && !this.memory_diagnosis.active.as_ref()?.capturing)
                            .then(|| run.clone())
                    })
                    .ok()
                    .flatten();
                if let Some(run) = checkpoint {
                    let root = root.clone();
                    let result = cx
                        .background_executor()
                        .spawn(async move { run.save(&root) })
                        .await;
                    if let Err(error) = result {
                        let _ = this.update(cx, |this, cx| {
                            if this.diagnosis_active_id(&id) {
                                this.memory_diagnosis.error = Some(error);
                                cx.notify();
                            }
                        });
                    }
                }
                cx.background_executor()
                    .timer(Duration::from_millis(INTERVAL_MS))
                    .await;
            }
        })
        .detach();
        cx.notify();
    }

    fn diagnosis_active_id(&self, id: &str) -> bool {
        self.memory_diagnosis
            .active
            .as_ref()
            .is_some_and(|live| live.id == id)
    }

    pub(super) fn diagnosis_selected_target_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(live) = &self.memory_diagnosis.active
            && live.started.is_some()
            && self
                .memory_diagnosis
                .current
                .as_ref()
                .is_some_and(|run| !same_target(&run.process, self.memory_capture.target()))
        {
            self.diagnosis_end(
                DiagnosisState::Partial,
                Some("Selected process changed; this run has ended.".into()),
                cx,
            );
        }
    }

    fn diagnosis_mark(&mut self, stage: DiagnosisStage, cx: &mut Context<Self>) {
        let Some(live) = &self.memory_diagnosis.active else {
            return;
        };
        let Some(started) = live.started else {
            return;
        };
        if live.capturing {
            return;
        }
        let Some(run) = self.memory_diagnosis.current.as_mut() else {
            return;
        };
        let at = elapsed(started, Instant::now()).max(run.last_ms().saturating_add(1));
        if let Err(error) = Arc::make_mut(run).mark_stage(stage, at) {
            self.memory_diagnosis.error = Some(error);
        } else {
            self.diagnosis_save(cx);
        }
        cx.notify();
    }

    fn diagnosis_end(
        &mut self,
        desired: DiagnosisState,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(live) = self.memory_diagnosis.active.take() else {
            return;
        };
        // The capture callback owns a possible in-flight archive commit.
        // Do not race a terminal manifest write against that transaction.
        if live.capturing {
            self.memory_diagnosis.active = Some(live);
            self.memory_diagnosis.pending_end = Some((desired, error));
            self.cancel.cancel();
            cx.notify();
            return;
        }
        self.memory_capture.release_diagnosis_target();
        self.memory_diagnosis.error = error;
        if let Some(started) = live.started
            && let Some(run) = self.memory_diagnosis.current.as_mut()
        {
            let run = Arc::make_mut(run);
            let state = if desired == DiagnosisState::Completed
                && run.stage() != DiagnosisStage::Cooldown
            {
                DiagnosisState::Partial
            } else {
                desired
            };
            let at = elapsed(started, Instant::now())
                .min(MAX_SESSION_MS)
                .max(run.last_ms());
            match run.finish(state, at) {
                Ok(()) => self.diagnosis_save(cx),
                Err(error) => self.memory_diagnosis.error = Some(error),
            }
        }
        cx.notify();
    }

    fn diagnosis_save(&mut self, cx: &mut Context<Self>) {
        let Some(run) = self.memory_diagnosis.current.clone() else {
            return;
        };
        let id = run.id.clone();
        let terminal = (run.state != DiagnosisState::Recording).then(|| Arc::clone(&run));
        let task = cx
            .background_executor()
            .spawn(async move { run.save(&root()?) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            if result.is_ok() && terminal.is_none() {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.memory_diagnosis;
                let Some(current) = ui.current.as_ref().filter(|r| r.id == id) else {
                    return;
                };
                match result {
                    Ok(()) if terminal.as_ref().is_some_and(|r| Arc::ptr_eq(current, r)) => {
                        ui.terminal_saved = true;
                        cx.notify();
                    }
                    Err(error) if terminal.is_some() || !ui.terminal_saved => {
                        ui.error = Some(error);
                        cx.notify();
                    }
                    _ => {}
                }
            });
        })
        .detach();
    }

    pub(super) fn diagnosis_begin_heap(&mut self) -> Result<Option<DiagnosisCapture>, String> {
        let Some(live) = self.memory_diagnosis.active.as_mut() else {
            return Ok(None);
        };
        let (Some(started), Some(run)) = (live.started, self.memory_diagnosis.current.clone())
        else {
            return Err("Wait for the diagnostic process to be verified.".into());
        };
        if live.probing || live.capturing || elapsed(started, Instant::now()) >= MAX_SESSION_MS {
            return Err(
                "Wait for the diagnostic sample to complete before capturing a heap.".into(),
            );
        }
        if !same_target(&run.process, self.memory_capture.target()) {
            return Err("The selected process no longer matches this diagnostic run.".into());
        }
        let root = root()?;
        live.capturing = true;
        Ok(Some(DiagnosisCapture { run, started, root }))
    }

    fn diagnosis_heap_cancelled(&mut self) {
        if let Some(live) = self.memory_diagnosis.active.as_mut() {
            live.capturing = false;
        }
    }

    pub(super) fn diagnosis_heap_result(
        &mut self,
        result: Option<(DiagnosisSession, PathBuf)>,
        cx: &mut Context<Self>,
    ) {
        self.diagnosis_heap_cancelled();
        if let Some((run, path)) = result
            && self.diagnosis_active_id(&run.id)
        {
            if let Some(heap) = run.heaps.last() {
                self.memory_diagnosis.register_heap(&run, heap, path);
            }
            self.memory_diagnosis.current = Some(Arc::new(run));
        }
        if let Some((state, error)) = self.memory_diagnosis.pending_end.take() {
            self.diagnosis_end(state, error, cx);
        }
        cx.notify();
    }

    pub(crate) fn verified_memory_snapshot(&self) -> Option<(SourceDigest, Option<SourceDigest>)> {
        let snapshot = self.memory_state.snapshot.as_ref()?;
        let source = SourceDigest::from_hex(&snapshot.source_digest).ok()?;
        let mapping = snapshot
            .mapping_digest
            .as_deref()
            .map(SourceDigest::from_hex)
            .transpose()
            .ok()?;
        let binding = self.memory_diagnosis.sources.get(self.path.as_ref()?)?;
        (binding.hprof == snapshot.source_digest).then_some((source, mapping))
    }

    pub(crate) fn diagnosis_field_request(
        &self,
        class: &str,
        field: &str,
    ) -> Option<OpenVerifiedMemoryField> {
        let detail = self.memory_state.detail.as_ref()?;
        let edge = detail.reference_chain.last()?;
        if self.memory_state.detail_loading
            || self.memory_state.selected_object != Some(detail.object_id)
            || edge.object_id != detail.object_id
            || edge.declaring_class_name.as_deref() != Some(class)
            || !edge
                .field_name
                .as_deref()
                .is_some_and(|name| name.strip_prefix("static ").unwrap_or(name) == field)
        {
            return None;
        }
        let (snapshot_digest, mapping_digest) = self.verified_memory_snapshot()?;
        let binding = self.memory_diagnosis.sources.get(self.path.as_ref()?)?;
        let apk_digests = binding
            .apk
            .iter()
            .map(|hash| SourceDigest::from_hex(hash))
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        Some(OpenVerifiedMemoryField {
            package_name: binding.package.clone(),
            apk_digests,
            snapshot_digest,
            mapping_digest,
            declaring_class: class.to_owned(),
            field_name: field.to_owned(),
        })
    }
}

impl ImportWorkspace {
    fn diagnosis_open(&mut self, id: String, cx: &mut Context<Self>) {
        if self.memory_diagnosis.active.is_some()
            || self.memory_diagnosis.loading
            || self.memory_diagnosis.retest.busy
        {
            return;
        }
        self.memory_diagnosis.loading = true;
        let task = cx.background_executor().spawn(async move {
            let root = root()?;
            let run = DiagnosisSession::load(&root, &id)?;
            let retest = super::retest::load_round(&root, &id);
            Ok::<_, String>((run, retest))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.memory_diagnosis.loading = false;
                match result {
                    Ok((run, retest)) => {
                        this.memory_diagnosis.retest.saved = retest
                            .as_ref()
                            .ok()
                            .cloned()
                            .map(|saved| (run.id.clone(), saved));
                        this.memory_diagnosis.current = Some(Arc::new(run));
                        this.memory_diagnosis.terminal_saved = true;
                        this.memory_diagnosis.error = retest.err();
                    }
                    Err(error) => this.memory_diagnosis.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn diagnosis_open_heap(&mut self, heap: DiagnosisHeap, cx: &mut Context<Self>) {
        if self.memory_diagnosis.reading_heap || self.busy {
            return;
        }
        let Some(run) = self.memory_diagnosis.current.clone() else {
            return;
        };
        self.memory_diagnosis.reading_heap = true;
        let task = cx.background_executor().spawn({
            let run = run.clone();
            let heap = heap.clone();
            async move { run.open_heap(&root()?, &heap) }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.memory_diagnosis.reading_heap = false;
                if this
                    .memory_diagnosis
                    .current
                    .as_ref()
                    .is_none_or(|r| r.id != run.id)
                {
                    return;
                }
                match result {
                    Ok(path) => {
                        this.memory_diagnosis
                            .register_heap(&run, &heap, path.clone());
                        if this.path.as_ref() == Some(&path) {
                            this.memory_set_view_mode(MemoryViewMode::Classes, cx);
                        } else if let Some(tab) = this
                            .memory_snapshots
                            .iter()
                            .find(|tab| tab.path == path)
                            .map(|tab| tab.id)
                        {
                            this.select_memory_snapshot(tab, cx);
                            this.memory_set_view_mode(MemoryViewMode::Classes, cx);
                        } else if this.open_home_artifact(path, cx) {
                            this.memory_set_view_mode(MemoryViewMode::Classes, cx);
                        } else {
                            this.memory_diagnosis.error = Some(snapshots_notice(this.language));
                        }
                    }
                    Err(error) => this.memory_diagnosis.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn diagnosis_usage_actions_ready(&self) -> bool {
        !self.memory_diagnosis.reading_heap && !self.memory_diagnosis.loading
    }

    pub(super) fn diagnosis_impact_busy(&self) -> bool {
        self.memory_diagnosis.impact.is_busy()
    }

    pub(super) fn diagnosis_select_usage_category(
        &mut self,
        category: aps_memory::diagnosis::usage::MemoryCategory,
        cx: &mut Context<Self>,
    ) {
        self.memory_diagnosis.usage_category = Some(category);
        cx.notify();
    }

    fn diagnosis_assign(&mut self, id: String, before: bool, cx: &mut Context<Self>) {
        let ui = &mut self.memory_diagnosis;
        if ui.loading || ui.retest.busy || ui.active.is_some() {
            return;
        }
        let (side, other) = if before {
            (&mut ui.before, &mut ui.after)
        } else {
            (&mut ui.after, &mut ui.before)
        };
        if !side.remove(&id) && side.len() < 32 {
            other.remove(&id);
            side.insert(id);
        }
        ui.comparison = None;
        ui.retest.comparison = None;
        cx.notify();
    }

    fn diagnosis_compare(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.memory_diagnosis;
        if ui.loading
            || ui.active.is_some()
            || ui.retest.busy
            || ui.before.is_empty()
            || ui.after.is_empty()
        {
            return;
        }
        let before = ui.before.iter().cloned().collect::<Vec<_>>();
        let after = ui.after.iter().cloned().collect::<Vec<_>>();
        ui.loading = true;
        ui.comparison = None;
        ui.retest.comparison = None;
        let issue = ui.retest.issue();
        let task = cx.background_executor().spawn(async move {
            super::retest::compare_selected(&root()?, &before, &after, issue)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.memory_diagnosis;
                ui.loading = false;
                match result {
                    Ok((report, rejected)) => {
                        ui.error = None;
                        ui.comparison = Some(report.diagnosis.clone());
                        ui.retest.comparison = Some(report);
                        ui.retest.ignored_attachments = rejected;
                    }
                    Err(error) => ui.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_memory_diagnosis(
        &mut self,
        window: &mut Window,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lang = self.language;
        let l = |en: &'static str, zh: &'static str| bilingual(lang, en, zh);
        let input = self
            .memory_diagnosis
            .scenario
            .get_or_insert_with(|| {
                cx.new(|cx| {
                    InputState::new(window, cx).placeholder(l(
                        "Scenario / steps (same wording for repeats)",
                        "场景和操作步骤（复测使用同样的描述）",
                    ))
                })
            })
            .clone();
        if let Some(scenario) = self.memory_diagnosis.handoff_scenario.take() {
            input.update(cx, |input, cx| input.set_value(scenario, window, cx));
        }
        let ui = &self.memory_diagnosis;
        let live = ui.active.as_ref();
        let running = live.and_then(|live| live.started).is_some();
        let dumping = live.is_some_and(|live| live.capturing);
        let ready =
            live.is_none() && !ui.loading && !ui.reading_heap && !ui.retest.busy && !self.busy;
        let compare_active = self.memory_live_comparison_running();
        let target = self.memory_capture.target();
        let actions = div()
            .flex()
            .gap_2()
            .flex_wrap()
            .items_center()
            .child(div().w(px(340.)).child(Input::new(&input).disabled(!ready)))
            .child(
                toolbar_button(
                    "memory-diagnosis-start",
                    l("Start recording", "开始记录"),
                    ready && target.is_some() && !compare_active,
                    false,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| this.diagnosis_start(cx))),
            )
            .child(
                toolbar_button(
                    "memory-diagnosis-stop",
                    l("Stop & save", "停止并保存"),
                    running && !dumping,
                    false,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.diagnosis_end(DiagnosisState::Completed, None, cx)
                })),
            )
            .child(
                toolbar_button(
                    "memory-diagnosis-cancel",
                    l("Cancel", "取消"),
                    live.is_some(),
                    false,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.diagnosis_end(DiagnosisState::Cancelled, None, cx)
                })),
            );
        let target = target
            .map(|t| format!("{} · PID {} · {}", t.process_name, t.pid, t.serial))
            .unwrap_or_else(|| {
                l(
                    "Choose one online device and running app in the toolbar.",
                    "请在顶部选择一台在线设备和运行中的应用进程。",
                )
                .into()
            });
        let mut page = studio::page_fill(colors).id("memory-diagnosis-page")
            .overflow_y_scrollbar()
            .child(studio::supporting(target, colors))
            .child(studio::supporting(l("Record baseline → reproduction → cooldown. Heap capture is manual and can disturb the app. Saved artifacts stay on this machine.",
                "按基线 → 复现 → 退出冷却记录。堆转储需手动触发，可能影响应用。会话证据仅保存在本机。"), colors))
            .child(actions);
        if live.is_some() && !running {
            page = page.child(studio::supporting(
                l(
                    "Checking process and installed APKs…",
                    "正在检查进程及设备已安装 APK…",
                ),
                colors,
            ));
        }
        if compare_active {
            page = page.child(studio::supporting(
                l(
                    "Stop Live Compare before starting a diagnosis.",
                    "请先停止实时对比，再开始诊断会话。",
                ),
                colors,
            ));
        }
        if let Some(error) = &ui.error {
            page = page.child(studio::supporting(error.clone(), colors));
        }
        if let Some(origin) = ui.current.as_ref().and_then(|run| run.origin.as_ref()) {
            page = page.child(studio::supporting(
                format!(
                    "{} {} · {} · {}–{} ms · {}",
                    l("Linked live recording:", "关联实时记录："),
                    origin.recording_id,
                    origin.recording_digest,
                    origin.source_start_ms,
                    origin.source_end_ms,
                    l(
                        "New diagnosis baseline; live samples are not imported.",
                        "使用新诊断基线，不导入旧实时样本。"
                    ),
                ),
                colors,
            ));
        }
        if let Some(run) = &ui.current {
            page = page.child(self.render_diagnosis_run(run, colors, cx));
        }
        let mut recent_buttons = diagnosis_button_row().child(
            toolbar_button(
                "memory-diagnosis-refresh",
                l("Refresh", "刷新"),
                ready,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.diagnosis_refresh(cx))),
        );
        for id in &ui.recent {
            let open = id.clone();
            recent_buttons = recent_buttons.child(
                toolbar_button(
                    SharedString::from(format!("memory-diagnosis-open-{id}")),
                    id.clone(),
                    ready,
                    ui.current.as_ref().is_some_and(|run| run.id == *id),
                    colors,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.diagnosis_open(open.clone(), cx))),
            );
        }
        page = page.child(
            studio::card(colors)
                .child(studio::section_title(
                    l("Saved diagnoses", "已保存诊断"),
                    colors,
                ))
                .child(recent_buttons),
        );
        let mut comparison = studio::card(colors)
            .child(studio::section_title(l("Independent before/after runs", "优化前后独立复测"), colors))
            .child(studio::supporting(l("Re-run the same scene in a new app process each round. Open each completed session and assign its side.",
                "每轮使用新进程重复相同场景。打开已完成会话并选择归为优化前或优化后。"), colors))
            .child(studio::supporting(format!("{} {} · {} {}", l("Before:", "优化前："), ui.before.len(), l("After:", "优化后："), ui.after.len()), colors));
        if let Some(run) = ui
            .current
            .as_ref()
            .filter(|r| r.state == DiagnosisState::Completed)
        {
            let id = run.id.clone();
            let after_id = id.clone();
            comparison = comparison.child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        toolbar_button(
                            "memory-diagnosis-as-before",
                            l("Use as before", "归为优化前"),
                            ready,
                            ui.before.contains(&id),
                            colors,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.diagnosis_assign(id.clone(), true, cx)
                        })),
                    )
                    .child(
                        toolbar_button(
                            "memory-diagnosis-as-after",
                            l("Use as after", "归为优化后"),
                            ready,
                            ui.after.contains(&after_id),
                            colors,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.diagnosis_assign(after_id.clone(), false, cx)
                        })),
                    ),
            );
        }
        let retest_run = self.completed_retest_run();
        comparison =
            comparison.child(self.render_retest_setup(retest_run.as_ref(), ready, colors, cx));
        comparison = comparison.child(
            toolbar_button(
                "memory-diagnosis-compare",
                l("Compare runs", "比较复测结果"),
                ready && !ui.before.is_empty() && !ui.after.is_empty(),
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.diagnosis_compare(cx))),
        );
        if let Some(report) = &ui.retest.comparison {
            comparison = comparison.child(super::retest::render_comparison(
                report,
                ui.retest.ignored_attachments,
                lang,
                colors,
            ));
        }
        if let Some(result) = &ui.comparison {
            comparison = comparison
                .child(render_comparison(result, lang, colors))
                .child(super::usage::render_usage_comparison(result, lang, colors));
        }
        if let Ok(Some(evidence)) = ui.automation_evidence()
            && let Some(id) = evidence["evidenceId"].as_str()
        {
            comparison = comparison.child(studio::supporting(
                format!("{} · {id}", l("AI evidence", "AI 证据")),
                colors,
            ));
        }
        page.child(comparison)
            .child(self.render_memory_impact(window, colors, cx))
            .into_any_element()
    }

    fn render_diagnosis_run(
        &self,
        run: &DiagnosisSession,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = self.language;
        let l = |en: &'static str, zh: &'static str| bilingual(lang, en, zh);
        let live = self
            .memory_diagnosis
            .active
            .as_ref()
            .filter(|live| live.started.is_some());
        let active = live.is_some();
        let capturing = live.is_some_and(|live| live.capturing);
        let can_capture = active
            && !live.unwrap().probing
            && !capturing
            && self.memory_capture_block_reason().is_none();
        let mut pane = studio::card(colors)
            .child(studio::section_title(run.scenario.clone(), colors))
            .child(studio::supporting(format!("{} · PID {} · {}", run.process.process_name, run.process.pid, state_label(lang, run.state)), colors))
            .child(studio::supporting(if run.build.is_some() {
                l("Installed APK digests observed. Source still requires a matching build receipt.", "已观测设备 APK 摘要；精确源码仍需匹配的构建回执。")
            } else {
                l("Installed APKs could not be verified. Exact source links are unavailable.", "无法验证设备 APK，精确源码跳转不可用。")
            }, colors))
            .child(div().flex().gap_2().flex_wrap()
                .child(toolbar_button("memory-diagnosis-reproduce", l("Mark reproduction", "标记复现"), active && !capturing && run.stage()==DiagnosisStage::Baseline, false, colors)
                    .on_click(cx.listener(|this, _, _, cx| this.diagnosis_mark(DiagnosisStage::Reproduce, cx))))
                .child(toolbar_button("memory-diagnosis-cooldown", l("Mark cooldown", "标记退出冷却"), active && !capturing && run.stage()==DiagnosisStage::Reproduce, false, colors)
                    .on_click(cx.listener(|this, _, _, cx| this.diagnosis_mark(DiagnosisStage::Cooldown, cx))))
                .child(toolbar_button("memory-diagnosis-heap", l("Capture heap at this stage", "抓取当前阶段堆"), can_capture, false, colors)
                    .on_click(cx.listener(|this, _, _, cx| this.capture_memory_heap(cx)))));
        for marker in &run.markers {
            pane = pane.child(studio::supporting(
                format!(
                    "{:.2}s · {}",
                    marker.at_ms as f64 / 1000.0,
                    stage_label(lang, marker.stage)
                ),
                colors,
            ));
        }
        if !run.samples.is_empty() {
            pane = pane
                .child(render_trend(run, lang, colors))
                .child(self.render_classified_usage(
                    run,
                    self.memory_diagnosis.usage_category,
                    colors,
                    cx,
                ));
        }
        pane = pane.child(studio::section_title(
            l("Archived HPROF snapshots", "已归档 HPROF 快照"),
            colors,
        ));
        let mut heap_buttons = diagnosis_button_row();
        for (i, heap) in run.heaps.iter().enumerate() {
            let opened = heap.clone();
            let caption = format!(
                "{} · {:.2}–{:.2}s · {} MiB · {}",
                stage_label(lang, heap.stage),
                heap.start_ms as f64 / 1000.0,
                heap.end_ms as f64 / 1000.0,
                heap.size_bytes / (1024 * 1024),
                &heap.sha256[..12]
            );
            heap_buttons = heap_buttons.child(
                toolbar_button(
                    ("memory-diagnosis-open-heap", i),
                    caption,
                    !self.busy && !self.memory_diagnosis.reading_heap,
                    false,
                    colors,
                )
                .on_click(
                    cx.listener(move |this, _, _, cx| this.diagnosis_open_heap(opened.clone(), cx)),
                ),
            );
        }
        pane.child(heap_buttons)
    }
}

fn diagnosis_button_row() -> Div {
    div().w_full().flex().flex_wrap().items_center().gap_2()
}

fn snapshots_notice(lang: Language) -> String {
    super::super::snapshots::memory_tab_limit_message(lang).render(lang)
}
fn bilingual(lang: Language, en: &'static str, zh: &'static str) -> &'static str {
    if lang.resolved() == Language::SimplifiedChinese {
        zh
    } else {
        en
    }
}
fn stage_label(lang: Language, stage: DiagnosisStage) -> &'static str {
    let (en, zh) = match stage {
        DiagnosisStage::Baseline => ("Baseline", "基线"),
        DiagnosisStage::Reproduce => ("Reproduction", "复现"),
        DiagnosisStage::Cooldown => ("Exit / cooldown", "退出冷却"),
    };
    bilingual(lang, en, zh)
}
fn state_label(lang: Language, state: DiagnosisState) -> &'static str {
    let (en, zh) = match state {
        DiagnosisState::Recording => ("Recording", "记录中"),
        DiagnosisState::Completed => ("Completed", "已完成"),
        DiagnosisState::Partial => ("Partial", "部分完成"),
        DiagnosisState::Cancelled => ("Cancelled", "已取消"),
        DiagnosisState::Interrupted => ("Interrupted", "已中断"),
    };
    bilingual(lang, en, zh)
}

fn render_trend(run: &DiagnosisSession, lang: Language, colors: &StudioColors) -> Div {
    let mut body = div().flex().flex_col().gap_1().child(studio::section_title(
        bilingual(lang, "Memory trend (KiB)", "内存趋势（KiB）"),
        colors,
    ));
    for (label, values) in [
        (
            "PSS",
            run.samples.iter().map(|s| s.pss_kib).collect::<Vec<_>>(),
        ),
        (
            "RSS",
            run.samples.iter().map(|s| s.rss_kib).collect::<Vec<_>>(),
        ),
        (
            "Swap PSS",
            run.samples
                .iter()
                .map(|s| s.swap_pss_kib)
                .collect::<Vec<_>>(),
        ),
    ] {
        let max = values.iter().flatten().copied().max().unwrap_or(1).max(1);
        let points: Vec<_> = run
            .samples
            .iter()
            .zip(values)
            .map(|(row, value)| (row.end_ms, value))
            .collect();
        let end = run.last_ms().max(1);
        let stage_positions: Vec<_> = run.markers.iter().skip(1).map(|mark| mark.at_ms).collect();
        let dump_windows: Vec<_> = run
            .heaps
            .iter()
            .map(|heap| (heap.start_ms, heap.end_ms))
            .collect();
        let max_gap = run.sample_interval_ms.saturating_mul(3);
        let color = colors.accent;
        let border = colors.border;
        let valid = points.iter().filter(|(_, value)| value.is_some()).count();
        body = body.child(studio::supporting(
            format!(
                "{label} · 0–{max} KiB · {valid}/{} · 0–{:.1}s",
                points.len(),
                end as f64 / 1000.
            ),
            colors,
        ));
        if valid == 0 {
            continue;
        }
        body = body.child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let at = |ms: u64, value: u64| {
                        point(
                            bounds.origin.x + bounds.size.width * (ms as f64 / end as f64) as f32,
                            bounds.origin.y
                                + bounds.size.height * (1.0 - (value as f64 / max as f64) as f32),
                        )
                    };
                    window.paint_quad(fill(bounds, border.alpha(0.15)));
                    for &ms in &stage_positions {
                        let x = at(ms, max).x;
                        window.paint_quad(fill(
                            Bounds::new(
                                point(x, bounds.origin.y),
                                size(px(1.), bounds.size.height),
                            ),
                            border,
                        ));
                    }
                    for pair in points.windows(2) {
                        let [(a, Some(av)), (b, Some(bv))] = pair else {
                            continue;
                        };
                        if b.saturating_sub(*a) > max_gap
                            || dump_windows
                                .iter()
                                .any(|&(start, end)| start < *b && *a < end)
                        {
                            continue;
                        }
                        let mut path = PathBuilder::stroke(px(1.));
                        path.move_to(at(*a, *av));
                        path.line_to(at(*b, *bv));
                        if let Ok(path) = path.build() {
                            window.paint_path(path, color);
                        }
                    }
                    if valid == 1
                        && let Some((ms, Some(value))) =
                            points.iter().find(|(_, value)| value.is_some())
                    {
                        let p = at(*ms, *value);
                        window.paint_quad(fill(Bounds::new(p, size(px(2.), px(2.))), color));
                    }
                },
            )
            .w_full()
            .h(px(55.)),
        );
    }
    body
}

fn render_comparison(result: &DiagnosisComparison, lang: Language, colors: &StudioColors) -> Div {
    let l = |en: &'static str, zh: &'static str| bilingual(lang, en, zh);
    let mut body = div().flex().flex_col().gap_1()
        .child(studio::supporting(format!("{} {} → {}",
            l("Independent runs:", "独立轮次："), result.before_rounds, result.after_rounds), colors))
        .child(studio::supporting(l("Each value is a median of cooldown minus baseline, with the observed range. This is not a leak verdict.",
            "每项是「退出冷却 − 基线」的轮次中位数，附观测范围，不自动判定泄漏已修复。"), colors));
    if !(result.builds_observed && result.before_rounds >= 3 && result.after_rounds >= 3) {
        body = body.child(studio::supporting(l("Exploratory result: APK evidence or independent rounds are insufficient for a strong comparison.",
            "仅供探索：缺少 APK 证据或独立轮次不足，不能据此作强结论。"), colors));
    }
    for (label, unit, value) in [
        ("PSS", "KiB", result.pss_kib.as_ref()),
        ("RSS", "KiB", result.rss_kib.as_ref()),
        (
            l("Heap objects", "堆对象数"),
            "",
            result.object_count.as_ref(),
        ),
        (
            l("Shallow heap", "浅大小"),
            "B",
            result.shallow_bytes.as_ref(),
        ),
        (
            l("Retained heap", "保留大小"),
            "B",
            result.retained_bytes.as_ref(),
        ),
        (
            l("Leak candidates", "泄漏候选数"),
            "",
            result.leak_suspects.as_ref(),
        ),
        (
            l("Destroyed Activities", "已销毁 Activity"),
            "",
            result.destroyed_activity_count.as_ref(),
        ),
    ] {
        let text = value.map_or_else(
            || l("Unavailable", "不可用").into(),
            |m| metric_row(unit, m),
        );
        body = body.child(studio::supporting(format!("{label}: {text}"), colors));
    }
    if !result.holding_fields.is_empty() {
        body = body.child(studio::supporting(l(
            "Representative holding fields in cooldown candidates (reported/eligible runs). Not reported does not prove absence.",
            "退出冷却候选中的代表持有字段（报告轮次 / 可比较轮次）。未报告不等于不存在。",
        ), colors));
        for field in &result.holding_fields {
            body = body.child(studio::supporting(
                format!(
                    "{}.{}: {}/{} → {}/{}",
                    field.declaring_class,
                    field.field_name,
                    field.before_observed_runs,
                    field.before_eligible_runs,
                    field.after_observed_runs,
                    field.after_eligible_runs
                ),
                colors,
            ));
        }
        if result.holding_fields_truncated {
            body = body.child(studio::supporting(
                l("Additional holding fields omitted.", "其余持有字段已省略。"),
                colors,
            ));
        }
    }
    body
}

fn metric_row(unit: &str, m: &MetricComparison) -> String {
    format!(
        "{:+} [{:+}, {:+}] (n={}) → {:+} [{:+}, {:+}] (n={}) {unit}",
        m.before_median,
        m.before_min,
        m.before_max,
        m.before_samples,
        m.after_median,
        m.after_min,
        m.after_max,
        m.after_samples
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn investigation_ui() -> (DiagnosisUi, Vec<PathBuf>) {
        let mut run = DiagnosisSession::new(
            "investigation".into(),
            "test scenario".into(),
            DiagnosisProcess {
                serial: "device".into(),
                pid: 42,
                process_name: "com.example".into(),
                package_name: "com.example".into(),
                boot_id: "boot".into(),
                start_ticks: 1,
            },
            INTERVAL_MS,
            1,
        )
        .unwrap();
        for (index, stage) in [
            DiagnosisStage::Baseline,
            DiagnosisStage::Baseline,
            DiagnosisStage::Reproduce,
            DiagnosisStage::Cooldown,
        ]
        .into_iter()
        .enumerate()
        {
            run.heaps.push(DiagnosisHeap {
                sha256: format!("{index:064x}"),
                size_bytes: 1,
                start_ms: index as u64 * 100,
                end_ms: index as u64 * 100 + 1,
                stage,
                observation: None,
                build_verified: false,
            });
        }
        let paths: Vec<_> = run
            .heaps
            .iter()
            .map(|heap| PathBuf::from(format!("verified/{}.hprof", heap.sha256)))
            .collect();
        let mut ui = DiagnosisUi::default();
        for (heap, path) in run.heaps.iter().zip(&paths) {
            ui.register_heap(&run, heap, path.clone());
        }
        ui.current = Some(Arc::new(run));
        (ui, paths)
    }

    #[::core::prelude::v1::test]
    fn verified_diagnosis_heap_without_build_allows_investigation_not_source_jumps() {
        let (mut ui, paths) = investigation_ui();
        let run = ui.current.as_ref().unwrap().clone();
        let digest = &run.heaps[0].sha256;
        assert!(run.build.is_none());
        assert!(ui.owns_heap(&paths[0], digest));
        assert!(ui.sources.is_empty());
        assert!(!ui.owns_heap(Path::new("unverified/import.hprof"), digest));
        assert!(!ui.owns_heap(&paths[0], &run.heaps[1].sha256));
        ui.verified_heaps.remove(&paths[0]);
        assert!(!ui.owns_heap(&paths[0], digest));
    }

    #[::core::prelude::v1::test]
    fn diagnosis_comparison_uses_latest_baseline_to_cooldown_not_tab_open_order() {
        let (ui, paths) = investigation_ui();
        let heaps = &ui.current.as_ref().unwrap().heaps;
        let tabs = [
            (1, paths[3].as_path(), heaps[3].sha256.as_str()),
            (2, paths[2].as_path(), heaps[2].sha256.as_str()),
            (3, paths[1].as_path(), heaps[1].sha256.as_str()),
        ];
        assert_eq!(ui.comparison_pair(tabs), Some((3, 1)));
        // An earlier baseline or reproduction heap is not a silent substitute
        // for the last-per-stage pair used by the formal retest comparison.
        assert_eq!(
            ui.comparison_pair([
                tabs[0],
                tabs[1],
                (4, paths[0].as_path(), heaps[0].sha256.as_str()),
            ]),
            None
        );
        assert_eq!(ui.comparison_pair([tabs[1], tabs[2]]), None);
        assert_eq!(
            ui.comparison_pair([
                tabs[2],
                (
                    1,
                    Path::new("unverified/cooldown.hprof"),
                    heaps[3].sha256.as_str()
                ),
            ]),
            None
        );
    }

    #[::core::prelude::v1::test]
    fn verified_heap_routes_reject_a_different_active_diagnosis() {
        let (mut ui, paths) = investigation_ui();
        let run = ui.current.as_ref().unwrap().clone();
        ui.active = Some(Live {
            id: "different-run".into(),
            started: Some(Instant::now()),
            cancel: CancellationToken::new(),
            probing: false,
            capturing: false,
        });
        assert!(!ui.owns_heap(&paths[1], &run.heaps[1].sha256));
        assert_eq!(
            ui.comparison_pair([
                (1, paths[1].as_path(), run.heaps[1].sha256.as_str()),
                (2, paths[3].as_path(), run.heaps[3].sha256.as_str()),
            ]),
            None
        );
    }

    #[::core::prelude::v1::test]
    fn live_handoff_requires_the_exact_frozen_process_not_just_a_pid_or_name() {
        let expected = DiagnosisProcess {
            serial: "device-A".into(),
            pid: 42,
            process_name: "com.example".into(),
            package_name: "com.example".into(),
            boot_id: "boot-A".into(),
            start_ticks: 123,
        };
        assert!(verify_live_process(&expected, &expected).is_ok());
        for field in ["serial", "pid", "name", "package", "boot", "ticks"] {
            let mut observed = expected.clone();
            match field {
                "serial" => observed.serial = "device-B".into(),
                "pid" => observed.pid += 1,
                "name" => observed.process_name.push_str(":remote"),
                "package" => observed.package_name = "com.other".into(),
                "boot" => observed.boot_id = "boot-B".into(),
                "ticks" => observed.start_ticks += 1,
                _ => unreachable!(),
            }
            assert!(
                verify_live_process(&expected, &observed).is_err(),
                "{field}"
            );
        }
    }

    #[::core::prelude::v1::test]
    fn live_followup_requires_the_exact_recording_digest_and_target_origin() {
        let origin = DiagnosisOrigin {
            recording_id: "live-run".into(),
            recording_digest: "a".repeat(64),
            target_index: 2,
            source_start_ms: 10,
            source_end_ms: 20,
            metric: None,
        };
        assert!(same_live_origin(
            Some(&origin),
            "live-run",
            &"a".repeat(64),
            2
        ));
        assert!(!same_live_origin(None, "live-run", &"a".repeat(64), 2));
        assert!(!same_live_origin(
            Some(&origin),
            "other-run",
            &"a".repeat(64),
            2
        ));
        assert!(!same_live_origin(
            Some(&origin),
            "live-run",
            &"b".repeat(64),
            2
        ));
        assert!(!same_live_origin(
            Some(&origin),
            "live-run",
            &"a".repeat(64),
            1
        ));
    }

    #[::core::prelude::v1::test]
    fn holding_fields_require_observed_owners_and_do_not_guess_coverage() {
        let mut snapshot = aps_memory::MemorySnapshot::default();
        snapshot.findings.activities.total = 1;
        snapshot
            .findings
            .activities
            .rows
            .push(aps_memory::ActivityLeak {
                destroyed_instance_count: 1,
                reference_chain: vec![aps_memory::ObjectReference {
                    object_id: 4,
                    field_name: Some("static retainedScreen".into()),
                    declaring_class_name: Some("fixture.Screen".into()),
                    ..Default::default()
                }],
                ..Default::default()
            });
        let row = observation(&snapshot);
        assert!(row.holding_fields_complete);
        assert_eq!(row.holding_fields[0].field_name, "retainedScreen");
        snapshot.findings.activities.rows[0].destroyed_instance_count = 2;
        assert!(!observation(&snapshot).holding_fields_complete);
        snapshot.findings.activities.rows[0].reference_chain[0].declaring_class_name = None;
        assert!(observation(&snapshot).holding_fields.is_empty());
    }

    #[::core::prelude::v1::test]
    fn automation_publishes_only_the_durably_saved_terminal_receipt() {
        let mut run = DiagnosisSession::new(
            "receipt".into(),
            "test scenario".into(),
            DiagnosisProcess {
                serial: "test-device".into(),
                pid: 7,
                process_name: "com.example".into(),
                package_name: "com.example".into(),
                boot_id: "boot-id".into(),
                start_ticks: 1,
            },
            INTERVAL_MS,
            1,
        )
        .unwrap();
        run.finish(DiagnosisState::Partial, 10).unwrap();
        let mut ui = DiagnosisUi {
            current: Some(Arc::new(run)),
            ..DiagnosisUi::default()
        };
        assert!(ui.automation_evidence().unwrap().is_none());
        ui.terminal_saved = true;
        let projected = ui.automation_evidence().unwrap().unwrap();
        assert_eq!(
            projected,
            automation::summary(ui.current.as_deref().unwrap()).unwrap()
        );
        ui.loading = true;
        assert!(ui.automation_evidence().unwrap().is_none());
    }

    #[::core::prelude::v1::test]
    #[ignore = "requires the explicitly installed APS memory usage fixture on one authorized device"]
    fn authorized_usage_fixture_records_classified_before_after_receipts() {
        use aps_memory::diagnosis::retest::{self, IssueKind};
        use aps_memory::diagnosis::usage::{self, MemoryCategory};
        use std::{
            io::{BufRead, BufReader},
            process::{Command, Stdio},
            sync::mpsc,
            thread,
        };
        let serial = std::env::var("APS_TEST_USAGE_SERIAL").unwrap();
        let apk = std::env::var("APS_TEST_USAGE_APK_SHA").unwrap();
        let root = PathBuf::from(std::env::var_os("APS_TEST_USAGE_ROOT").unwrap());
        let adb = aps_adb::AdbLocator::new().locate(None).unwrap().executable;
        let package = "com.aps.memoryusagefixture";
        let target = format!("{package}/{package}.UsageSmoke");
        let categories = [
            MemoryCategory::JavaHeap,
            MemoryCategory::NativeHeap,
            MemoryCategory::Graphics,
        ];
        for scenario in ["java", "native", "bitmap"] {
            for mode in ["before", "after"] {
                let mut child = Command::new(&adb)
                    .args([
                        "-s",
                        &serial,
                        "shell",
                        "am",
                        "instrument",
                        "--user",
                        "0",
                        "-w",
                        "-r",
                        "-e",
                        "scenario",
                        scenario,
                        "-e",
                        "mode",
                        mode,
                        "-e",
                        "stageMs",
                        "5500",
                        &target,
                    ])
                    .stdout(Stdio::piped())
                    .spawn()
                    .unwrap();
                let out = child.stdout.take().unwrap();
                let (send, recv) = mpsc::channel();
                let reader = thread::spawn(move || {
                    let mut pid = 0_u32;
                    let mut stage = None;
                    for line in BufReader::new(out).lines().map_while(Result::ok) {
                        if let Some(value) = line.strip_prefix("INSTRUMENTATION_STATUS: pid=") {
                            pid = value.parse().unwrap();
                        }
                        if let Some(value) = line.strip_prefix("INSTRUMENTATION_STATUS: stage=") {
                            stage = match value {
                                "baseline" => Some(DiagnosisStage::Baseline),
                                "reproduce" => Some(DiagnosisStage::Reproduce),
                                "cooldown" => Some(DiagnosisStage::Cooldown),
                                _ => None,
                            };
                        }
                        if line == "INSTRUMENTATION_STATUS_CODE: 0"
                            && let Some(stage) = stage.take()
                        {
                            let _ = send.send((Some(stage), pid, Instant::now()));
                        }
                        if line == "INSTRUMENTATION_CODE: -1" {
                            let _ = send.send((None, pid, Instant::now()));
                        }
                    }
                });
                let result = (|| -> Result<DiagnosisSession, String> {
                    let (stage, pid, started) = recv
                        .recv_timeout(Duration::from_secs(30))
                        .map_err(|e| e.to_string())?;
                    assert_eq!(stage, Some(DiagnosisStage::Baseline));
                    let cancel = CancellationToken::new();
                    let probe = DiagnosisProbe::open(
                        HeapCaptureTarget {
                            serial: serial.clone(),
                            pid,
                            package_name: package.into(),
                            process_name: package.into(),
                        },
                        &root,
                        &cancel,
                    )?;
                    assert_eq!(probe.apk_digests(&cancel)?, vec![apk.clone()]);
                    let mut run = DiagnosisSession::new(
                        format!("{scenario}-{mode}"),
                        scenario.into(),
                        probe.process(),
                        1_000,
                        1,
                    )?;
                    run.set_build(DiagnosisBuild {
                        apk_sha256: vec![apk.clone()],
                        version_code: None,
                        source_snapshot_sha256: None,
                        mapping_sha256: None,
                    })?;
                    let deadline = Instant::now() + Duration::from_secs(32);
                    loop {
                        assert!(Instant::now() < deadline, "fixture stage deadline");
                        let began = Instant::now();
                        let pending = probe.sample(&cancel);
                        let ended = Instant::now();
                        let mut row = observation_sample(started, pending?);
                        row.start_ms = elapsed(started, began);
                        row.end_ms = elapsed(started, ended);
                        match recv.recv_timeout(Duration::from_millis(950)) {
                            Ok((next, reported_pid, at)) => {
                                assert_eq!(reported_pid, pid);
                                // The last sample may have completed before the
                                // following milestone while the host slept.
                                if ended < at {
                                    run.record_sample(row)?;
                                }
                                let at = elapsed(started, at).max(run.last_ms() + 1);
                                if let Some(next) = next {
                                    run.mark_stage(next, at)?;
                                } else {
                                    run.finish(DiagnosisState::Completed, at)?;
                                    return Ok(run);
                                }
                            }
                            Err(mpsc::RecvTimeoutError::Timeout) => run.record_sample(row)?,
                            Err(error) => return Err(error.to_string()),
                        }
                    }
                })();
                if result.is_err() {
                    let _ = child.kill();
                }
                let _ = child.wait();
                reader.join().unwrap();
                let run = result.unwrap();
                run.save(&root).unwrap();
                let reopened = DiagnosisSession::load(&root, &run.id).unwrap();
                assert_eq!(usage::summarize(&run), usage::summarize(&reopened));
                println!(
                    "{scenario}/{mode}: {:?}",
                    usage::summarize(&reopened)
                        .iter()
                        .filter(|row| categories.contains(&row.category))
                        .map(|row| (row.category.key(), row.reproduction_peak.map(|p| p.kib)))
                        .collect::<Vec<_>>()
                );
            }
            let compare = automation::recompare(
                &root,
                &[format!("{scenario}-before")],
                &[format!("{scenario}-after")],
            )
            .unwrap();
            println!(
                "{} A/B {}",
                scenario,
                automation::usage_comparison(&compare).unwrap()
            );
            if scenario != "bitmap" {
                let category = if scenario == "java" {
                    MemoryCategory::JavaHeap
                } else {
                    MemoryCategory::NativeHeap
                };
                let result = compare
                    .usage
                    .iter()
                    .find(|row| row.category == category)
                    .unwrap();
                let metric = result
                    .peak_minus_baseline
                    .as_ref()
                    .expect("complete fixture comparison");
                assert!(metric.before_median > metric.after_median, "{metric:?}");
                let focus = retest::compare(
                    &root,
                    &[format!("{scenario}-before")],
                    &[format!("{scenario}-after")],
                    IssueKind::Cache,
                    &Default::default(),
                )
                .unwrap();
                let absolute = focus
                    .pss
                    .iter()
                    .find(|row| row.category == category)
                    .and_then(|row| row.absolute_kib.as_ref())
                    .expect("eligible independent stable samples");
                assert!(absolute.before_median > absolute.after_median);
                println!(
                    "{scenario} stable PSS: {} → {} KiB",
                    absolute.before_median, absolute.after_median
                );
                assert!(focus.frames.is_empty()); // PSS does not prove a frame guardrail.
            }
        }
    }

    #[::core::prelude::v1::test]
    #[ignore = "requires APS_TEST_MEMORY_FIXTURE_* for one explicitly installed debug fixture instance"]
    fn authorized_fixture_captures_and_archives_real_heap() {
        let value =
            |suffix: &str| std::env::var(format!("APS_TEST_MEMORY_FIXTURE_{suffix}")).unwrap();
        let package = "com.aps.diagnosticfixture";
        let target = HeapCaptureTarget {
            serial: value("SERIAL"),
            pid: value("PID").parse().unwrap(),
            process_name: package.into(),
            package_name: package.into(),
        };
        let temp = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let root = temp.path().join("diagnosis");
        let cancel = CancellationToken::new();
        let probe = DiagnosisProbe::open(target.clone(), &root, &cancel).unwrap();
        let process = probe.process();
        let apk_sha256 = probe.apk_digests(&cancel).unwrap();
        assert_eq!(apk_sha256, vec![value("APK_SHA")]);
        let mut run = DiagnosisSession::new(
            "device-fixture".into(),
            "listener retention".into(),
            process,
            INTERVAL_MS,
            1,
        )
        .unwrap();
        run.set_build(DiagnosisBuild {
            apk_sha256,
            version_code: None,
            source_snapshot_sha256: None,
            mapping_sha256: None,
        })
        .unwrap();
        let started = Instant::now();
        let sample = probe.sample(&cancel).unwrap().unwrap();
        assert!(sample.pss.is_some());
        let sample = observation_sample(started, Ok(sample));
        run.record_sample(sample).unwrap();
        run.mark_stage(
            DiagnosisStage::Reproduce,
            elapsed(started, Instant::now()).max(run.last_ms() + 1),
        )
        .unwrap();
        run.mark_stage(DiagnosisStage::Cooldown, run.last_ms() + 1)
            .unwrap();
        let lease = DiagnosisCapture {
            run: Arc::new(run),
            started,
            root: root.clone(),
        };
        let capture = super::super::capture::transport::capture_diagnosis_heap(
            &target,
            &root,
            lease.expected_instance(),
            &cancel,
        )
        .unwrap();
        let worker =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/aps-memory-worker");
        let digest = SourceDigest::hash_file(&capture.path, aps_memory::MAX_INPUT_BYTES)
            .unwrap()
            .to_hex();
        let mut session =
            aps_memory::MemorySession::open(&worker, &capture.path, &digest, &cancel).unwrap();
        let snapshot = session.snapshot(&cancel).unwrap();
        let (mut run, _) = lease.retain(&capture, &snapshot, &cancel).unwrap();
        run.finish(DiagnosisState::Completed, run.last_ms())
            .unwrap();
        run.save(&root).unwrap();
        let reopened = DiagnosisSession::load(&root, "device-fixture").unwrap();
        let heap = &reopened.heaps[0];
        assert!(heap.build_verified);
        let archived = reopened.open_heap(&root, heap).unwrap();
        assert_eq!(
            SourceDigest::hash_file(&archived, aps_memory::MAX_INPUT_BYTES)
                .unwrap()
                .to_hex(),
            heap.sha256
        );
        let fields = &heap.observation.as_ref().unwrap().holding_fields;
        let observed = fields.iter().any(|field| {
            field.declaring_class == format!("{package}.ScreenActivity")
                && field.field_name == "retainedScreen"
        });
        assert_eq!(observed, value("EXPECT_HOLD") == "true", "{fields:?}");
        println!(
            "validated sampled meminfo, installed APK, real Android HPROF, saved/reopened heap; expected holding field observed={observed}"
        );
    }
}
