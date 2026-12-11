//! Real Native/ART traces and Android bitmap image dumps. Kept independently
//! from Java snapshot tabs: a heapprofd trace is never published as an HPROF.
use super::super::*;
use super::{capture::transport, state::MemoryViewMode, widgets::toolbar_button};
mod analysis_view;
mod callstack;
mod impact;
mod presentation;
use crate::import_timing::ImportTiming;
use aps_contracts::SourceDigest;
use aps_memory::bitmap::{
    BitmapCaptureProvenance, BitmapComparisonBlocked, BitmapDumpComparison,
    PNG_CAPTURE_CONFIGURATION, compare_bitmap_dumps,
};
use aps_perfetto::{
    TraceSession,
    heap_profile::{HeapProfileKind, HeapProfilePage, HeapProfileWindow},
};
use aps_platform::TempWorkspace;
pub(crate) use callstack::{OpenVerifiedArtSource, OpenVerifiedNativeSource};
pub(super) use impact::MemoryImpactUi;
pub(super) use impact::archive_root as retest_archive_root;
use std::{
    io::Write,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AdvancedMemoryKind {
    Native,
    Art,
    Bitmap,
}
impl AdvancedMemoryKind {
    fn view(self) -> MemoryViewMode {
        match self {
            Self::Native => MemoryViewMode::NativeHeap,
            Self::Art => MemoryViewMode::SampledArt,
            Self::Bitmap => MemoryViewMode::BitmapDump,
        }
    }
    fn profile(self) -> HeapProfileKind {
        if self == Self::Art {
            HeapProfileKind::Art
        } else {
            HeapProfileKind::Native
        }
    }
    /// Label of this kind's capture action while it is idle.
    fn capture_label(self) -> TextKey {
        match self {
            Self::Native => TextKey::MemoryPageCaptureNativeHeap,
            Self::Art => TextKey::MemoryAppRecordSampledArt,
            Self::Bitmap => TextKey::MemoryPageDumpBitmaps,
        }
    }
    fn filename(self) -> &'static str {
        match self {
            Self::Native => "native-heap.pftrace",
            Self::Art => "art-sampled.pftrace",
            Self::Bitmap => "bitmap-dump.zip",
        }
    }
}

pub(super) struct HeapDataset {
    pub path: PathBuf,
    pub session: Arc<TraceSession>,
    pub page: HeapProfilePage,
    pub pid: Option<u32>,
    analysis: Result<Arc<aps_perfetto::heap_profile::AllocationAnalysis>, String>,
    bounds: Option<HeapProfileWindow>,
    upid: Option<u64>,
    import_timing: ImportTiming,
    _capture: Option<Arc<transport::CapturedTrace>>,
}
pub(in crate::import) struct BitmapDataset {
    pub dump: aps_memory::bitmap::BitmapDump,
    provenance: Option<BitmapCaptureProvenance>,
    /// Result of comparing with the previous dump, including a blocked reason.
    comparison: Option<Result<BitmapDumpComparison, BitmapComparisonBlocked>>,
    previous_digest: Option<String>,
    /// Optional PSS sample taken around the dump; never inferred from images.
    pub memory: Option<transport::ProcessMemory>,
    import_timing: ImportTiming,
    _images: TempWorkspace,
    _capture: Option<Arc<transport::CapturedHeap>>,
}
impl BitmapDataset {
    pub(super) fn verified_comparison(&self) -> Option<&BitmapDumpComparison> {
        self.comparison.as_ref()?.as_ref().ok()
    }
}

#[derive(Default)]
pub(in crate::import) struct AdvancedMemoryUi {
    native: Option<Arc<HeapDataset>>,
    art: Option<Arc<HeapDataset>>,
    pub(in crate::import) bitmap: Option<Arc<BitmapDataset>>,
    selected_image: usize,
    /// Keeps the thumbnail gallery at the top for every newly captured dump.
    bitmap_scroll: ScrollHandle,
    stack: callstack::StackUi,
    analysis_ui: analysis_view::AnalysisUi,
}
impl AdvancedMemoryUi {
    fn heap(&self, kind: AdvancedMemoryKind) -> Option<&Arc<HeapDataset>> {
        if kind == AdvancedMemoryKind::Art {
            self.art.as_ref()
        } else {
            self.native.as_ref()
        }
    }

    pub(in crate::import) fn native_phase3_input(
        &self,
    ) -> Option<(
        String,
        aps_perfetto::heap_profile::HeapProfilePage,
        crate::import::memory::phase3::NativeHeapEvidenceCoverage,
    )> {
        let data = self.native.as_ref()?;
        let page = data.page.clone();
        let coverage = crate::import::memory::phase3::NativeHeapEvidenceCoverage {
            rows_loaded: page.rows.len() as u64,
            rows_included: page.rows.len() as u64,
            has_more: page.has_more,
            sampling_interval_bytes: None,
        };
        Some((page.source_digest.to_hex(), page, coverage))
    }
}

fn root() -> Result<PathBuf, UiText> {
    crate::settings_path()
        .ok()
        .and_then(|p| p.parent().map(|p| p.join("memory-captures")))
        .ok_or_else(|| TextKey::MemoryPageCaptureStorageUnavailable.into())
}
fn load_trace(
    path: PathBuf,
    kind: AdvancedMemoryKind,
    pid: Option<u32>,
    capture: Option<Arc<transport::CapturedTrace>>,
    started: Instant,
    cancel: &CancellationToken,
) -> Result<HeapDataset, UiText> {
    let session = Arc::new(
        TraceSession::open(locate_trace_processor(cancel)?, &path, cancel)
            .map_err(|e| UiText::from(e.to_string()))?,
    );
    let bounds = session.heap_profile_window(cancel).unwrap_or(None);
    let page = session
        .heap_profile(kind.profile(), pid, 0, 100, cancel)
        .map_err(|e| UiText::from(e.to_string()))?;
    let analysis = session
        .heap_allocation_analysis(kind.profile(), pid, None, None, cancel)
        .map(Arc::new)
        .map_err(|e| e.to_string());
    Ok(HeapDataset {
        path,
        session,
        page,
        pid,
        analysis,
        bounds,
        upid: None,
        import_timing: ImportTiming::completed(started),
        _capture: capture,
    })
}
fn load_bitmap(
    path: &Path,
    memory: Option<transport::ProcessMemory>,
    capture: Option<Arc<transport::CapturedHeap>>,
    started: Instant,
    cancel: &CancellationToken,
) -> Result<BitmapDataset, UiText> {
    let images = TempWorkspace::create(&root()?)
        .map_err(|_| UiText::from("Cannot create private bitmap image storage"))?;
    let dump = aps_memory::bitmap::extract_in_worker(
        &memory_worker_executable()?,
        path,
        images.path(),
        cancel,
    )?;
    Ok(BitmapDataset {
        dump,
        provenance: None,
        comparison: None,
        previous_digest: None,
        memory,
        import_timing: ImportTiming::completed(started),
        _images: images,
        _capture: capture,
    })
}
enum Loaded {
    Heap(Box<HeapDataset>),
    Bitmap(Box<BitmapDataset>),
}

