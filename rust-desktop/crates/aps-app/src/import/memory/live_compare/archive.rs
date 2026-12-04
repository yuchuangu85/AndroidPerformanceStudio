//! Background, backpressured recording. UI retains a rolling projection, never
//! a second unbounded sample history or a queue of pending disk writes.
use super::*;
use aps_memory::live_recording::{
    self as record, LoadedRecording, MetricValue, RecordedSample, RecordingMetadata,
    RecordingState, RecordingTarget, RecordingWriter,
};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use std::sync::Mutex;

pub(super) type RecordingHandle = Arc<Mutex<RecordingWriter>>;

#[derive(Default)]
pub(super) struct ArchiveUi {
    pub busy: bool,
    pub error: Option<String>,
    pub writer: Option<RecordingHandle>,
    pub current_id: Option<String>,
    pub loaded: Option<Arc<LoadedRecording>>,
    pub recent: Vec<RecordingMetadata>,
    pub scenario: Option<Entity<InputState>>,
    restored_scenario: Option<String>,
    pub summary_page: usize,
}

pub(super) fn root() -> Result<PathBuf, String> {
    crate::settings_path()?
        .parent()
        .map(|root| root.join("memory-live-recordings"))
        .ok_or_else(|| "Live recording directory is unavailable".into())
}

fn millis(value: Duration) -> u64 {
    value.as_millis().min(u128::from(u64::MAX)) as u64
}

pub(super) fn append_observation(
    handle: &RecordingHandle,
    index: usize,
    row: &Observation,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let mut writer = handle
        .lock()
        .map_err(|_| "Live recording writer is unavailable")?;
    if cancel.is_cancelled() {
        return Ok(());
    }
    let (metrics, accounting, raw, error, segment_ended) = match &row.outcome {
        Ok(Ok(sample)) => (
            sample
                .metrics
                .iter()
                .map(|(key, value)| MetricValue {
                    key: key.clone(),
                    value: *value,
                })
                .collect(),
            sample.accounting.clone(),
            Some(sample.raw.clone()),
            None,
            false,
        ),
        Ok(Err(error)) => (
            Vec::new(),
            BTreeSet::new(),
            None,
            Some(error.clone()),
            false,
        ),
        Err(error) => (Vec::new(), BTreeSet::new(), None, Some(error.clone()), true),
    };
    writer.append(RecordedSample {
        target_index: index,
        process: row.identity.clone(),
        start_ms: millis(row.started),
        end_ms: millis(row.elapsed),
        metrics,
        accounting,
        raw,
        error,
        segment_ended,
    })
}

impl ImportWorkspace {
    pub(super) fn memory_compare_followup(
        &mut self,
        index: usize,
        route: super::handoff::Followup,
        cx: &mut Context<Self>,
    ) {
        if let Some(loaded) = self.memory_compare.archive.loaded.clone() {
            self.memory_live_followup_from_recording(
                &loaded.metadata.id,
                &loaded.source_digest,
                index,
                route,
                cx,
            );
        } else {
            self.memory_compare.archive.error = Some(
                self.language
                    .text(TextKey::MemoryCompareFollowupNeedsDiagnosis)
                    .into(),
            );
            cx.notify();
        }
    }

