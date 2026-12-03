//! Temporal observations in one pinned Perfetto trace clock. A locally attached
//! trace is evidence for the selected analysis only, not for the host clock.
use super::super::retest::ReviewUpdate;
use super::*;
use aps_memory::diagnosis::retest::{
    AllocationRate, FrameObservation, GcObservation, TraceEvidence,
};
use aps_perfetto::heap_profile::{HeapAllocationRates, HeapProfileWindow};
use aps_perfetto::memory_impact::{
    ImpactCoverage, ImpactKind, MemoryImpactReport, MemoryImpactTargets,
};
use aps_perfetto::memory_retest::RetestMetric;
use gpui_kit::component::input::{Input, InputEvent, InputState};

#[derive(Default)]
pub(in crate::import::memory) struct MemoryImpactUi {
    data: Option<Arc<ImpactData>>,
    report: Option<MemoryImpactReport>,
    allocation_rates: Option<Result<HeapAllocationRates, String>>,
    busy: bool,
    error: Option<String>,
    selected: Option<u64>,
    start: Option<Entity<InputState>>,
    end: Option<Entity<InputState>>,
    retest_profile: Option<Entity<InputState>>,
    window_subscriptions: Vec<Subscription>,
}

impl MemoryImpactUi {
    pub(in crate::import::memory) fn is_busy(&self) -> bool {
        self.busy
    }

    fn clear_window_results(&mut self) {
        self.report = None;
        self.allocation_rates = None;
    }
}

struct ImpactData {
    path: PathBuf,
    session: Arc<TraceSession>,
    targets: MemoryImpactTargets,
    /// Keeps a freshly recorded trace alive until it is closed or replaced.
    _capture: Option<Arc<transport::CapturedTrace>>,
    diagnosis: Option<String>,
    origin: Option<(u64, Option<HeapProfileWindow>)>,
}

fn l(lang: Language, en: &'static str, zh: &'static str) -> &'static str {
    if lang.resolved() == Language::SimplifiedChinese {
        zh
    } else {
        en
    }
}

type ImpactResult = Result<Arc<ImpactData>, String>;