impl ImportWorkspace {
    #[cfg(debug_assertions)]
    pub(in crate::import) fn allocation_debug_open(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = std::env::var_os("APS_ALLOCATION_TRACE") {
            let kind = if std::env::var("APS_ALLOCATION_KIND").as_deref() == Ok("art") {
                AdvancedMemoryKind::Art
            } else {
                AdvancedMemoryKind::Native
            };
            self.open_advanced_memory(PathBuf::from(path), kind, cx);
        }
    }
    pub(in crate::import) fn advanced_memory_import_duration_text(&self) -> Option<String> {
        let timing = match self.memory_state.view_mode {
            MemoryViewMode::NativeHeap => self
                .memory_advanced
                .native
                .as_ref()
                .map(|data| data.import_timing),
            MemoryViewMode::SampledArt => self
                .memory_advanced
                .art
                .as_ref()
                .map(|data| data.import_timing),
            MemoryViewMode::BitmapDump => self
                .memory_advanced
                .bitmap
                .as_ref()
                .map(|data| data.import_timing),
            _ => None,
        };
        timing.and_then(|timing| timing.text(self.language))
    }
    fn advanced_memory_ready_for(&self, kind: AdvancedMemoryKind) -> bool {
        self.kind == Destination::Memory
            && (!self.diagnosis_is_active()
                || (kind == AdvancedMemoryKind::Bitmap
                    && !self.diagnosis_heap_unavailable()
                    && self.bitmap_diagnosis_context().is_some()))
            && !self.busy
            && !self.export_busy
            && !self.memory_state.loading
            && !self.memory_state.instances_loading
            && !self.memory_state.detail_loading
            && !self.memory_state.comparison_loading
            && self.memory_state.dominator_loading.is_empty()
            && self.memory_capture.target().is_some()
    }
    pub(in crate::import) fn has_bitmap_dump(&self) -> bool {
        self.memory_advanced.bitmap.is_some()
    }
    pub(crate) fn capture_memory_active(&mut self, cx: &mut Context<Self>) {
        match self.memory_state.view_mode {
            MemoryViewMode::NativeHeap => {
                self.capture_advanced_memory(AdvancedMemoryKind::Native, cx)
            }
            MemoryViewMode::SampledArt => self.capture_advanced_memory(AdvancedMemoryKind::Art, cx),
            MemoryViewMode::BitmapDump => {
                self.capture_advanced_memory(AdvancedMemoryKind::Bitmap, cx)
            }
            _ => self.capture_memory_heap(cx),
        }
    }
    pub(in crate::import) fn close_advanced_memory(&mut self, cx: &mut Context<Self>) -> bool {
        let selected = matches!(
            self.memory_state.view_mode,
            MemoryViewMode::NativeHeap | MemoryViewMode::SampledArt | MemoryViewMode::BitmapDump
        );
        if !selected {
            return false;
        }
        self.cancel_work(cx);
        match self.memory_state.view_mode {
            MemoryViewMode::NativeHeap => {
                self.memory_advanced
                    .stack
                    .invalidate(AdvancedMemoryKind::Native);
                self.memory_advanced.native = None;
            }
            MemoryViewMode::SampledArt => {
                self.memory_advanced
                    .stack
                    .invalidate(AdvancedMemoryKind::Art);
                self.memory_advanced.art = None;
            }
            MemoryViewMode::BitmapDump => self.memory_advanced.bitmap = None,
            _ => {}
        }
        self.memory_state.view_mode = MemoryViewMode::Classes;
        cx.notify();
        true
    }
    pub(crate) fn capture_advanced_memory(
        &mut self,
        kind: AdvancedMemoryKind,
        cx: &mut Context<Self>,
    ) {
        if !self.advanced_memory_ready_for(kind) {
            self.notice = Some(TextKey::MemoryPageCaptureSelectTarget.into());
            cx.notify();
            return;
        }
        let target = self.memory_capture.target().unwrap().clone();
        let root = match root() {
            Ok(root) => root,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            }
        };
        self.cancel.cancel();
        self.cancel = CancellationToken::new();
        self.generation += 1;
        let generation = self.generation;
        let cancel = self.cancel.clone();
        self.busy = true;
        self.memory_capture.in_progress = true;
        // The phase watcher below must be able to observe this run's completion
        // even if another task changes `busy` before the result is published.
        let loaded = Arc::new(AtomicBool::new(false));
        let watcher_loaded = loaded.clone();
        self.error = None;
        self.notice = None;
        self.memory_state.error = None;
        self.memory_state.notice = None;
        self.memory_set_view_mode(kind.view(), cx);
        self.memory_state.loading_message = Some(
            self.language
                .text(if kind == AdvancedMemoryKind::Bitmap {
                    TextKey::MemoryLiveBitmapRecording
                } else {
                    TextKey::MemoryLiveRecording
                })
                .into(),
        );
        let task_target = target.clone();
        let bitmap_progress =
            (kind == AdvancedMemoryKind::Bitmap).then(transport::BitmapCaptureProgress::default);
        let bitmap_context = bitmap_progress
            .as_ref()
            .and_then(|_| self.bitmap_diagnosis_context());
        let task_progress = bitmap_progress.clone();
        let work = cx.background_executor().spawn(async move {
            match kind {
                AdvancedMemoryKind::Bitmap => {
                    let progress = task_progress.as_ref().expect("bitmap progress is present");
                    let owner = Arc::new(transport::capture_bitmap_heap_with_progress(
                        &task_target,
                        &root,
                        &cancel,
                        progress,
                    )?);
                    progress.set(transport::BitmapCapturePhase::Extracting);
                    // Only host-side loading/extraction is import work; device
                    // recording time is not part of this status metric.
                    Ok(Loaded::Bitmap(Box::new(load_bitmap(
                        &owner.path,
                        owner.memory,
                        Some(owner.clone()),
                        Instant::now(),
                        &cancel,
                    )?)))
                }
                _ => {
                    let owner = Arc::new(transport::capture_trace(
                        &task_target,
                        &root,
                        kind.profile(),
                        &cancel,
                    )?);
                    Ok(Loaded::Heap(Box::new(load_trace(
                        owner.path.clone(),
                        kind,
                        Some(task_target.pid),
                        Some(owner),
                        Instant::now(),
                        &cancel,
                    )?)))
                }
            }
        });
        if let Some(progress) = bitmap_progress {
            let executor = cx.background_executor().clone();
            cx.spawn(async move |this, cx| {
                let mut previous = transport::BitmapCapturePhase::Dumping;
                loop {
                    executor.timer(Duration::from_millis(150)).await;
                    let phase = progress.phase();
                    let done = this
                        .update(cx, |this, cx| {
                            if this.generation != generation
                                || !this.busy
                                || watcher_loaded.load(Ordering::Acquire)
                            {
                                return true;
                            }
                            if phase != previous {
                                this.memory_state.loading_message = Some(
                                    this.language
                                        .text(match phase {
                                            transport::BitmapCapturePhase::Dumping => {
                                                TextKey::MemoryLiveBitmapRecording
                                            }
                                            transport::BitmapCapturePhase::Transferring => {
                                                TextKey::MemoryLiveBitmapTransferring
                                            }
                                            transport::BitmapCapturePhase::Extracting => {
                                                TextKey::MemoryLiveBitmapExtracting
                                            }
                                        })
                                        .into(),
                                );
                                cx.notify();
                                previous = phase;
                            }
                            false
                        })
                        .unwrap_or(true);
                    if done {
                        break;
                    }
                }
            })
            .detach();
        }
        cx.spawn(async move |this, cx| {
            let mut result: Result<Loaded, UiText> = work.await;
            this.update(cx, |this, cx| {
                // This run owns the one capture slot until it publishes or the
                // workspace cancels it; a stale result must not reset a newer run.
                if this.generation != generation || this.memory_capture.target() != Some(&target) {
                    loaded.store(true, Ordering::Release);
                    return;
                }
                if let Ok(Loaded::Bitmap(data)) = &mut result
                    && let Some(capture) = &data._capture
                {
                    let process = aps_memory::diagnosis::DiagnosisProcess {
                        serial: capture.target.serial.clone(),
                        pid: capture.target.pid,
                        package_name: capture.target.package_name.clone(),
                        process_name: capture.target.process_name.clone(),
                        boot_id: capture.boot_id.clone(),
                        start_ticks: capture.start_ticks,
                    };
                    // Require the same diagnosis phase for the entire capture,
                    // and independently match the actual captured instance.
                    let phase = bitmap_context
                        .filter(|context| {
                            context.0 == process
                                && this.bitmap_diagnosis_context().as_ref() == Some(context)
                        })
                        .map(|(_, phase)| phase);
                    data.provenance = Some(BitmapCaptureProvenance {
                        process,
                        phase,
                        configuration: PNG_CAPTURE_CONFIGURATION,
                    });
                }
                this.memory_capture.in_progress = false;
                loaded.store(true, Ordering::Release);
                this.finish_advanced_memory(kind, result, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
    fn finish_advanced_memory(
        &mut self,
        kind: AdvancedMemoryKind,
        result: Result<Loaded, UiText>,
        cx: &mut Context<Self>,
    ) {
        self.busy = false;
        self.memory_state.loading_message = None;
        match result {
            Ok(Loaded::Heap(data)) => {
                self.memory_capture.in_progress = false;
                self.memory_advanced.stack.invalidate(kind);
                self.memory_advanced.analysis_ui.invalidate();
                if kind == AdvancedMemoryKind::Art {
                    self.memory_advanced.art = Some(Arc::new(*data));
                } else {
                    self.memory_advanced.native = Some(Arc::new(*data));
                }
                self.memory_set_view_mode(kind.view(), cx);
                self.notice = Some(TextKey::MemoryLivePublished.into());
            }
            Ok(Loaded::Bitmap(boxed)) => {
                // `in_progress` drops only after this result is published, so the
                // capture slot keeps this run and ends on the completed dump.
                let mut data = *boxed;
                self.memory_capture.in_progress = false;
                if let Some(previous) = self.memory_advanced.bitmap.as_ref() {
                    data.previous_digest = Some(previous.dump.source_digest.clone());
                    data.comparison = Some(compare_bitmap_dumps(
                        &previous.dump,
                        &data.dump,
                        previous.provenance.as_ref(),
                        data.provenance.as_ref(),
                    ));
                }
                self.memory_advanced.bitmap = Some(Arc::new(data));
                self.memory_advanced.selected_image = 0;
                self.memory_advanced
                    .bitmap_scroll
                    .set_offset(point(px(0.), px(0.)));
                self.memory_set_view_mode(MemoryViewMode::BitmapDump, cx);
                let dump = &self
                    .memory_advanced
                    .bitmap
                    .as_ref()
                    .expect("the new bitmap dump is published")
                    .dump;
                let summary = dump.summary();
                self.notice = Some(UiText::format(
                    TextKey::MemoryLiveBitmapPublished,
                    [
                        ("recorded", UiText::from(dump.recorded.to_string())),
                        ("discovered", UiText::from(dump.discovered.to_string())),
                        ("images", UiText::from(dump.images.len().to_string())),
                        ("omitted", UiText::from(dump.omitted.to_string())),
                        (
                            "bytes",
                            UiText::from(super::auxiliary::memory_bytes(summary.total_png_bytes)),
                        ),
                    ],
                ));
            }
            Err(error) => {
                self.memory_capture.in_progress = false;
                self.error = Some(error);
            }
        }
        cx.notify();
    }
    pub(crate) fn import_advanced_memory(
        &mut self,
        kind: AdvancedMemoryKind,
        cx: &mut Context<Self>,
    ) {
        if self.busy || self.export_busy {
            return;
        }
        let generation = self.generation;
        let view_mode = self.memory_state.view_mode;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.language.text(TextKey::MemoryLiveImport).into()),
        });
        cx.spawn(async move |this, cx| {
            let chosen = picker.await;
            this.update(cx, |this, cx| {
                if this.generation != generation || this.memory_state.view_mode != view_mode {
                    return;
                }
                if let Ok(Ok(Some(paths))) = chosen
                    && let Some(path) = paths.into_iter().next()
                {
                    this.open_advanced_memory(path, kind, cx);
                }
            })
            .ok();
        })
        .detach();
    }
    fn open_advanced_memory(
        &mut self,
        path: PathBuf,
        kind: AdvancedMemoryKind,
        cx: &mut Context<Self>,
    ) {
        if self.busy || self.export_busy {
            return;
        }
        let started = Instant::now();
        self.cancel.cancel();
        self.cancel = CancellationToken::new();
        self.generation += 1;
        let generation = self.generation;
        let cancel = self.cancel.clone();
        self.busy = true;
        self.error = None;
        self.notice = None;
        self.memory_state.error = None;
        self.memory_state.notice = None;
        let work = cx.background_executor().spawn(async move {
            if kind == AdvancedMemoryKind::Bitmap {
                load_bitmap(&path, None, None, started, &cancel)
                    .map(|dataset| Loaded::Bitmap(Box::new(dataset)))
            } else {
                load_trace(path, kind, None, None, started, &cancel)
                    .map(|dataset| Loaded::Heap(Box::new(dataset)))
            }
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.finish_advanced_memory(kind, result, cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
    fn page_advanced_memory(
        &mut self,
        kind: AdvancedMemoryKind,
        offset: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(data) = self.memory_advanced.heap(kind) else {
            return;
        };
        self.query_advanced_memory(kind, offset, data.upid, data.page.window, cx);
    }

    fn query_advanced_memory(
        &mut self,
        kind: AdvancedMemoryKind,
        offset: usize,
        upid: Option<u64>,
        window: Option<HeapProfileWindow>,
        cx: &mut Context<Self>,
    ) {
        if self.busy || self.export_busy {
            return;
        }
        let Some(data) = self.memory_advanced.heap(kind).cloned() else {
            return;
        };
        self.memory_advanced.analysis_ui.invalidate();
        self.cancel.cancel();
        self.cancel = CancellationToken::new();
        self.generation += 1;
        let generation = self.generation;
        let cancel = self.cancel.clone();
        self.busy = true;
        self.error = None;
        let task_data = data.clone();
        let work = cx.background_executor().spawn(async move {
            let page = task_data.session.heap_profile_in_window(
                kind.profile(),
                task_data.pid,
                upid,
                window,
                offset,
                100,
                &cancel,
            )?;
            let analysis = if task_data.upid == upid && task_data.page.window == window {
                task_data.analysis.clone()
            } else {
                task_data
                    .session
                    .heap_allocation_analysis(kind.profile(), task_data.pid, upid, window, &cancel)
                    .map(Arc::new)
                    .map_err(|e| e.to_string())
            };
            Ok::<_, aps_perfetto::PerfettoError>((page, analysis))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.busy = false;
                match result {
                    Ok((page, analysis)) => {
                        this.memory_advanced.stack.invalidate(kind);
                        let next = Arc::new(HeapDataset {
                            path: data.path.clone(),
                            session: data.session.clone(),
                            page,
                            pid: data.pid,
                            analysis,
                            bounds: data.bounds,
                            upid,
                            import_timing: data.import_timing,
                            _capture: data._capture.clone(),
                        });
                        if kind == AdvancedMemoryKind::Art {
                            this.memory_advanced.art = Some(next);
                        } else {
                            this.memory_advanced.native = Some(next);
                        }
                    }
                    Err(e) => this.error = Some(e.to_string().into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
    pub(crate) fn advanced_memory_export_enabled(&self, kind: AdvancedMemoryKind) -> bool {
        !self.busy
            && !self.export_busy
            && if kind == AdvancedMemoryKind::Bitmap {
                self.memory_advanced.bitmap.is_some()
            } else {
                self.memory_advanced.heap(kind).is_some()
            }
    }
    pub(crate) fn export_advanced_memory(
        &mut self,
        kind: AdvancedMemoryKind,
        cx: &mut Context<Self>,
    ) {
        if !self.advanced_memory_export_enabled(kind) {
            return;
        }
        let heap = self.memory_advanced.heap(kind).cloned();
        let bitmap = self.memory_advanced.bitmap.clone();
        let directory = aps_platform::home_directory().unwrap_or_else(|_| std::env::temp_dir());
        let picker = cx.prompt_for_new_path(&directory, Some(kind.filename()));
        self.export_busy = true;
        self.export_generation += 1;
        let generation = self.export_generation;
        cx.spawn(async move |this, cx| {
            let chosen = picker.await;
            let target = this
                .update(cx, |this, cx| {
                    if this.export_generation != generation {
                        return None;
                    }
                    match chosen {
                        Ok(Ok(Some(path))) => Some(path),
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
            let work = cx.background_executor().spawn(async move {
                if kind == AdvancedMemoryKind::Bitmap {
                    export_bitmap_bundle(
                        bitmap.ok_or("Bitmap session unavailable")?.as_ref(),
                        &target,
                    )
                } else {
                    let data = heap.ok_or("Heap trace unavailable")?;
                    let scratch = root().map_err(|_| "Temporary capture root unavailable")?;
                    reject_scratch_destination(Some(&scratch), &target)?;
                    reject_scratch_destination(
                        data._capture.as_ref().and_then(|c| c.path.parent()),
                        &target,
                    )?;
                    super::exports::write_verified_copy(
                        &data.path,
                        &target,
                        &data.page.source_digest.to_hex(),
                    )
                }
            });
            let result: Result<(), String> = work.await;
            this.update(cx, |this, cx| {
                if this.export_generation != generation {
                    return;
                }
                this.export_busy = false;
                match result {
                    Ok(()) => this.notice = Some(TextKey::MemoryLiveExported.into()),
                    Err(e) => this.error = Some(e.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
    pub(super) fn render_advanced_heap(
        &mut self,
        kind: AdvancedMemoryKind,
        window: &mut Window,
        colors: &studio::StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let language = self.language;
        let data = self.memory_advanced.heap(kind).cloned();
        let mut actions = self.advanced_actions(kind, colors, cx);
        if let Some(data) = &data {
            actions = actions.child(self.allocation_trace_details(data, colors));
        }
        if kind == AdvancedMemoryKind::Native {
            actions = actions
                .items_center()
                .gap(px(8.))
                .p(px(8.))
                .bg(colors.panel)
                .border_1()
                .border_color(colors.border)
                .rounded(px(6.));
        }
        let boundary = studio::supporting(
            language.text(if kind == AdvancedMemoryKind::Art {
                TextKey::MemoryLiveArtBoundary
            } else {
                TextKey::MemoryLiveNativeBoundary
            }),
            colors,
        );
        let mut page = studio::page_fill(colors).id("memory-advanced-heap");
        if kind == AdvancedMemoryKind::Native {
            let mut context = div()
                .id("native-allocation-context")
                .flex_shrink_0()
                .h_auto()
                .max_h(px(presentation::context_max_height(f32::from(
                    window.viewport_size().height,
                ))))
                .overflow_y_scrollbar()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(actions.flex_shrink_0())
                .child(boundary.px(px(8.)).py(px(4.)).flex_shrink_0());
            if let Some(data) = &data {
                context = context.child(
                    self.heap_window_controls(kind, data, window, colors, cx)
                        .flex_shrink_0(),
                );
                if let Ok(report) = &data.analysis {
                    context =
                        context.child(presentation::summary(&report.metrics, language, colors));
                }
            }
            page = page.gap(px(8.)).p(px(8.)).child(context);
        } else {
            page = page.child(actions).child(boundary);
            if let Some(data) = &data {
                page = page.child(self.heap_window_controls(kind, data, window, colors, cx));
            }
        }
        if let Some(data) = data {
            page = page.child(self.allocation_analysis_controls(kind, &data, colors, cx));
            let table = self.render_allocation_analysis(kind, &data, colors, cx);
            let offset = data.page.offset;
            page = page.child(table);
            if self.allocation_hotspots_visible() {
                page = page.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_1()
                        .child(
                            toolbar_button(
                                "heap-profile-prev",
                                language.text(TextKey::CommonPrevious),
                                !self.busy && offset > 0,
                                false,
                                colors,
                            )
                            .when(kind == AdvancedMemoryKind::Native, |button| {
                                presentation::action(
                                    button,
                                    !self.busy && offset > 0,
                                    false,
                                    colors,
                                )
                            })
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.page_advanced_memory(kind, offset.saturating_sub(100), cx)
                                },
                            )),
                        )
                        .child(
                            toolbar_button(
                                "heap-profile-next",
                                language.text(TextKey::CommonNext),
                                !self.busy && data.page.has_more,
                                false,
                                colors,
                            )
                            .when(kind == AdvancedMemoryKind::Native, |button| {
                                presentation::action(
                                    button,
                                    !self.busy && data.page.has_more,
                                    false,
                                    colors,
                                )
                            })
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.page_advanced_memory(kind, offset + 100, cx)
                                },
                            )),
                        )
                        .child(studio::supporting(
                            language.format(
                                TextKey::MemoryAllocationPage,
                                &[
                                    (
                                        "start",
                                        &(if data.page.rows.is_empty() {
                                            0
                                        } else {
                                            offset + 1
                                        }),
                                    ),
                                    ("end", &(offset + data.page.rows.len())),
                                ],
                            ),
                            colors,
                        )),
                );
            }
        } else if kind == AdvancedMemoryKind::Native {
            page = page.child(presentation::empty(language, colors, self.busy));
        } else {
            page = page.child(studio::supporting(
                language.text(TextKey::MemoryLiveNoSamples),
                colors,
            ));
        }
        page.into_any_element()
    }
    /// One capture slot per advanced evidence page. It starts the capture while
    /// idle and cancels it while one runs, so a page never shows capture and
    /// cancel side by side.
    pub(super) fn capture_action(
        &self,
        kind: AdvancedMemoryKind,
        colors: &studio::StudioColors,
        cx: &mut Context<Self>,
    ) -> Button {
        if self.busy {
            return toolbar_button(
                ("advanced-capture-cancel", kind as usize),
                self.language.text(TextKey::ImportCancelOperation),
                true,
                false,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.cancel_work(cx)));
        }
        toolbar_button(
            ("advanced-capture", kind as usize),
            self.language.text(kind.capture_label()),
            self.advanced_memory_ready_for(kind),
            false,
            colors,
        )
        .tooltip(self.memory_capture_tooltip())
        .on_click(cx.listener(move |this, _, _, cx| this.capture_advanced_memory(kind, cx)))
    }

    /// Opens the published Native heap trace in the official Perfetto UI. The
    /// button only exists once a capture or import produced a dataset.
    fn perfetto_action(&self, colors: &studio::StudioColors, cx: &mut Context<Self>) -> Button {
        let button = toolbar_button(
            "advanced-native-perfetto",
            self.language.text(TextKey::MemoryLiveOpenInPerfetto),
            self.memory_advanced.native.is_some() && !self.busy,
            false,
            colors,
        );
        presentation::action(
            button,
            self.memory_advanced.native.is_some() && !self.busy,
            false,
            colors,
        )
        .on_click(cx.listener(|this, _, _, cx| this.open_native_heap_in_perfetto(cx)))
    }

    /// Opens the official Perfetto UI with the Native heap trace over loopback.
    pub(crate) fn open_native_heap_in_perfetto(&mut self, cx: &mut Context<Self>) {
        let Some(data) = self.memory_advanced.native.as_ref() else {
            return;
        };
        let path = data.path.clone();
        match self.memory_viewer.open(&path, None, |url| cx.open_url(url)) {
            Ok(()) => self.error = None,
            Err(error) => self.error = Some(error.into()),
        }
        cx.notify();
    }

    /// Import and export for one advanced evidence view, plus the capture slot
    /// of pages that own it. ART samples still capture from the toolbar.
    fn advanced_actions(
        &self,
        kind: AdvancedMemoryKind,
        colors: &studio::StudioColors,
        cx: &mut Context<Self>,
    ) -> Div {
        let native = kind == AdvancedMemoryKind::Native;
        let import = toolbar_button(
            "advanced-memory-import",
            self.language.text(TextKey::MemoryLiveImport),
            !self.busy && !self.export_busy,
            false,
            colors,
        );
        let export = toolbar_button(
            "advanced-memory-export",
            self.language.text(TextKey::MemoryLiveExport),
            self.advanced_memory_export_enabled(kind),
            false,
            colors,
        );
        let row = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .child(
                import
                    .when(native, |button| {
                        presentation::action(button, !self.busy && !self.export_busy, false, colors)
                    })
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.import_advanced_memory(kind, cx)),
                    ),
            )
            .child(
                export
                    .when(native, |button| {
                        presentation::action(
                            button,
                            self.advanced_memory_export_enabled(kind),
                            false,
                            colors,
                        )
                    })
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.export_advanced_memory(kind, cx)),
                    ),
            );
        let row = row.child(
            self.capture_action(kind, colors, cx)
                .when(native, |button| {
                    presentation::action(
                        button,
                        self.busy || self.advanced_memory_ready_for(kind),
                        !self.busy,
                        colors,
                    )
                }),
        );
        if kind == AdvancedMemoryKind::Native {
            return row.child(self.perfetto_action(colors, cx));
        }
        row
    }
    pub(super) fn render_bitmap_dump(
        &mut self,
        colors: &studio::StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut page = studio::page_fill(colors)
            .id("memory-bitmap-image-dump")
            .child(self.advanced_actions(AdvancedMemoryKind::Bitmap, colors, cx))
            .child(studio::supporting(
                self.language.text(TextKey::MemoryLiveBitmapBoundary),
                colors,
            ));
        let Some(data) = self.memory_advanced.bitmap.clone() else {
            return page.into_any_element();
        };
        let dump = &data.dump;
        if let Some(capture) = &data._capture {
            page = page.child(studio::supporting(
                self.language.format(
                    TextKey::MemoryLiveTarget,
                    &[
                        ("process", &capture.target.process_name),
                        ("pid", &capture.target.pid),
                        ("serial", &capture.target.serial),
                    ],
                ),
                colors,
            ));
        }
        let summary = dump.summary();
        page = page.child(studio::supporting(
            self.language.format(
                TextKey::MemoryLiveBitmapSummary,
                &[
                    ("recorded", &dump.recorded),
                    ("discovered", &dump.discovered),
                    ("images", &dump.images.len()),
                    ("omitted", &dump.omitted),
                    (
                        "bytes",
                        &super::auxiliary::memory_bytes(summary.total_png_bytes),
                    ),
                ],
            ),
            colors,
        ));
        let mut cards = div().w_full().flex().flex_wrap().gap(px(4.));
        for (index, key, value) in [
            (
                0,
                TextKey::MemoryPageBitmapContentMemory,
                super::auxiliary::memory_bytes(summary.estimated_bitmap_bytes),
            ),
            (
                1,
                TextKey::MemoryPageBitmapPngStorage,
                super::auxiliary::memory_bytes(summary.total_png_bytes),
            ),
            (
                2,
                TextKey::MemoryPageBitmapAverageContent,
                super::auxiliary::memory_bytes(summary.average_bitmap_bytes),
            ),
            (
                3,
                TextKey::MemoryPageBitmapExportedImages,
                summary.exported_images.to_string(),
            ),
            (
                4,
                TextKey::MemoryPageBitmapUniqueImages,
                summary.unique_images.to_string(),
            ),
            (
                5,
                TextKey::MemoryPageBitmapDuplicateGroups,
                summary.duplicate_groups.to_string(),
            ),
        ] {
            cards = cards.child(
                studio::card(colors)
                    .id(("bitmap-summary", index as usize))
                    .flex_shrink_0()
                    .gap(px(2.))
                    .p(px(8.))
                    .child(studio::supporting(self.language.text(key), colors))
                    .child(
                        div()
                            .text_size(px(studio::FONT_BODY))
                            .text_color(colors.text)
                            .child(crate::studio::selectable(value)),
                    ),
            );
        }
        if let Some(largest) = summary.largest_image {
            cards = cards.child(
                studio::card(colors)
                    .id("bitmap-summary-largest")
                    .flex_shrink_0()
                    .gap(px(2.))
                    .p(px(8.))
                    .child(studio::supporting(
                        self.language.text(TextKey::MemoryPageBitmapLargestImage),
                        colors,
                    ))
                    .child(
                        div()
                            .text_size(px(studio::FONT_BODY))
                            .text_color(colors.text)
                            .child(crate::studio::selectable(format!(
                                "{}×{} · {}",
                                largest.width,
                                largest.height,
                                super::auxiliary::memory_bytes(largest.estimated_bytes)
                            ))),
                    ),
            );
        }
        if let Some(memory) = data.memory {
            for (index, key, value) in [
                (6, TextKey::MemoryPageBitmapTotalPss, memory.total_pss_bytes),
                (
                    7,
                    TextKey::MemoryPageBitmapJavaPss,
                    memory.java_heap_pss_bytes,
                ),
                (
                    8,
                    TextKey::MemoryPageBitmapNativePss,
                    memory.native_heap_pss_bytes,
                ),
            ] {
                let Some(value) = value else {
                    continue;
                };
                cards = cards.child(
                    studio::card(colors)
                        .id(("bitmap-summary", index as usize))
                        .flex_shrink_0()
                        .gap(px(2.))
                        .p(px(8.))
                        .child(studio::supporting(self.language.text(key), colors))
                        .child(
                            div()
                                .text_size(px(studio::FONT_BODY))
                                .text_color(colors.text)
                                .child(crate::studio::selectable(super::auxiliary::memory_bytes(
                                    value,
                                ))),
                        ),
                );
            }
            if let Some(native) = memory.native_heap_pss_bytes.filter(|native| *native > 0) {
                let ratio = summary.estimated_bitmap_bytes as f64 / native as f64 * 100.;
                cards = cards.child(
                    studio::card(colors)
                        .id(("bitmap-summary", 9usize))
                        .flex_shrink_0()
                        .gap(px(2.))
                        .p(px(8.))
                        .child(studio::supporting(
                            self.language.text(TextKey::MemoryPageBitmapNativeRatio),
                            colors,
                        ))
                        .child(
                            div()
                                .text_size(px(studio::FONT_BODY))
                                .text_color(colors.text)
                                .child(crate::studio::selectable(format!("{ratio:.1}%"))),
                        ),
                );
            }
        }
        page = page.child(cards);
        if let Some(comparison) = data.comparison.as_ref() {
            let mut card = studio::card(colors)
                .gap(px(2.))
                .child(studio::section_title(
                    self.language.text(TextKey::MemoryPageBitmapDumpComparison),
                    colors,
                ));
            match comparison {
                Ok(comparison) => {
                    card = card.child(studio::supporting(
                        self.language.format(
                            TextKey::MemoryPageBitmapDumpComparisonSummary,
                            &[
                                ("before", &comparison.before.exported_images),
                                ("before_discovered", &comparison.before.discovered),
                                ("after", &comparison.after.exported_images),
                                ("after_discovered", &comparison.after.discovered),
                                ("added", &comparison.added.len()),
                                ("removed", &comparison.removed.len()),
                                ("duplicates", &comparison.changed_duplicate_counts.len()),
                            ],
                        ),
                        colors,
                    ));
                    if !comparison.before.has_complete_coverage()
                        || !comparison.after.has_complete_coverage()
                    {
                        card = card.child(studio::supporting(
                            self.language.format(
                                TextKey::MemoryPageBitmapComparisonPartial,
                                &[
                                    ("before", &comparison.not_observed_before.len()),
                                    ("after", &comparison.not_observed_after.len()),
                                ],
                            ),
                            colors,
                        ));
                    }
                }
                Err(reason) => {
                    card = card.child(studio::supporting(
                        self.language.text(match reason {
                            BitmapComparisonBlocked::UnknownTarget => {
                                TextKey::MemoryPageBitmapUnknownTarget
                            }
                            BitmapComparisonBlocked::DifferentTarget => {
                                TextKey::MemoryPageBitmapDifferentTarget
                            }
                            BitmapComparisonBlocked::UnknownPhase => {
                                TextKey::MemoryPageBitmapUnknownPhase
                            }
                            BitmapComparisonBlocked::DifferentPhase => {
                                TextKey::MemoryPageBitmapDifferentPhase
                            }
                            BitmapComparisonBlocked::DifferentConfiguration => {
                                TextKey::MemoryPageBitmapDifferentConfiguration
                            }
                        }),
                        colors,
                    ));
                }
            }
            page = page.child(card);
        } else {
            page = page.child(studio::supporting(
                self.language.text(TextKey::MemoryPageBitmapUnknownPhase),
                colors,
            ));
        }
        let mut duplicates: std::collections::BTreeMap<&str, u64> =
            std::collections::BTreeMap::new();
        for image in &dump.images {
            *duplicates.entry(&image.sha256).or_default() += 1;
        }
        let mut grid = div()
            .id("bitmap-images-grid")
            .w_full()
            .flex()
            .flex_wrap()
            .content_start()
            .items_start()
            .flex_shrink_0()
            .gap(px(8.))
            .pr(px(12.));
        for (index, image) in dump.images.iter().enumerate() {
            let selected = self.memory_advanced.selected_image == index;
            grid = grid.child(
                Button::new(("bitmap-image", index))
                    .ghost()
                    .selected(selected)
                    .w(px(164.))
                    .h(px(166.))
                    .flex_shrink_0()
                    .p(px(6.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if selected {
                        colors.accent
                    } else {
                        colors.border
                    })
                    .bg(if selected {
                        colors.selected_row
                    } else {
                        colors.panel
                    })
                    .text_color(colors.text)
                    .accessibility_label(format!(
                        "#{}  {}×{}  {}",
                        image.index,
                        image.width,
                        image.height,
                        image_size(image.png_bytes)
                    ))
                    .child(
                        div()
                            .size_full()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .relative()
                                    .w_full()
                                    .h(px(112.))
                                    .flex_shrink_0()
                                    .overflow_hidden()
                                    .bg(colors.field)
                                    .child(
                                        img(image.path.clone())
                                            .absolute()
                                            .inset_0()
                                            .object_fit(ObjectFit::Contain)
                                            .size_full(),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(studio::FONT_SUPPORTING))
                                    .text_ellipsis()
                                    .child(format!(
                                        "#{}  {}×{}",
                                        image.index, image.width, image.height
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(studio::FONT_SUPPORTING))
                                    .text_color(colors.secondary_text)
                                    .text_ellipsis()
                                    .child(format!(
                                        "{} · dup ×{}",
                                        image_size(image.png_bytes),
                                        duplicates.get(image.sha256.as_str()).copied().unwrap_or(1)
                                    )),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.memory_advanced.selected_image = index;
                        cx.notify();
                    })),
            );
        }
        let selected_image = dump.images.get(self.memory_advanced.selected_image);
        let mut image_panel = div()
            .id("bitmap-images-panel")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .gap_1();
        if let Some(image) = selected_image {
            // Keep the strip non-scrollable: a horizontally scrollable row in
            // this column consumes the height of the gallery list below it.
            image_panel = image_panel.child(
                div()
                    .id("bitmap-image-metadata")
                    .w_full()
                    .flex_shrink_0()
                    .child(studio::supporting(
                        format!("{} · SHA-256 {}", image.array_id, image.sha256),
                        colors,
                    )),
            );
        }
        image_panel = image_panel.child(
            div()
                .id("bitmap-images-list")
                .flex_1()
                .w_full()
                .min_w_0()
                .min_h_0()
                .track_scroll(&self.memory_advanced.bitmap_scroll)
                .overflow_y_scrollbar()
                .child(grid),
        );
        let mut preview = div()
            .id("bitmap-image-preview")
            .w(px(320.))
            .max_w(relative(0.4))
            .flex_shrink_0()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_1();
        if let Some(image) = selected_image {
            preview = preview.child(
                div()
                    .relative()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .overflow_hidden()
                    .child(
                        img(image.path.clone())
                            .absolute()
                            .inset_0()
                            .object_fit(ObjectFit::Contain)
                            .size_full(),
                    ),
            );
        }
        page.child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .gap_2()
                .child(image_panel)
                .child(preview),
        )
        .into_any_element()
    }
}

/// Thumbnail PNG size at tile width. A raw byte count is unreadable in the
/// gallery, so tiles report KB and only switch to MB past a megabyte.
fn image_size(bytes: u64) -> String {
    const KB: f64 = 1024.;
    const MB: f64 = 1024. * 1024.;
    let value = bytes as f64;
    if value >= MB {
        format!("{:.1} MB", value / MB)
    } else {
        format!("{:.1} KB", value / KB)
    }
}

fn reject_scratch_destination(scratch: Option<&Path>, target: &Path) -> Result<(), String> {
    if let Some(scratch) = scratch {
        let source = scratch
            .canonicalize()
            .map_err(|_| "Scratch storage unavailable")?;
        let destination = target
            .parent()
            .ok_or("Export directory unavailable")?
            .canonicalize()
            .map_err(|_| "Export directory unavailable")?;
        if destination.starts_with(source) {
            return Err("Choose an export location outside temporary capture storage".into());
        }
    }
    Ok(())
}
fn export_bitmap_bundle(data: &BitmapDataset, target: &Path) -> Result<(), String> {
    let scratch = root().map_err(|_| "Temporary capture root unavailable")?;
    reject_scratch_destination(Some(&scratch), target)?;
    reject_scratch_destination(Some(data._images.path()), target)?;
    reject_scratch_destination(
        data._capture
            .as_ref()
            .and_then(|capture| capture.path.parent()),
        target,
    )?;
    if !target.is_absolute() {
        return Err("Select an absolute export path".into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(target)
        .map_err(|_| "Export exists or cannot be created; choose a new name")?;
    let result = (|| -> Result<(), String> {
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        let images=data.dump.images.iter().map(|i|serde_json::json!({"file":format!("images/bitmap-{}.png",i.index),"width":i.width,"height":i.height,"pngBytes":i.png_bytes,"sha256":i.sha256,"arrayId":i.array_id})).collect::<Vec<_>>();
        let target_identity=data._capture.as_ref().map(|capture|serde_json::json!({"serial":capture.target.serial,"pid":capture.target.pid,"package":capture.target.package_name,"process":capture.target.process_name,"bootId":capture.boot_id,"startTicks":capture.start_ticks}));
        let memory=data.memory.map(|memory|serde_json::json!({"totalPssBytes":memory.total_pss_bytes,"javaHeapPssBytes":memory.java_heap_pss_bytes,"nativeHeapPssBytes":memory.native_heap_pss_bytes}));
        let comparison = data.comparison.as_ref().map(|result| match result {
            Ok(comparison) => serde_json::json!({
                "previousSourceDigest": data.previous_digest,
                "beforeComplete": comparison.before.has_complete_coverage(),
                "afterComplete": comparison.after.has_complete_coverage(),
                "addedContentGroups": comparison.added.len(),
                "removedContentGroups": comparison.removed.len(),
                "notObservedBefore": comparison.not_observed_before.len(),
                "notObservedAfter": comparison.not_observed_after.len(),
                "changedDuplicateCounts": comparison.changed_duplicate_counts.len(),
            }),
            Err(reason) => serde_json::json!({
                "previousSourceDigest": data.previous_digest,
                "blocked": reason,
            }),
        });
        let manifest = serde_json::to_vec_pretty(&serde_json::json!({
            "captureTarget": target_identity,
            "captureProvenance": data.provenance,
            "memorySnapshot": memory,
            "format": "aps-android-bitmap-dump-v1",
            "sourceDigest": data.dump.source_digest,
            "recorded": data.dump.recorded,
            "discovered": data.dump.discovered,
            "omitted": data.dump.omitted,
            "completeCandidateCoverage": data.dump.summary().has_complete_coverage(),
            "comparison": comparison,
            "images": images,
        }))
        .map_err(|_| "Cannot encode bitmap manifest")?;
        zip.start_file("manifest.json", options)
            .map_err(|_| "Cannot start bitmap manifest")?;
        zip.write_all(&manifest)
            .map_err(|_| "Cannot write bitmap manifest")?;
        for image in &data.dump.images {
            let meta =
                std::fs::symlink_metadata(&image.path).map_err(|_| "Bitmap image unavailable")?;
            if meta.is_symlink()
                || !meta.is_file()
                || meta.len() != image.png_bytes
                || SourceDigest::hash_file(&image.path, 32 * 1024 * 1024)
                    .map_err(|_| "Cannot verify bitmap image")?
                    .to_hex()
                    != image.sha256
            {
                return Err("Bitmap image changed; export aborted".into());
            }
            zip.start_file(format!("images/bitmap-{}.png", image.index), options)
                .map_err(|_| "Cannot start bitmap image export")?;
            let mut source =
                std::fs::File::open(&image.path).map_err(|_| "Cannot open bitmap image")?;
            if std::io::copy(&mut source, &mut zip).map_err(|_| "Cannot copy bitmap image")?
                != image.png_bytes
            {
                return Err("Bitmap image changed during export".into());
            }
            if SourceDigest::hash_file(&image.path, 32 * 1024 * 1024)
                .map_err(|_| "Cannot verify bitmap image")?
                .to_hex()
                != image.sha256
            {
                return Err("Bitmap image changed during export".into());
            }
        }
        zip.finish()
            .map_err(|_| "Cannot finalize bitmap bundle")?
            .sync_all()
            .map_err(|_| "Cannot persist bitmap bundle")?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(target);
    }
    result
}

#[cfg(test)]
mod bitmap_grid_tests {
    fn bitmap_view_source() -> &'static str {
        include_str!("advanced.rs")
            .split("pub(super) fn render_bitmap_dump(")
            .nth(1)
            .unwrap()
            .split("fn reject_scratch_destination(")
            .next()
            .unwrap()
    }

    #[::core::prelude::v1::test]
    fn bitmap_grid_wraps_inside_a_bounded_vertical_scroll_viewport() {
        let source = bitmap_view_source();
        let grid = source
            .split("let mut grid =")
            .nth(1)
            .unwrap()
            .split("for (index, image)")
            .next()
            .unwrap();
        assert!(grid.contains(".flex_wrap()"));
        assert!(grid.contains(".content_start()"));
        assert!(grid.contains(".flex_shrink_0()"));
        let viewport = source
            .split(".id(\"bitmap-images-list\")")
            .nth(1)
            .unwrap()
            .split(".child(preview)")
            .next()
            .unwrap();
        for constraint in [
            ".flex_1()",
            ".w_full()",
            ".min_w_0()",
            ".min_h_0()",
            ".overflow_y_scrollbar()",
            ".child(grid)",
        ] {
            assert!(
                viewport.contains(constraint),
                "Missing grid constraint: {constraint}"
            );
        }
    }

    fn runtime_source(source: &'static str) -> &'static str {
        source.split("#[cfg(test)]").next().unwrap()
    }

    #[::core::prelude::v1::test]
    fn bitmap_capture_completion_clears_progress_and_publishes_its_result() {
        let advanced = runtime_source(include_str!("advanced.rs"));
        let publish = advanced
            .split("fn finish_advanced_memory(")
            .nth(1)
            .expect("finish_advanced_memory is defined")
            .split("fn import_advanced_memory(")
            .next()
            .expect("publish body is bounded");
        // A finished capture must leave the live state and state what it produced
        // instead of reverting to the idle recording action.
        assert!(publish.contains("self.memory_capture.in_progress = false;"));
        assert!(publish.contains("TextKey::MemoryLiveBitmapPublished"));
        assert!(!publish.contains("TextKey::MemoryLiveRecording"));
        let trigger = advanced
            .split("fn capture_advanced_memory(")
            .nth(1)
            .expect("capture entry point is defined")
            .split("fn finish_advanced_memory(")
            .next()
            .expect("capture body is bounded");
        // The result task keeps the slot until it publishes, and the phase
        // watcher must end on completion instead of polling a finished run.
        assert!(trigger.contains("this.finish_advanced_memory(kind, result, cx)"));
        assert!(trigger.contains("watcher_loaded.load(Ordering::Acquire)"));
        assert!(trigger.contains("AtomicBool::new(false)"));
    }

    #[::core::prelude::v1::test]
    fn all_evidence_pages_own_one_capture_slot_after_export_that_becomes_cancel() {
        // Recording is contextual to each evidence page, never task navigation.
        let toolbar = include_str!("toolbar.rs");
        assert!(!toolbar.contains("\"memory-dump-bitmaps\""));
        assert!(!toolbar.contains("\"memory-capture-native-heap\""));
        assert!(!toolbar.contains("\"memory-record-art-samples\""));
        let advanced = runtime_source(include_str!("advanced.rs"));
        let action = advanced
            .split("fn capture_action(")
            .nth(1)
            .unwrap()
            .split("fn advanced_actions(")
            .next()
            .unwrap();
        for marker in [
            "\"advanced-capture\"",
            "\"advanced-capture-cancel\"",
            "kind.capture_label()",
            "ImportCancelOperation",
            "this.cancel_work(cx)",
            "capture_advanced_memory(kind, cx)",
        ] {
            assert!(
                action.contains(marker),
                "Missing capture slot behaviour: {marker}"
            );
        }
        for label in [
            "Self::Native => TextKey::MemoryPageCaptureNativeHeap",
            "Self::Bitmap => TextKey::MemoryPageDumpBitmaps",
            "Self::Art => TextKey::MemoryAppRecordSampledArt",
        ] {
            assert!(advanced.contains(label), "Missing capture label: {label}");
        }
        // Import and export come first, then one capture/cancel slot for all kinds.
        let actions = advanced
            .split("fn advanced_actions(")
            .nth(1)
            .unwrap()
            .split("pub(super) fn render_bitmap_dump(")
            .next()
            .unwrap();
        assert!(
            actions.find("\"advanced-memory-import\"").unwrap()
                < actions.find("\"advanced-memory-export\"").unwrap()
        );
        assert!(
            actions.find("\"advanced-memory-export\"").unwrap()
                < actions
                    .find("self.capture_action(kind, colors, cx)")
                    .unwrap()
        );
        assert_eq!(
            actions
                .matches("self.capture_action(kind, colors, cx)")
                .count(),
            1
        );
        assert!(!actions.contains("\"advanced-memory-cancel\""));
        // The bitmap findings state shares that one slot instead of adding a
        // second capture or cancel button.
        let bitmap_findings = runtime_source(include_str!("auxiliary.rs"));
        assert!(bitmap_findings.contains("self.capture_action("));
        assert!(!bitmap_findings.contains("\"memory-bitmap-dump\""));
    }

    #[::core::prelude::v1::test]
    fn native_heap_opens_its_trace_in_the_official_perfetto_ui() {
        let advanced = runtime_source(include_str!("advanced.rs"));
        let action = advanced
            .split("fn perfetto_action(")
            .nth(1)
            .unwrap()
            .split("pub(crate) fn open_native_heap_in_perfetto(")
            .next()
            .unwrap();
        for marker in [
            "MemoryLiveOpenInPerfetto",
            "self.memory_advanced.native.is_some() && !self.busy",
            "this.open_native_heap_in_perfetto(cx)",
        ] {
            assert!(action.contains(marker), "Missing perfetto action: {marker}");
        }
        // The trace is served by the loopback viewer, never uploaded.
        let open = advanced
            .split("pub(crate) fn open_native_heap_in_perfetto(")
            .nth(1)
            .unwrap()
            .split("fn advanced_actions(")
            .next()
            .unwrap();
        for marker in [
            ".memory_viewer",
            ".open(&path, None, |url| cx.open_url(url))",
        ] {
            assert!(open.contains(marker), "Missing perfetto handoff: {marker}");
        }
        // Only the native page appends it, after its capture slot.
        let actions = advanced
            .split("fn advanced_actions(")
            .nth(1)
            .unwrap()
            .split("pub(super) fn render_bitmap_dump(")
            .next()
            .unwrap();
        let native_branch = actions
            .split("if kind == AdvancedMemoryKind::Native {")
            .nth(1)
            .unwrap();
        assert!(
            native_branch
                .trim_start()
                .starts_with("return row.child(self.perfetto_action(colors, cx));")
        );
        // The memory workspace owns its trace link, not a separate listener.
        let workspace = runtime_source(include_str!("../../import.rs"));
        assert!(
            workspace.contains("memory_viewer: crate::perfetto_viewer::ViewerServer::default()")
        );
    }

    #[::core::prelude::v1::test]
    fn bitmap_gallery_root_is_height_bounded_so_the_grid_is_laid_out() {
        let source = bitmap_view_source();
        // An auto-height page collapses every nested `flex_1` pane to zero, so
        // the gallery root must remain a bounded flex item.
        assert!(source.contains("studio::page_fill(colors)"));
        assert!(!source.contains(".h_auto()"));
        // A horizontally scrolling metadata strip consumes the height of the
        // gallery list that follows it, so the strip stays a plain text row.
        let metadata = source
            .split(".id(\"bitmap-image-metadata\")")
            .nth(1)
            .unwrap()
            .split(".id(\"bitmap-images-list\")")
            .next()
            .unwrap();
        assert!(!metadata.contains("overflow_x_scrollbar"));
    }

    #[::core::prelude::v1::test]
    fn bitmap_dump_renders_content_summary_duplicates_and_comparison() {
        let source = bitmap_view_source();
        for marker in [
            "dump.summary()",
            "MemoryPageBitmapContentMemory",
            "MemoryPageBitmapPngStorage",
            "MemoryPageBitmapAverageContent",
            "MemoryPageBitmapExportedImages",
            "MemoryPageBitmapUniqueImages",
            "MemoryPageBitmapDuplicateGroups",
            "MemoryPageBitmapLargestImage",
            "MemoryPageBitmapDumpComparisonSummary",
            "MemoryPageBitmapTotalPss",
            "MemoryPageBitmapNativeRatio",
            ".comparison.as_ref()",
            "duplicates.get(image.sha256.as_str())",
        ] {
            assert!(source.contains(marker), "Missing bitmap evidence: {marker}");
        }
        let publication = include_str!("advanced.rs");
        assert!(publication.contains("data.comparison = Some(compare_bitmap_dumps("));
        assert!(publication.contains("previous.provenance.as_ref()"));
        assert!(publication.contains("data.provenance.as_ref()"));
    }

    #[::core::prelude::v1::test]
    fn bitmap_tiles_label_sizes_in_kb_and_never_raw_bytes() {
        // The gallery is a picture list: a five digit byte count is noise at
        // tile width, so a tile reports KB and only switches to MB past a
        // megabyte.
        use super::image_size;
        assert_eq!(image_size(512), "0.5 KB");
        assert_eq!(image_size(40 * 1024), "40.0 KB");
        assert_eq!(image_size(3 * 1024 * 1024), "3.0 MB");
        let tile = bitmap_view_source()
            .split("Button::new((\"bitmap-image\", index))")
            .nth(1)
            .unwrap()
            .split("let mut preview =")
            .next()
            .unwrap();
        assert!(tile.contains("image_size(image.png_bytes)"));
        assert!(!tile.contains("{} B"));
    }

    #[::core::prelude::v1::test]
    fn bitmap_tiles_keep_fixed_thumbnails_and_selected_image_preview() {
        let source = bitmap_view_source();
        let tile = source
            .split("Button::new((\"bitmap-image\", index))")
            .nth(1)
            .unwrap()
            .split("let mut preview =")
            .next()
            .unwrap();
        for constraint in [
            ".w(px(164.))",
            ".h(px(166.))",
            ".h(px(112.))",
            ".flex_shrink_0()",
            ".relative()",
            ".absolute()",
            ".inset_0()",
            ".object_fit(ObjectFit::Contain)",
            ".selected(selected)",
            ".accessibility_label(",
            "this.memory_advanced.selected_image = index;",
        ] {
            assert!(
                tile.contains(constraint),
                "Missing tile behavior: {constraint}"
            );
        }
        let panel = source.split("let mut image_panel =").nth(1).unwrap();
        assert!(
            panel.find("bitmap-image-metadata").unwrap()
                < panel.find("bitmap-images-list").unwrap()
        );
        let preview = source.split("let mut preview =").nth(1).unwrap();
        assert!(!preview.contains("bitmap-image-metadata"));
        assert!(source.contains("dump.images.get(self.memory_advanced.selected_image)"));
        assert!(source.contains("image.array_id, image.sha256"));
        for constraint in [
            ".relative()",
            ".flex_1()",
            ".absolute()",
            ".inset_0()",
            ".object_fit(ObjectFit::Contain)",
            ".size_full()",
        ] {
            assert!(
                preview.contains(constraint),
                "Missing preview constraint: {constraint}"
            );
        }
    }
}

#[cfg(test)]
mod import_timing_tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn advanced_views_do_not_export_a_retained_java_heap_as_ai_evidence() {
        for language in [Language::English, Language::SimplifiedChinese] {
            let mut workspace = ImportWorkspace::new(Destination::Memory, language);
            for view in [
                MemoryViewMode::NativeHeap,
                MemoryViewMode::SampledArt,
                MemoryViewMode::BitmapDump,
            ] {
                workspace.memory_state.view_mode = view;
                assert_eq!(
                    workspace.memory_analysis_request().err().as_deref(),
                    Some(language.text(TextKey::MemoryLiveAiUnavailable))
                );
            }
        }
    }

    #[::core::prelude::v1::test]
    fn advanced_views_never_reuse_a_java_snapshot_import_duration() {
        let mut workspace = ImportWorkspace::new(Destination::Memory, Language::English);
        workspace.import_duration = Some(Duration::from_secs(9));
        for view in [
            MemoryViewMode::NativeHeap,
            MemoryViewMode::SampledArt,
            MemoryViewMode::BitmapDump,
        ] {
            workspace.memory_state.view_mode = view;
            assert_eq!(workspace.advanced_memory_import_duration_text(), None);
        }
    }

    #[::core::prelude::v1::test]
    fn advanced_import_clocks_are_post_selection_and_preserved_on_paging() {
        let source = include_str!("advanced.rs");
        let open = source
            .split("fn open_advanced_memory(")
            .nth(1)
            .unwrap()
            .split("fn page_advanced_memory(")
            .next()
            .unwrap();
        let open: String = open.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(
            open.find("letstarted=Instant::now();").unwrap()
                < open.find("background_executor()").unwrap()
        );
        assert!(open.contains("load_bitmap(&path,None,None,started,&cancel)"));
        assert!(open.contains("load_trace(path,kind,None,None,started,&cancel)"));
        let page = source
            .split("fn page_advanced_memory(")
            .nth(1)
            .unwrap()
            .split("fn advanced_memory_export_enabled(")
            .next()
            .unwrap();
        let page: String = page.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(page.contains("import_timing:data.import_timing"));
        assert!(!page.contains("ImportTiming::completed"));
        let capture = source
            .split("fn capture_advanced_memory(")
            .nth(1)
            .unwrap()
            .split("fn finish_advanced_memory(")
            .next()
            .unwrap();
        let capture: String = capture.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(
            capture.find("capture_bitmap_heap_with_progress(").unwrap()
                < capture.find("load_bitmap(").unwrap()
        );
        assert!(capture.find("capture_trace(").unwrap() < capture.find("load_trace(").unwrap());
        assert!(capture.contains("Some(owner),Instant::now(),&cancel"));
    }
}