    pub(super) fn memory_compare_create_recording(
        &mut self,
        executable: PathBuf,
        targets: Vec<Target>,
        cx: &mut Context<Self>,
    ) {
        if !self.memory_compare_can_start() {
            return;
        }
        if targets.is_empty() || targets.len() > record::MAX_TARGETS {
            self.memory_compare.archive.error = Some("Invalid recording target count".into());
            cx.notify();
            return;
        }
        let scenario = self
            .memory_compare
            .archive
            .scenario
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_owned())
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| "Live memory observation".into());
        let id = super::super::super::new_session_id();
        let mut metadata = RecordingMetadata {
            id: id.clone(),
            scenario,
            created_unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .min(u128::from(u64::MAX)) as u64,
            sample_interval_ms: millis(POLL_INTERVAL),
            targets: targets
                .iter()
                .map(|target| RecordingTarget {
                    serial: target.serial.clone(),
                    device_name: target.device_name.clone(),
                    pid: target.pid,
                    process_name: target.process_name.clone(),
                    package_name: target.package_name.clone(),
                    app_info: None,
                })
                .collect(),
        };
        self.memory_compare.archive.busy = true;
        self.memory_compare.archive.error = None;
        let probes: Vec<_> = targets
            .iter()
            .cloned()
            .map(|target| {
                let executable = executable.clone();
                cx.background_executor()
                    .spawn(async move { super::app_info::observe(&executable, &target) })
            })
            .collect();
        let task = cx.background_executor().spawn(async move {
            let app_infos = futures::future::join_all(probes).await;
            for (target, info) in metadata.targets.iter_mut().zip(&app_infos) {
                target.app_info = Some(info.clone());
            }
            RecordingWriter::create(&root()?, metadata)
                .map(|writer| (Arc::new(Mutex::new(writer)), app_infos))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.memory_compare.archive.busy = false;
                match result {
                    Ok((writer, app_infos)) => {
                        if let Some(reason) = this.memory_compare_start_conflict() {
                            this.memory_compare.archive.error =
                                Some(this.language.text(reason).into());
                            cx.notify();
                            return;
                        }
                        this.memory_compare.archive.writer = Some(writer.clone());
                        this.memory_compare.archive.current_id = Some(id);
                        this.memory_compare.archive.loaded = None;
                        this.memory_compare.archive.summary_page = 0;
                        this.memory_compare_begin(executable, targets, app_infos, writer, cx);
                    }
                    Err(error) => this.memory_compare.archive.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Freeze before flushing. Cancellation is checked under the writer lock,
    /// so an in-flight probe cannot append a new post-freeze observation.
    pub(super) fn memory_compare_finish_recording(
        &mut self,
        completed: bool,
        handoff: Option<(usize, Option<MetricKey>, String)>,
        cx: &mut Context<Self>,
    ) {
        if self.memory_compare.archive.busy {
            return;
        }
        let Some(session) = &mut self.memory_compare.session else {
            return;
        };
        session.stop();
        let elapsed = millis(session.latest_elapsed());
        let session_id = session.id;
        let Some(writer) = self.memory_compare.archive.writer.take() else {
            if let Some(handoff) = handoff {
                self.memory_compare_begin_diagnosis(handoff, cx);
            }
            cx.notify();
            return;
        };
        let Some(id) = self.memory_compare.archive.current_id.clone() else {
            return;
        };
        let state = if completed {
            RecordingState::Completed
        } else {
            RecordingState::Failed
        };
        self.memory_compare.archive.busy = true;
        let task = cx.background_executor().spawn(async move {
            writer
                .lock()
                .map_err(|_| "Live recording writer is unavailable")?
                .finish(state, elapsed)?;
            record::load(&root()?, &id)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .memory_compare
                    .session
                    .as_ref()
                    .is_none_or(|session| session.id != session_id)
                {
                    return;
                }
                this.memory_compare.archive.busy = false;
                match result {
                    Ok(loaded) => {
                        this.memory_compare.archive.loaded = Some(Arc::new(loaded));
                        if let Some(handoff) = handoff {
                            this.memory_compare_begin_diagnosis(handoff, cx);
                        }
                    }
                    Err(error) => this.memory_compare.archive.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn memory_compare_list_recordings(&mut self, cx: &mut Context<Self>) {
        if self.memory_compare.archive.busy || self.memory_compare.running() {
            return;
        }
        self.memory_compare.archive.busy = true;
        let task = cx
            .background_executor()
            .spawn(async { record::list(&root()?) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.memory_compare.archive.busy = false;
                match result {
                    Ok(recent) => this.memory_compare.archive.recent = recent,
                    Err(error) => this.memory_compare.archive.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn memory_compare_reopen(&mut self, id: String, cx: &mut Context<Self>) {
        if self.memory_compare.archive.busy
            || self.memory_compare.running()
            || self.memory_compare.archive.writer.is_some()
        {
            return;
        }
        self.memory_compare.archive.busy = true;
        self.memory_compare.archive.error = None;
        let task = cx
            .background_executor()
            .spawn(async move { record::load(&root()?, &id) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.memory_compare.archive.busy = false;
                match result {
                    Ok(loaded) => {
                        let session_id = this.memory_compare.next_session;
                        this.memory_compare.next_session = session_id.wrapping_add(1);
                        this.memory_compare.session = Some(reopen_projection(&loaded, session_id));
                        this.memory_compare.archive.current_id = Some(loaded.metadata.id.clone());
                        this.memory_compare.archive.restored_scenario =
                            Some(loaded.metadata.scenario.clone());
                        this.memory_compare.archive.summary_page = 0;
                        this.memory_compare.archive.loaded = Some(Arc::new(loaded));
                    }
                    Err(error) => this.memory_compare.archive.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn memory_compare_handoff(
        &mut self,
        index: usize,
        metric: Option<MetricKey>,
        cx: &mut Context<Self>,
    ) {
        if self.memory_compare.archive.busy || !self.diagnosis_handoff_ready() {
            return;
        }
        let scenario = self
            .memory_compare
            .archive
            .scenario
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        if scenario.is_empty() || scenario.len() > 256 {
            self.memory_compare.archive.error = Some(
                self.language
                    .text(TextKey::MemoryCompareScenarioRequired)
                    .into(),
            );
            cx.notify();
            return;
        }
        self.memory_compare_finish_recording(true, Some((index, metric, scenario)), cx);
    }

    fn memory_compare_begin_diagnosis(
        &mut self,
        (index, metric, scenario): (usize, Option<MetricKey>, String),
        cx: &mut Context<Self>,
    ) {
        if !self.diagnosis_handoff_ready() {
            self.memory_compare.archive.error = Some("The recording is frozen; another memory task blocks diagnosis. Retry after it finishes.".into());
            return;
        }
        let result = self
            .memory_compare
            .archive
            .loaded
            .as_ref()
            .ok_or("Freeze and verify this recording before diagnosis".to_owned())
            .and_then(|loaded| {
                let series = self
                    .memory_compare
                    .session
                    .as_ref()
                    .and_then(|session| session.series.get(index))
                    .ok_or("Recording target is unavailable")?;
                if series.ended {
                    return Err(
                        "The process segment ended; start a new observation before diagnosis"
                            .into(),
                    );
                }
                let process = series
                    .identity
                    .clone()
                    .ok_or("Process identity is not verified")?;
                let sample = series.samples.back().ok_or("No observed process sample")?;
                let origin = aps_memory::diagnosis::DiagnosisOrigin {
                    recording_id: loaded.metadata.id.clone(),
                    recording_digest: loaded.source_digest.clone(),
                    target_index: index,
                    source_start_ms: millis(sample.started),
                    source_end_ms: millis(sample.elapsed),
                    metric,
                };
                let target = HeapCaptureTarget {
                    serial: process.serial.clone(),
                    pid: process.pid,
                    process_name: process.process_name.clone(),
                    package_name: process.package_name.clone(),
                };
                Ok((origin, target, process))
            });
        match result {
            Ok((origin, target, expected)) => {
                self.diagnosis_start_from_live(origin, target, expected, scenario, cx)
            }
            Err(error) => self.memory_compare.archive.error = Some(error),
        }
    }

    pub(super) fn memory_compare_export_evidence(&mut self, cx: &mut Context<Self>) {
        let Some(loaded) = self.memory_compare.archive.loaded.clone() else {
            return;
        };
        if self.memory_compare.archive.busy || self.export_busy {
            return;
        }
        let directory = aps_platform::home_directory().unwrap_or_else(|_| PathBuf::from("."));
        let picker = cx.prompt_for_new_path(&directory, Some("memory-live-evidence.json"));
        self.export_busy = true;
        cx.spawn(async move |this, cx| {
            let chosen = picker.await;
            let result = match chosen {
                Ok(Ok(Some(path))) => {
                    cx.background_executor()
                        .spawn(async move {
                            let evidence = record::evidence(&loaded)?;
                            let bytes =
                                serde_json::to_vec_pretty(&evidence).map_err(|e| e.to_string())?;
                            crate::import::export::write_new_file(&path, &bytes)
                        })
                        .await
                }
                Ok(Ok(None)) => Ok(()),
                _ => Err("Evidence export picker failed".into()),
            };
            let _ = this.update(cx, |this, cx| {
                this.export_busy = false;
                if let Err(error) = result {
                    this.memory_compare.archive.error = Some(error);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

fn reopen_projection(loaded: &LoadedRecording, id: u64) -> Session {
    let series = loaded
        .metadata
        .targets
        .iter()
        .zip(&loaded.targets)
        .map(|(target, history)| {
            let mut series = Series::new(Target {
                serial: target.serial.clone(),
                device_name: target.device_name.clone(),
                pid: target.pid,
                process_name: target.process_name.clone(),
                package_name: target.package_name.clone(),
            });
            series.app_info = target.app_info.clone();
            series.identity = history.process.clone();
            series.ended = history.ended;
            for row in &history.samples {
                series.samples.push_back(TimedSample {
                    started: Duration::from_millis(row.start_ms),
                    elapsed: Duration::from_millis(row.end_ms),
                    metrics: row.error.is_none().then(|| {
                        row.metrics
                            .iter()
                            .map(|v| (v.key.clone(), v.value))
                            .collect()
                    }),
                    accounting: row.accounting.clone(),
                    error: row.error.clone(),
                });
                series.latest_raw = row.raw.clone();
                series.error = row.error.clone();
            }
            series
        })
        .collect();
    Session {
        id,
        started: Instant::now(),
        stopped_at: Some(Duration::from_millis(loaded.ended_ms)),
        cancel: CancellationToken::new(),
        series,
        analysis: analysis::AnalysisState::default(),
    }
}

pub(super) fn prepare_scenario(
    workspace: &mut ImportWorkspace,
    window: &mut Window,
    cx: &mut Context<ImportWorkspace>,
) -> Entity<InputState> {
    let language = workspace.language;
    let input = workspace
        .memory_compare
        .archive
        .scenario
        .get_or_insert_with(|| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(language.text(TextKey::MemoryCompareScenario))
            })
        })
        .clone();
    if let Some(scenario) = workspace.memory_compare.archive.restored_scenario.take() {
        input.update(cx, |input, cx| input.set_value(scenario, window, cx));
    }
    input
}

pub(super) fn controls(
    workspace: &ImportWorkspace,
    input: &Entity<InputState>,
    colors: &crate::studio::StudioColors,
    cx: &mut Context<ImportWorkspace>,
) -> Div {
    let language = workspace.language;
    let archive = &workspace.memory_compare.archive;
    let ready = !archive.busy && !workspace.memory_compare.running();
    let mut row = div()
        .flex()
        .flex_wrap()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .child(
            div()
                .w(px(340.))
                .max_w_full()
                .child(Input::new(input).disabled(archive.busy)),
        )
        .child(
            crate::studio::compact_text_button(
                "memory-live-json",
                language.text(TextKey::MemoryCompareExportEvidence),
                ready && archive.loaded.is_some() && !workspace.export_busy,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.memory_compare_export_evidence(cx))),
        );
    if archive.busy {
        row = row.child(crate::studio::supporting(
            language.text(TextKey::MemoryCompareRecordingBusy),
            colors,
        ));
    }
    let mut body = div()
        .id("memory-live-current-body")
        .flex_1()
        .min_h_0()
        .min_w_0()
        .overflow_y_scrollbar()
        .flex()
        .flex_col()
        .gap(px(crate::studio::metrics::PANEL_GAP))
        .child(crate::studio::supporting(
            language.text(TextKey::MemoryCompareRecordingBudget),
            colors,
        ));
    if let Some(id) = &archive.current_id {
        body = body.child(crate::studio::supporting(
            format!("{}: {id}", language.text(TextKey::MemoryCompareRecordingId)),
            colors,
        ));
    }
    if let Some(error) = &archive.error {
        body =
            body.child(crate::studio::supporting(error.clone(), colors).text_color(colors.error));
    }
    crate::studio::card(colors)
        .min_h_0()
        .overflow_hidden()
        .child(
            crate::studio::section_title(
                language.text(TextKey::MemoryCompareCurrentRecording),
                colors,
            )
            .flex_shrink_0(),
        )
        .child(row)
        .child(body)
}

pub(super) fn history_controls(
    workspace: &ImportWorkspace,
    colors: &crate::studio::StudioColors,
    cx: &mut Context<ImportWorkspace>,
) -> Div {
    let language = workspace.language;
    let archive = &workspace.memory_compare.archive;
    let ready = !archive.busy && !workspace.memory_compare.running();
    let panel = crate::studio::card(colors)
        .min_h_0()
        .overflow_hidden()
        .child(
            crate::studio::section_title(
                language.text(TextKey::MemoryCompareRecordingHistory),
                colors,
            )
            .flex_shrink_0(),
        )
        .child(
            crate::studio::compact_text_button(
                "memory-live-list",
                language.text(TextKey::MemoryCompareSavedRecordings),
                ready,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.memory_compare_list_recordings(cx))),
        );
    let mut history = div()
        .id("memory-live-history-body")
        .flex_1()
        .min_h_0()
        .min_w_0()
        .overflow_y_scrollbar()
        .flex()
        .flex_col()
        .gap(px(crate::studio::metrics::PANEL_GAP));
    if archive.recent.is_empty() {
        history = history.child(crate::studio::supporting(
            language.text(TextKey::MemoryCompareNoRecordings),
            colors,
        ));
    }
    for metadata in &archive.recent {
        let id = metadata.id.clone();
        history = history.child(
            crate::studio::compact_text_button(
                SharedString::from(format!("memory-live-reopen-{id}")),
                format!("{} · {}", metadata.scenario, metadata.id),
                ready,
                false,
                colors,
            )
            .on_click(
                cx.listener(move |this, _, _, cx| this.memory_compare_reopen(id.clone(), cx)),
            ),
        );
    }
    panel.child(history)
}

pub(super) fn full_summary(
    workspace: &ImportWorkspace,
    colors: &crate::studio::StudioColors,
    cx: &mut Context<ImportWorkspace>,
) -> Option<Div> {
    let language = workspace.language;
    let archive = &workspace.memory_compare.archive;
    let loaded = archive.loaded.as_ref()?;
    let mut panel = crate::studio::card(colors).flex_shrink_0();
    panel = panel.child(crate::studio::section_title(
        language.text(TextKey::MemoryCompareFullSummary),
        colors,
    ));
    panel = panel.child(crate::studio::supporting(
        format!(
            "{:?} · {} · {}",
            loaded.state,
            if loaded.interrupted {
                language.text(TextKey::MemoryCompareInterrupted)
            } else {
                language.text(TextKey::MemoryCompareVerified)
            },
            loaded.source_digest
        ),
        colors,
    ));
    let pages = loaded
        .summary
        .targets
        .iter()
        .map(|target| target.metrics.len().div_ceil(24))
        .max()
        .unwrap_or(1)
        .max(1);
    let current = archive.summary_page.min(pages - 1);
    let mut paging = div().flex().flex_wrap().gap_2();
    for (index, next, label) in [
        (
            0usize,
            current.checked_sub(1),
            TextKey::MemoryCompareSummaryPrevious,
        ),
        (
            1usize,
            (current + 1 < pages).then_some(current + 1),
            TextKey::MemoryCompareSummaryNext,
        ),
    ] {
        let recording_id = loaded.metadata.id.clone();
        paging = paging.child(
            crate::studio::compact_text_button(
                ("memory-live-summary-page", index),
                language.text(label),
                next.is_some(),
                false,
                colors,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.memory_compare.archive.current_id.as_deref() == Some(&recording_id)
                    && let Some(page) = next
                {
                    this.memory_compare.archive.summary_page = page;
                    cx.notify();
                }
            })),
        );
    }
    panel = panel.child(paging);
    for target in &loaded.summary.targets {
        panel = panel.child(crate::studio::supporting(
            format!(
                "#{} · {} {} · {} {}",
                target.target_index + 1,
                target.attempts,
                language.text(TextKey::MemoryCompareRecordingAttempts),
                target.errors,
                language.text(TextKey::MemoryCompareRecordingErrors)
            ),
            colors,
        ));
        let ordered = target
            .metrics
            .iter()
            .filter(|metric| metric.key.category == "Total")
            .chain(
                target
                    .metrics
                    .iter()
                    .filter(|metric| metric.key.category != "Total"),
            );
        for metric in ordered.skip(current * 24).take(24) {
            let unit = language.text(match metric.key.unit {
                meminfo::MetricUnit::Kib => TextKey::MemoryCompareKib,
                meminfo::MetricUnit::Count => TextKey::MemoryCompareCount,
            });
            panel = panel.child(crate::studio::supporting(
                language.format(
                    TextKey::MemoryCompareFullMetric,
                    &[
                        (
                            "metric",
                            &format!(
                                "{:?} / {} / {}",
                                metric.key.section, metric.key.category, metric.key.measure
                            ),
                        ),
                        ("min", &metric.minimum),
                        ("max", &metric.maximum),
                        ("mean", &format!("{:.2}", metric.mean)),
                        ("unit", &unit),
                        ("count", &metric.observed),
                    ],
                ),
                colors,
            ));
        }
        if target.metrics.len() > 24 {
            panel = panel.child(crate::studio::supporting(
                language.format(
                    TextKey::MemoryCompareSummaryPage,
                    &[
                        ("page", &(current + 1)),
                        ("pages", &pages),
                        ("total", &target.metrics.len()),
                    ],
                ),
                colors,
            ));
        }
    }
    Some(panel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn recording_start_and_preparation_use_comparison_gates_without_weakening_handoff() {
        let source = include_str!("archive.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let create = source
            .split_once("pub(super) fn memory_compare_create_recording(")
            .unwrap()
            .1
            .split_once("pub(super) fn memory_compare_finish_recording(")
            .unwrap()
            .0;
        assert!(create.contains("if !self.memory_compare_can_start()"));
        assert!(create.contains("this.memory_compare_start_conflict()"));
        assert!(!create.contains("diagnosis_handoff_ready"));
        let handoff = source
            .split_once("pub(super) fn memory_compare_handoff(")
            .unwrap()
            .1
            .split_once("pub(super) fn memory_compare_export_evidence(")
            .unwrap()
            .0;
        assert_eq!(
            handoff.matches("!self.diagnosis_handoff_ready()").count(),
            2
        );
    }

    #[::core::prelude::v1::test]
    fn an_unfinished_writer_blocks_restart_until_released() {
        let temp = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let root = temp.path().canonicalize().unwrap();
        let mut workspace = ImportWorkspace::new(
            aps_ui_foundation::Destination::Memory,
            aps_ui_foundation::Language::English,
        );
        workspace.memory_compare.executable = Some("adb".into());
        workspace.memory_compare.devices = vec![
            super::super::tests::row("first", 42, "com.same"),
            super::super::tests::row("second", 42, "com.same"),
        ];
        assert!(workspace.memory_compare_can_start());
        workspace.memory_compare.archive.writer = Some(setup(&root));
        assert!(!workspace.memory_compare_can_start());
        assert_eq!(
            workspace.memory_compare_start_block_reason(),
            Some(TextKey::MemoryCompareStartRecordingBusy)
        );
        workspace.memory_compare.archive.writer = None;
        assert!(workspace.memory_compare_can_start());
    }

    #[::core::prelude::v1::test]
    fn memory_full_summary_is_visible_only_in_summary() {
        let source = include_str!("archive.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let (recording_controls, history_and_summary) = source
            .split_once("pub(super) fn controls(")
            .unwrap()
            .1
            .split_once("pub(super) fn history_controls(")
            .unwrap();
        let (history_controls, summary) = history_and_summary
            .split_once("pub(super) fn full_summary(")
            .unwrap();
        assert!(summary.contains("let loaded = archive.loaded.as_ref()?"));
        for key in [
            "MemoryCompareExportEvidence",
            "MemoryCompareRecordingBudget",
        ] {
            assert!(recording_controls.contains(key));
        }
        assert!(source.contains("pub(super) fn prepare_scenario("));
        assert!(source.contains("TextKey::MemoryCompareScenario"));
        for key in [
            "MemoryCompareFullSummary",
            "MemoryCompareVerified",
            "MemoryCompareSummaryPrevious",
            "MemoryCompareSummaryNext",
            "MemoryCompareFullMetric",
        ] {
            assert!(summary.contains(key));
            assert!(!recording_controls.contains(key));
            assert!(!history_controls.contains(key));
        }
        assert!(history_controls.contains("this.memory_compare_reopen(id.clone(), cx)"));
        assert!(!recording_controls.contains("this.memory_compare_reopen(id.clone(), cx)"));
        assert!(!summary.contains("this.memory_compare_reopen(id.clone(), cx)"));
    }

    #[::core::prelude::v1::test]
    fn memory_capture_current_and_history_controls_are_exclusive() {
        let source = include_str!("archive.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let (current, remaining) = source
            .split_once("pub(super) fn controls(")
            .unwrap()
            .1
            .split_once("pub(super) fn history_controls(")
            .unwrap();
        let history = remaining
            .split_once("pub(super) fn full_summary(")
            .unwrap()
            .0;
        for marker in [
            "MemoryCompareCurrentRecording",
            "Input::new(input).disabled(archive.busy)",
            ".w(px(340.))",
            "MemoryCompareRecordingBusy",
            "MemoryCompareRecordingBudget",
            "MemoryCompareRecordingId",
            "&archive.current_id",
            "&archive.error",
            "MemoryCompareExportEvidence",
            "this.memory_compare_export_evidence(cx)",
        ] {
            assert_eq!(current.matches(marker).count(), 1, "{marker}");
            assert!(!history.contains(marker), "{marker}");
        }
        for marker in [
            "MemoryCompareRecordingHistory",
            "MemoryCompareSavedRecordings",
            "MemoryCompareNoRecordings",
            "archive.recent.is_empty()",
            "for metadata in &archive.recent",
            "this.memory_compare_list_recordings(cx)",
            "this.memory_compare_reopen(id.clone(), cx)",
        ] {
            assert_eq!(history.matches(marker).count(), 1, "{marker}");
            assert!(!current.contains(marker), "{marker}");
        }
        for controls in [current, history] {
            assert!(controls.contains("!archive.busy && !workspace.memory_compare.running()"));
            assert_eq!(controls.matches("crate::studio::card(colors)").count(), 1);
        }
        assert!(current.contains("ready && archive.loaded.is_some() && !workspace.export_busy"));
        assert!(history.contains("metadata.scenario, metadata.id"));
        assert!(history.contains("ready,\n                false,"));
        assert!(current.contains(".id(\"memory-live-current-body\")"));
        assert!(history.contains(".id(\"memory-live-history-body\")"));
        for controls in [current, history] {
            assert!(controls.contains(".flex_1()"));
            assert!(controls.contains(".min_h_0()"));
            assert!(controls.contains(".overflow_y_scrollbar()"));
            assert!(controls.contains(".overflow_hidden()"));
        }
    }

    fn process() -> DiagnosisProcess {
        DiagnosisProcess {
            serial: "synthetic-device".into(),
            pid: 42,
            process_name: "com.synthetic".into(),
            package_name: "com.synthetic".into(),
            boot_id: "12345678-1234-1234-1234-123456789abc".into(),
            start_ticks: 42,
        }
    }

    fn setup(root: &Path) -> RecordingHandle {
        Arc::new(Mutex::new(
            RecordingWriter::create(
                root,
                RecordingMetadata {
                    id: "synthetic".into(),
                    scenario: "Synthetic archive integration".into(),
                    created_unix_ms: 1,
                    sample_interval_ms: 1_000,
                    targets: vec![RecordingTarget {
                        serial: process().serial,
                        device_name: "Synthetic fixture".into(),
                        pid: 42,
                        process_name: process().process_name,
                        package_name: process().package_name,
                        app_info: None,
                    }],
                },
            )
            .unwrap(),
        ))
    }

    fn metric() -> MetricKey {
        MetricKey {
            section: MetricSection::Summary,
            category: "Total".into(),
            measure: "PSS".into(),
            unit: meminfo::MetricUnit::Kib,
        }
    }

    fn row(tick: u64, outcome: Result<Result<MeminfoSample, String>, String>) -> Observation {
        Observation {
            identity: Some(process()),
            started: Duration::from_secs(tick),
            elapsed: Duration::from_millis(tick * 1000 + 50),
            outcome,
        }
    }

    fn successful(tick: u64) -> Observation {
        row(
            tick,
            Ok(Ok(MeminfoSample {
                metrics: BTreeMap::from([(metric(), tick)]),
                accounting: BTreeSet::new(),
                raw: format!("synthetic raw {tick}"),
            })),
        )
    }

    #[::core::prelude::v1::test]
    fn background_recording_keeps_full_counts_while_reopened_ui_stays_rolling_and_stopped() {
        let temp = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let root = temp.path().canonicalize().unwrap();
        let writer = setup(&root);
        let cancel = CancellationToken::new();
        for tick in 0..260 {
            append_observation(&writer, 0, &successful(tick), &cancel).unwrap();
        }
        writer
            .lock()
            .unwrap()
            .finish(RecordingState::Completed, 260_000)
            .unwrap();
        let loaded = record::load(&root, "synthetic").unwrap();
        assert_eq!(loaded.summary.targets[0].attempts, 260);
        assert_eq!(loaded.summary.targets[0].metrics[0].minimum, 0);
        assert_eq!(loaded.summary.targets[0].metrics[0].maximum, 259);
        let projection = reopen_projection(&loaded, 99);
        assert!(!projection.running());
        assert_eq!(projection.id, 99);
        assert!(projection.series[0].samples.len() <= HISTORY_POINTS);
        assert!(projection.series[0].samples.front().unwrap().elapsed >= Duration::from_secs(140));
        assert_eq!(projection.series[0].current_value(&metric()), Some(259));
        assert_eq!(
            projection.series[0].latest_raw.as_deref(),
            Some("synthetic raw 259")
        );
        assert!(
            projection.series[0].baseline.is_none(),
            "reopen never invents a baseline"
        );
        assert_eq!(projection.analysis.mode, analysis::DisplayMode::Absolute);
        assert_eq!(projection.latest_elapsed(), Duration::from_secs(260));
    }

    #[::core::prelude::v1::test]
    fn reopened_application_info_keeps_the_recorded_version_in_offline_reports() {
        let temp = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let root = temp.path().canonicalize().unwrap();
        let template = setup(&root);
        let mut metadata = template.lock().unwrap().metadata().clone();
        metadata.id = "app-info".into();
        let expected = record::ApplicationInfo {
            observed_unix_ms: 1_000,
            version_name: Some("1.2.3 recorded".into()),
            version_code: Some(4_294_967_300),
            ..Default::default()
        };
        metadata.targets[0].app_info = Some(expected.clone());
        let mut writer = RecordingWriter::create(&root, metadata).unwrap();
        writer.finish(RecordingState::Completed, 0).unwrap();
        let loaded = record::load(&root, "app-info").unwrap();
        let projection = reopen_projection(&loaded, 1);
        assert_eq!(projection.series[0].app_info.as_ref(), Some(&expected));
        let html = super::super::report::render_html(
            &projection,
            Duration::ZERO,
            aps_ui_foundation::Language::English,
        )
        .unwrap();
        assert!(html.contains("<td>1.2.3 recorded</td>"));
        assert!(html.contains("<td>4294967300</td>"));
        let old = record::load(&root, "synthetic").unwrap();
        assert!(reopen_projection(&old, 2).series[0].app_info.is_none());
    }

    #[::core::prelude::v1::test]
    fn application_metadata_errors_do_not_block_recording_and_remain_distinct_offline() {
        let temp = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let root = temp.path().canonicalize().unwrap();
        let template = setup(&root);
        let metadata = template.lock().unwrap().metadata().clone();
        for (index, error) in [
            aps_adb::AdbError::Process(aps_platform::ProcessError::Timeout),
            aps_adb::AdbError::CommandFailed(Some(1)),
            aps_adb::AdbError::MalformedOutput("ambiguous package header"),
        ]
        .into_iter()
        .enumerate()
        {
            let error = error.to_string();
            let mut metadata = metadata.clone();
            metadata.id = format!("metadata-error-{index}");
            let id = metadata.id.clone();
            metadata.targets[0].app_info = Some(record::ApplicationInfo {
                observed_unix_ms: 1_000,
                error: Some(error.clone()),
                ..Default::default()
            });
            let writer = Arc::new(Mutex::new(
                RecordingWriter::create(&root, metadata).unwrap(),
            ));
            append_observation(&writer, 0, &successful(0), &CancellationToken::new()).unwrap();
            writer
                .lock()
                .unwrap()
                .finish(RecordingState::Completed, 1_000)
                .unwrap();
            let loaded = record::load(&root, &id).unwrap();
            assert_eq!(loaded.summary.targets[0].attempts, 1);
            let projection = reopen_projection(&loaded, index as u64);
            assert_eq!(
                projection.series[0]
                    .app_info
                    .as_ref()
                    .unwrap()
                    .error
                    .as_ref(),
                Some(&error)
            );
            let html = super::super::report::render_html(
                &projection,
                Duration::from_secs(1),
                aps_ui_foundation::Language::English,
            )
            .unwrap();
            assert!(html.contains(&format!("Unavailable: {error}")));
            assert!(projection.series[0].current_value(&metric()).is_some());
        }
    }

    #[::core::prelude::v1::test]
    fn cancellation_under_writer_lock_prevents_late_samples_from_becoming_saved_evidence() {
        let temp = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let root = temp.path().canonicalize().unwrap();
        let writer = setup(&root);
        let cancel = CancellationToken::new();
        append_observation(&writer, 0, &successful(0), &cancel).unwrap();
        cancel.cancel();
        append_observation(&writer, 0, &successful(1), &cancel).unwrap();
        writer
            .lock()
            .unwrap()
            .finish(RecordingState::Completed, 2_000)
            .unwrap();
        assert_eq!(
            record::load(&root, "synthetic").unwrap().summary.targets[0].attempts,
            1
        );
    }

    #[::core::prelude::v1::test]
    fn failed_and_terminal_attempts_reopen_as_gaps_not_zero_or_an_old_success() {
        let temp = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let root = temp.path().canonicalize().unwrap();
        let writer = setup(&root);
        let cancel = CancellationToken::new();
        append_observation(&writer, 0, &successful(0), &cancel).unwrap();
        append_observation(&writer, 0, &row(1, Ok(Err("timeout".into()))), &cancel).unwrap();
        append_observation(
            &writer,
            0,
            &row(2, Err("process restarted".into())),
            &cancel,
        )
        .unwrap();
        writer
            .lock()
            .unwrap()
            .finish(RecordingState::Completed, 3_000)
            .unwrap();
        let loaded = record::load(&root, "synthetic").unwrap();
        assert_eq!(loaded.summary.targets[0].errors, 2);
        let projection = reopen_projection(&loaded, 1);
        let series = &projection.series[0];
        assert!(series.ended);
        assert!(series.current_value(&metric()).is_none());
        assert!(series.latest_raw.is_none());
        assert_eq!(series.samples[1].error.as_deref(), Some("timeout"));
        assert_eq!(
            series.samples[2].error.as_deref(),
            Some("process restarted")
        );
        assert!(series.samples[2].metrics.is_none());
    }
}