impl ImportWorkspace {
    pub(super) fn open_heap_impact(
        &mut self,
        kind: AdvancedMemoryKind,
        upid: u64,
        cx: &mut Context<Self>,
    ) {
        if self.memory_diagnosis.impact.busy || self.busy {
            return;
        }
        let Some(heap) = self.memory_advanced.heap(kind).cloned() else {
            return;
        };
        if !heap.page.rows.iter().any(|row| row.upid == upid) {
            return;
        }
        let diagnosis = self.diagnosis_current_id().map(str::to_owned);
        self.memory_diagnosis.impact.busy = true;
        self.memory_set_view_mode(MemoryViewMode::Diagnosis, cx);
        let task = cx.background_executor().spawn(async move {
            let cancel = CancellationToken::new();
            // Reuse the already-open trace and its frozen digest. Never transfer
            // a host clock value or resolve a different path by PID.
            let targets = heap
                .session
                .memory_impact_targets(&cancel)
                .map_err(|error| error.to_string())?;
            Ok(Arc::new(ImpactData {
                path: heap.path.clone(),
                session: heap.session.clone(),
                targets,
                _capture: heap._capture.clone(),
                diagnosis,
                origin: Some((upid, heap.page.window)),
            }))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| this.publish_impact(Some(result), cx));
        })
        .detach();
        cx.notify();
    }
    fn reopen_memory_impact(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.diagnosis_current_id().map(str::to_owned) else {
            return;
        };
        if self.memory_diagnosis.impact.busy || self.diagnosis_is_active() {
            return;
        }
        self.memory_diagnosis.impact.busy = true;
        let task = cx.background_executor().spawn(async move {
            let roots = archive_root(&id)?;
            let digest = SourceDigest::from_hex(&read_pointer(&roots)?)?;
            let path = roots.join(format!("{}.pftrace", digest.to_hex()));
            if std::fs::symlink_metadata(&path)
                .map_err(|e| e.to_string())?
                .is_symlink()
            {
                return Err("Archived impact trace is not a regular owned file.".into());
            }
            let data = load(path, None, Some(id), &CancellationToken::new())?;
            if data.session.source_digest() != digest {
                return Err("Archived impact trace bytes changed.".into());
            }
            Ok(data)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| this.publish_impact(Some(result), cx));
        })
        .detach();
        cx.notify();
    }

    pub(in crate::import::memory) fn import_memory_impact(&mut self, cx: &mut Context<Self>) {
        if self.memory_diagnosis.impact.busy {
            return;
        }
        let diagnosis = self.diagnosis_current_id().map(str::to_owned);
        self.memory_diagnosis.impact.busy = true;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                l(
                    self.language,
                    "Open a Perfetto trace for system impact",
                    "选择用于系统影响分析的 Perfetto 轨迹",
                )
                .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let result = match picker.await {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        let diagnosis = diagnosis.clone();
                        Some(
                            cx.background_executor()
                                .spawn(async move {
                                    load_attached(path, None, diagnosis, &CancellationToken::new())
                                })
                                .await,
                        )
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let _ = this.update(cx, |this, cx| this.publish_impact(result, cx));
        })
        .detach();
        cx.notify();
    }

    fn capture_memory_impact(&mut self, cx: &mut Context<Self>) {
        if self.memory_diagnosis.impact.busy
            || self.busy
            || self.diagnosis_is_active()
            || self.memory_live_comparison_running()
        {
            return;
        }
        let Some(target) = self.memory_capture.target().cloned() else {
            return;
        };
        let diagnosis = self.diagnosis_current_id().map(str::to_owned);
        self.memory_diagnosis.impact.busy = true;
        self.cancel.cancel();
        self.cancel = CancellationToken::new();
        self.generation += 1;
        self.busy = true;
        self.memory_capture.in_progress = true;
        let generation = self.generation;
        let cancel = self.cancel.clone();
        let task = cx.background_executor().spawn(async move {
            let root = root().map_err(|e| e.render(Language::English))?;
            let capture = transport::capture_impact_trace(&target, &root, &cancel)?;
            load_attached(
                capture.path.clone(),
                Some(Arc::new(capture)),
                diagnosis,
                &cancel,
            )
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.busy = false;
                    this.memory_capture.in_progress = false;
                    this.publish_impact(Some(result), cx);
                } else {
                    this.publish_impact(None, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn publish_impact(&mut self, result: Option<ImpactResult>, cx: &mut Context<Self>) {
        let ui = &mut self.memory_diagnosis.impact;
        ui.busy = false;
        if let Some(result) = result {
            match result {
                Ok(data) => {
                    ui.selected = data.origin.map(|(upid, _)| upid).or_else(|| {
                        data._capture.as_ref().and_then(|capture| {
                            if data.targets.truncated {
                                return None;
                            }
                            let mut matches = data.targets.targets.iter().filter(|t| {
                                t.pid == capture.target.pid
                                    && t.name.as_deref()
                                        == Some(capture.target.process_name.as_str())
                            });
                            let first = matches.next()?;
                            matches.next().is_none().then_some(first.upid)
                        })
                    });
                    ui.error = None;
                    ui.data = Some(data);
                    ui.clear_window_results();
                    ui.start = None;
                    ui.end = None;
                    ui.window_subscriptions.clear();
                }
                Err(error) => ui.error = Some(error),
            }
        }
        cx.notify();
    }

    fn query_memory_impact(&mut self, cx: &mut Context<Self>) {
        let current = self.diagnosis_current_id().map(str::to_owned);
        let ui = &mut self.memory_diagnosis.impact;
        if ui.busy {
            return;
        }
        let (Some(data), Some(upid)) = (&ui.data, ui.selected) else {
            return;
        };
        if current != data.diagnosis {
            return;
        }
        let data = data.clone();
        let parse = |input: Option<&Entity<InputState>>, fallback: i64| {
            let value = input
                .map(|input| input.read(cx).value())
                .unwrap_or_default();
            if value.trim().is_empty() {
                return Some(fallback);
            }
            value.trim().parse::<i64>().ok()
        };
        let (Some(start), Some(end)) = (
            parse(
                ui.start.as_ref(),
                data.origin
                    .and_then(|(_, window)| window)
                    .map_or(data.targets.start_ns, |w| w.start_ns),
            ),
            parse(
                ui.end.as_ref(),
                data.origin
                    .and_then(|(_, window)| window)
                    .map_or(data.targets.end_ns, |w| w.end_ns),
            ),
        ) else {
            ui.error = Some("Use integer nanoseconds in this trace's clock.".into());
            cx.notify();
            return;
        };
        if start < data.targets.start_ns || end > data.targets.end_ns || end <= start {
            ui.error = Some("Choose a non-empty window inside the trace bounds.".into());
            cx.notify();
            return;
        }
        // Trace Processor can report trace_end() equal to the last heap dump.
        // A blank end means through the end of the trace, unless it inherited
        // a user's explicit half-open heap selection. Do not drop that dump.
        let default_trace_end = data.origin.and_then(|(_, window)| window).is_none()
            && ui
                .end
                .as_ref()
                .is_none_or(|input| input.read(cx).value().trim().is_empty());
        let allocation_window = HeapProfileWindow {
            start_ns: start,
            end_ns: if default_trace_end {
                end.saturating_add(1)
            } else {
                end
            },
        };
        ui.busy = true;
        ui.error = None;
        ui.clear_window_results();
        let task = cx.background_executor().spawn(async move {
            let cancel = CancellationToken::new();
            let report = data.session.memory_impact(upid, start, end, &cancel);
            let rates = data
                .session
                .heap_allocation_rates(upid, allocation_window, &cancel)
                .map_err(|error| error.to_string());
            (report, rates)
        });
        cx.spawn(async move |this, cx| {
            let (result, rates) = task.await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.memory_diagnosis.impact;
                ui.busy = false;
                match result {
                    Ok(report) => ui.report = Some(report),
                    Err(error) => ui.error = Some(error.to_string()),
                }
                ui.allocation_rates = Some(rates);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn save_impact_retest(&mut self, cx: &mut Context<Self>) {
        let Some(run) = self.completed_retest_run() else {
            return;
        };
        let ui = &self.memory_diagnosis.impact;
        let (Some(data), Some(report), Some(profile)) = (&ui.data, &ui.report, &ui.retest_profile)
        else {
            return;
        };
        let profile = profile.read(cx).value().trim().to_owned();
        if ui.busy
            || data.diagnosis.as_deref() != Some(&run.id)
            || report.source_digest != data.session.source_digest()
            || ui.selected != Some(report.upid)
        {
            return;
        }
        if profile.is_empty() {
            self.memory_diagnosis.impact.error = Some(
                l(
                    self.language,
                    "Enter the shared collection profile ID first.",
                    "请先输入共同采集方案标识。",
                )
                .to_owned(),
            );
            cx.notify();
            return;
        }
        let expected = run.process.clone();
        let data = data.clone();
        let (upid, start_ns, end_ns) = (report.upid, report.start_ns, report.end_ns);
        let id = run.id.clone();
        self.memory_diagnosis.impact.error = None;
        self.diagnosis_retest_task(run, move || {
            if let Some(capture) = data._capture.as_ref()
                && (capture.target.serial != expected.serial || capture.target.pid != expected.pid
                    || capture.boot_id != expected.boot_id || capture.start_ticks != expected.start_ticks)
            {
                return Err("Recorded process instance does not match this diagnostic run.".into());
            }
            let digest = data.session.source_digest();
            let archive = archive_root(&id)?.join(format!("{}.pftrace", digest.to_hex()));
            if !std::fs::symlink_metadata(&archive).is_ok_and(|meta| meta.is_file())
                || SourceDigest::hash_file(&archive, aps_perfetto::MAX_TRACE_BYTES)? != digest
            {
                return Err("Open and archive this trace from the diagnostic session before saving a retest window.".into());
            }
            let evidence = data.session.memory_retest(upid, start_ns, end_ns, &CancellationToken::new())
                .map_err(|error| error.to_string())?;
            if evidence.pid != expected.pid || evidence.process_name.as_deref() != Some(&expected.process_name) {
                return Err("The trace PID and exact process name must match this run. Imported traces also require operator confirmation.".into());
            }
            let allocations = match evidence.allocations {
                RetestMetric::Observed(rows) => rows.into_iter().filter_map(|row| {
                    let bytes_per_second = row.bytes_per_second().round();
                    if bytes_per_second < 1.0 || bytes_per_second >= u64::MAX as f64 {
                        return None;
                    }
                    Some(AllocationRate { heap: row.heap_name, bytes_per_second: bytes_per_second as u64 })
                }).collect(),
                _ => Vec::new(),
            };
            let gc = match evidence.gc {
                RetestMetric::Observed(gc) => Some(GcObservation { events: gc.events, duration_ns: gc.covered_ns }),
                _ => None,
            };
            let frames = match evidence.frames {
                RetestMetric::Observed(rows) if rows.len() <= 32 => retest_layers(rows),
                _ => Vec::new(),
            };
            if allocations.is_empty() && gc.is_none() && frames.is_empty() {
                return Err("No eligible allocation, GC or actual-frame evidence in this trace window.".into());
            }
            Ok(ReviewUpdate::Trace(Some(TraceEvidence {
                digest: evidence.source_digest.to_hex(),
                protocol: profile,
                upid,
                window_start_ns: start_ns,
                window_duration_ns: (end_ns - start_ns) as u64,
                allocations, gc, frames,
            })))
        }, cx);
    }

    pub(in crate::import::memory) fn render_memory_impact(
        &mut self,
        window: &mut Window,
        colors: &studio::StudioColors,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = self.language;
        let active = self.diagnosis_is_active() || self.memory_live_comparison_running();
        let diagnosis = self.diagnosis_current_id().map(str::to_owned);
        let retest_run = self.completed_retest_run();
        let ui = &mut self.memory_diagnosis.impact;
        let mut pane = studio::card(colors)
            .child(studio::section_title(l(lang,"Trace system impact","轨迹系统影响"), colors))
            .child(studio::supporting(l(lang,
                "GC, reclaim, faults and main-thread states use one trace clock and one selected process instance. A diagnosis's host markers are not synchronized to this trace. Overlap is not causation.",
                "GC、回收、缺页与主线程状态使用同一条轨迹的时钟和所选进程实例。诊断会话的宿主标记未与轨迹同步；时间重叠不等于因果。"), colors))
            .child(div().flex().flex_wrap().gap_2()
                .child(toolbar_button("memory-impact-import", l(lang,"Open Perfetto trace","打开 Perfetto 轨迹"), !ui.busy, false, colors)
                    .on_click(cx.listener(|this, _, _, cx| this.import_memory_impact(cx))))
                .child(toolbar_button("memory-impact-reopen", l(lang,"Reopen attached trace","重开会话关联轨迹"), !ui.busy && !active && diagnosis.is_some(), false, colors)
                    .on_click(cx.listener(|this, _, _, cx| this.reopen_memory_impact(cx))))
                .child(toolbar_button("memory-impact-capture", l(lang,"Record impact trace (10 s)","录制系统影响轨迹（10 秒）"),
                    !ui.busy && !self.busy && !active && self.memory_capture.target().is_some(), false, colors)
                    .on_click(cx.listener(|this, _, _, cx| this.capture_memory_impact(cx)))));
        if ui.busy {
            pane = pane.child(studio::supporting(
                l(lang, "Reading trace evidence…", "正在读取轨迹证据…"),
                colors,
            ));
        }
        if let Some(error) = &ui.error {
            pane = pane.child(studio::selectable(error.clone()));
        }
        let Some(data) = ui
            .data
            .as_ref()
            .filter(|data| data.diagnosis == diagnosis)
            .cloned()
        else {
            return pane;
        };
        let bounds = &data.targets;
        let subscribe = ui.start.is_none() || ui.end.is_none();
        let start = ui
            .start
            .get_or_insert_with(|| {
                cx.new(|cx| {
                    InputState::new(window, cx).placeholder(format!(
                        "{} (ns)",
                        data.origin
                            .and_then(|(_, window)| window)
                            .map_or(bounds.start_ns, |w| w.start_ns)
                    ))
                })
            })
            .clone();
        let end = ui
            .end
            .get_or_insert_with(|| {
                cx.new(|cx| {
                    InputState::new(window, cx).placeholder(format!(
                        "{} (ns)",
                        data.origin
                            .and_then(|(_, window)| window)
                            .map_or(bounds.end_ns, |w| w.end_ns)
                    ))
                })
            })
            .clone();
        if subscribe {
            ui.window_subscriptions = [&start, &end]
                .into_iter()
                .map(|input| {
                    cx.subscribe(input, |this, _, event, cx| {
                        if matches!(event, InputEvent::Change) {
                            this.memory_diagnosis.impact.clear_window_results();
                            cx.notify();
                        }
                    })
                })
                .collect();
        }
        pane = pane
            .child(studio::supporting(format!("SHA-256: {}", data.session.source_digest().to_hex()), colors))
            .child(studio::supporting(l(lang,"Select the process instance (UPID), then a half-open time window. Blank inputs use the displayed defaults. When using the default trace end, rates include the final dump.","请选择进程实例（UPID）和左闭右开的时间窗。未填写时使用框内默认值；速率采用默认轨迹终点时包含最后一次转储。"), colors));
        if bounds.truncated {
            pane = pane.child(studio::supporting(
                l(
                    lang,
                    "The process list is bounded; some instances are omitted.",
                    "进程列表达到上限，部分实例未列出。",
                ),
                colors,
            ));
        }
        let mut processes = div().w_full().flex().flex_wrap().gap_2();
        for target in &bounds.targets {
            let upid = target.upid;
            processes = processes.child(
                toolbar_button(
                    ("memory-impact-upid", upid),
                    format!(
                        "{} · PID {} · UPID {upid}",
                        target.name.as_deref().unwrap_or("—"),
                        target.pid
                    ),
                    !ui.busy,
                    ui.selected == Some(upid),
                    colors,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let ui = &mut this.memory_diagnosis.impact;
                    if !ui.busy {
                        ui.selected = Some(upid);
                        ui.clear_window_results();
                        cx.notify();
                    }
                })),
            );
        }
        pane = pane.child(processes).child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .w(px(180.))
                        .child(Input::new(&start).disabled(ui.busy)),
                )
                .child(div().w(px(180.)).child(Input::new(&end).disabled(ui.busy)))
                .child(
                    toolbar_button(
                        "memory-impact-query",
                        l(lang, "Analyze window", "分析时间窗"),
                        !ui.busy && ui.selected.is_some(),
                        false,
                        colors,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.query_memory_impact(cx))),
                ),
        );
        if let Some(rates) = &ui.allocation_rates {
            pane = pane.child(render_allocation_rates(rates.as_ref(), lang, colors));
        }
        if let Some(report) = &ui.report {
            let start = report.start_ns;
            let path = data.path.clone();
            pane = pane
                .child(studio::supporting(
                    format!("UPID {} · [{}, {}) ns", report.upid, start, report.end_ns),
                    colors,
                ))
                .child(
                    toolbar_button(
                        "memory-impact-perfetto",
                        l(
                            lang,
                            "Open trace at window start",
                            "在 Perfetto 打开窗口起点",
                        ),
                        !ui.busy,
                        false,
                        colors,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Err(error) = this
                            .memory_viewer
                            .open(&path, Some(start), |url| cx.open_url(url))
                        {
                            this.memory_diagnosis.impact.error = Some(error);
                            cx.notify();
                        }
                    })),
                );
            if let Some(run) = retest_run {
                let matches = bounds.targets.iter().any(|target| {
                    target.upid == report.upid
                        && target.pid == run.process.pid
                        && target.name.as_deref() == Some(run.process.process_name.as_str())
                });
                if matches {
                    let profile = ui
                        .retest_profile
                        .get_or_insert_with(|| {
                            cx.new(|cx| {
                                InputState::new(window, cx).placeholder(l(
                                    lang,
                                    "Shared capture profile ID",
                                    "共同采集方案标识",
                                ))
                            })
                        })
                        .clone();
                    pane = pane.child(studio::supporting(l(lang,
                        "Save only after confirming this is the same run and a matching scene window. The profile ID is operator supplied; trace and host clocks are not aligned automatically.",
                        "仅在确认轨迹属于本轮且窗口对应同一操作后保存。采集方案由人工确认，不自动对齐轨迹和主机时钟。"
                    ), colors))
                    .child(div().flex().flex_wrap().gap_2().items_center()
                        .child(div().w(px(235.)).child(Input::new(&profile)))
                        .child(toolbar_button("memory-impact-save-retest",
                            l(lang, "Confirm run and save retest window", "确认本轮并保存复测窗口"),
                            !ui.busy, false, colors)
                            .on_click(cx.listener(|this, _, _, cx| this.save_impact_retest(cx)))));
                } else {
                    pane = pane.child(studio::supporting(l(lang,
                        "This trace target does not match the completed run's PID and process name.",
                        "此轨迹目标不匹配已完成会话的 PID 和进程名。"), colors));
                }
            }
            for signal in &report.signals {
                let name = signal_name(lang, signal.kind);
                let coverage = coverage_label(lang, signal.coverage);
                pane = pane.child(studio::supporting(
                    format!(
                        "{name} · {coverage} · {} {}",
                        signal.events.len(),
                        l(lang, "recorded events", "条记录")
                    ),
                    colors,
                ));
                if !signal.events.is_empty() {
                    let width = (report.end_ns - report.start_ns) as f64;
                    let ranges: Vec<_> = signal
                        .events
                        .iter()
                        .map(|event| {
                            (
                                ((event.start_ns - start) as f64 / width) as f32,
                                ((event.end_ns - start) as f64 / width) as f32,
                            )
                        })
                        .collect();
                    let line = colors.border;
                    let event_color = colors.accent;
                    pane = pane.child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                window.paint_quad(fill(bounds, line.alpha(0.33)));
                                for (a, b) in &ranges {
                                    let left = bounds.origin.x + bounds.size.width * *a;
                                    let right = bounds.origin.x + bounds.size.width * *b;
                                    let width = (right - left)
                                        .max(px(1.))
                                        .min(bounds.origin.x + bounds.size.width - left);
                                    if width > px(0.) {
                                        window.paint_quad(fill(
                                            Bounds::new(
                                                point(left, bounds.origin.y + px(2.)),
                                                size(width, px(8.)),
                                            ),
                                            event_color,
                                        ));
                                    }
                                }
                            },
                        )
                        .w_full()
                        .h(px(12.)),
                    );
                }
                for event in signal.events.iter().take(12) {
                    pane = pane.child(studio::selectable(format!(
                        "[{}, {}) ns · {}",
                        event.start_ns,
                        event.end_ns,
                        event.label.as_deref().unwrap_or("—")
                    )));
                }
                if signal.events.len() > 12 {
                    pane = pane.child(studio::supporting(
                        l(
                            lang,
                            "More events in the original trace.",
                            "更多事件请查看原始轨迹。",
                        ),
                        colors,
                    ));
                }
            }
        }
        let window_value = |input: &Entity<InputState>, default| {
            let value = input.read(cx).value();
            if value.trim().is_empty() {
                Some(default)
            } else {
                value.trim().parse::<i64>().ok()
            }
        };
        let defaults = data
            .origin
            .and_then(|(_, window)| window)
            .map_or((bounds.start_ns, bounds.end_ns), |w| (w.start_ns, w.end_ns));
        if let (Some(from), Some(to)) = (
            window_value(&start, defaults.0),
            window_value(&end, defaults.1),
        ) {
            pane = pane.child(self.render_graphics_memory(
                data.session.clone(),
                from,
                to,
                window,
                colors,
                cx,
            ));
        }
        pane
    }
}

fn retest_layers(rows: Vec<aps_perfetto::memory_retest::RetestFrames>) -> Vec<FrameObservation> {
    let mut matches = std::collections::BTreeMap::new();
    for row in rows {
        // SurfaceFlinger adds a runtime numeric ID to a Layer name. Strip
        // only that terminal suffix and reject a collision inside any run.
        let name = match row.layer_name.rsplit_once('#') {
            Some((base, id))
                if !base.is_empty() && !id.is_empty() && id.bytes().all(|c| c.is_ascii_digit()) =>
            {
                base
            }
            _ => row.layer_name.as_str(),
        };
        matches
            .entry(name.to_owned())
            .and_modify(|slot| *slot = None)
            .or_insert_with(|| {
                Some(FrameObservation {
                    layer: name.to_owned(),
                    frames: row.frames,
                    p95_duration_ns: row.p95_duration_ns,
                    dropped_frames: row.dropped_frames,
                })
            });
    }
    matches.into_values().flatten().collect()
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn retest_layer_scope_only_strips_a_unique_numeric_suffix() {
    use aps_perfetto::memory_retest::RetestFrames;
    let layer = |name: &str| RetestFrames {
        layer_name: name.into(),
        frames: 25,
        dropped_frames: 1,
        p95_duration_ns: 18_000_000,
    };
    let matched = retest_layers(vec![layer("App#10"), layer("App#note")]);
    assert_eq!(
        matched
            .iter()
            .map(|row| row.layer.as_str())
            .collect::<Vec<_>>(),
        ["App", "App#note"]
    );
    let collision = retest_layers(vec![layer("App#12"), layer("App#13"), layer("Other#3")]);
    assert_eq!(collision.len(), 1);
    assert_eq!(collision[0].layer, "Other");
}

fn render_allocation_rates(
    rates: Result<&HeapAllocationRates, &String>,
    lang: Language,
    colors: &studio::StudioColors,
) -> Div {
    let message = |en, zh| studio::supporting(l(lang, en, zh), colors);
    let mut pane = div().flex().flex_col().gap_1();
    let rates = match rates {
        Ok(rates) if rates.detected_loss => {
            return pane.child(message(
                "Sampled allocation rate unavailable: trace reports profiling or buffer loss.",
                "轨迹报告采样或缓冲区丢失，无法计算采样分配速率。",
            ));
        }
        Ok(rates) if rates.rows.is_empty() => {
            return pane.child(message(
                "No calculable sampled allocation rate for this process and window.",
                "此进程与时间窗没有可计算的采样分配速率。",
            ));
        }
        Ok(rates) => rates,
        Err(error) => {
            return pane
                .child(message(
                    "Sampled allocation rate unavailable.",
                    "无法计算采样分配速率。",
                ))
                .child(studio::selectable(error.clone()));
        }
    };
    pane = pane
        .child(studio::section_title(l(lang, "Sampled allocation rate · trace only", "采样分配速率 · 仅轨迹"), colors))
        .child(message(
            "Positive sampled allocation bytes after the first observed dump, divided by the recorded dump span per heap. Not PSS, a full allocation count, or aligned to diagnosis stages.",
            "每个堆以首个观测转储之后的正向采样分配字节除以转储跨度。不是 PSS 或全量分配，也不自动对齐诊断阶段。",
        ));
    for row in &rates.rows {
        let heap = if row.heap_name == "com.android.art" {
            l(lang, "Java / ART", "Java / ART")
        } else {
            &row.heap_name
        };
        let kib_per_second = row.bytes_per_second() / 1024.0;
        let rate = if kib_per_second < 0.01 {
            "<0.01".to_owned()
        } else {
            format!("{kib_per_second:.2}")
        };
        pane = pane.child(studio::selectable(format!(
            "{heap} · {rate} KiB/s · {} B · ({}, {}] ns",
            row.allocated_bytes, row.first_observation_ns, row.last_observation_ns,
        )));
    }
    if rates.truncated {
        pane = pane.child(message(
            "Some heaps are omitted from this bounded view.",
            "列表达到上限，部分堆未显示。",
        ));
    }
    pane
}

fn signal_name(lang: Language, signal: ImpactKind) -> &'static str {
    match signal {
        ImpactKind::GarbageCollection => l(
            lang,
            "Process GC activity (not stop-the-world duration)",
            "进程 GC 活动（非停顿总时长）",
        ),
        ImpactKind::ProcessReclaim => l(lang, "Process direct reclaim", "进程直接回收"),
        ImpactKind::SystemReclaim => l(lang, "System reclaim · context only", "系统回收 · 仅背景"),
        ImpactKind::PageFault => l(lang, "Process page faults", "进程缺页"),
        ImpactKind::Runnable => l(
            lang,
            "Main thread runnable · CPU scheduling",
            "主线程可运行 · CPU 调度",
        ),
        ImpactKind::IoWait => l(lang, "Main-thread I/O wait", "主线程 I/O 等待"),
        ImpactKind::LockWait => l(
            lang,
            "Main-thread observed lock wait",
            "主线程观测到的锁等待",
        ),
        ImpactKind::OtherWait => l(
            lang,
            "Main-thread other / unknown wait",
            "主线程其他／未知等待",
        ),
        ImpactKind::SystemIo => l(
            lang,
            "System block I/O · context only",
            "系统块 I/O · 仅背景",
        ),
        ImpactKind::MainRunning => l(lang, "Main thread running", "主线程运行"),
        ImpactKind::ActualFrame => l(lang, "Actual surface frame duration", "实际 Surface 帧耗时"),
    }
}

fn coverage_label(lang: Language, coverage: ImpactCoverage) -> &'static str {
    match coverage {
        ImpactCoverage::Unavailable => l(lang, "No evidence for this signal", "该信号无观测证据"),
        ImpactCoverage::NoEventsInWindow => l(
            lang,
            "Observed elsewhere; no recorded event in window",
            "轨迹其他位置有观测，本窗无记录",
        ),
        ImpactCoverage::Observed => l(lang, "Observed", "已观测"),
        ImpactCoverage::Truncated => l(lang, "Limited by event budget", "达到事件上限，结果不全"),
        ImpactCoverage::Incomplete => l(
            lang,
            "Known loss or incomplete events",
            "已知丢失或事件不完整",
        ),
    }
}

fn load(
    path: PathBuf,
    capture: Option<Arc<transport::CapturedTrace>>,
    diagnosis: Option<String>,
    cancel: &CancellationToken,
) -> ImpactResult {
    let tool = locate_trace_processor(cancel).map_err(|e| e.render(Language::English))?;
    let session = TraceSession::open(tool, &path, cancel).map_err(|error| error.to_string())?;
    let targets = session
        .memory_impact_targets_for_pid(capture.as_ref().map(|capture| capture.target.pid), cancel)
        .map_err(|error| error.to_string())?;
    Ok(Arc::new(ImpactData {
        path,
        session: Arc::new(session),
        targets,
        _capture: capture,
        diagnosis,
        origin: None,
    }))
}

pub(in crate::import::memory) fn archive_root(id: &str) -> Result<PathBuf, String> {
    if id.is_empty()
        || id.len() > 120
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        return Err("Invalid diagnostic session identifier.".into());
    }
    let mut parent = crate::settings_path()?;
    parent.pop();
    let archive = parent.join("memory-impact");
    let session = archive.join(id);
    for path in [&archive, &session] {
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err("Invalid impact archive directory.".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(session)
}

fn read_pointer(root: &Path) -> Result<String, String> {
    use std::io::Read;
    let path = root.join("attached.sha256");
    let meta = std::fs::symlink_metadata(&path)
        .map_err(|_| "No system impact trace attached to this session.")?;
    if !meta.is_file() || meta.len() != 64 {
        return Err("Invalid attached trace identity.".into());
    }
    let mut value = String::new();
    std::fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(65)
        .read_to_string(&mut value)
        .map_err(|e| e.to_string())?;
    Ok(value)
}

fn load_attached(
    path: PathBuf,
    capture: Option<Arc<transport::CapturedTrace>>,
    diagnosis: Option<String>,
    cancel: &CancellationToken,
) -> ImpactResult {
    let data = load(path, capture, diagnosis, cancel)?;
    let Some(id) = &data.diagnosis else {
        return Ok(data);
    };
    let destination = archive_root(id)?;
    aps_platform::create_private_directory(&destination).map_err(|e| e.to_string())?;
    let digest = data.session.source_digest();
    let target = destination.join(format!("{}.pftrace", digest.to_hex()));
    if !target.exists() {
        let temp = TempWorkspace::create(&destination).map_err(|e| e.to_string())?;
        let staged = temp.path().join("validated.pftrace");
        super::super::exports::write_verified_copy(&data.path, &staged, &digest.to_hex())?;
        match std::fs::hard_link(&staged, &target) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    if cancel.is_cancelled() {
        return Err("Trace attachment cancelled.".into());
    }
    if std::fs::symlink_metadata(&target)
        .map_err(|e| e.to_string())?
        .is_symlink()
        || SourceDigest::hash_file(&target, aps_perfetto::MAX_TRACE_BYTES)? != digest
    {
        return Err("Archived impact trace does not match its identity.".into());
    }
    // The open Trace Processor still owns the original path for this view.
    // Reopen always pins the separately verified archive copy.
    aps_platform::atomic_write(
        &destination.join("attached.sha256"),
        digest.to_hex().as_bytes(),
    )
    .map_err(|e| e.to_string())?;
    Ok(data)
}
