//! Independent, process-bound comprehensive capture and offline manifest page.
use super::super::*;
use super::capture::transport::{self, HeapCaptureTarget, diagnosis::DiagnosisProbe};
use super::widgets::toolbar_button;
use crate::studio::StudioColors;
use aps_memory::comprehensive::{
    self as model, CaptureInterval, CaptureState, ComprehensiveSession, MemoryChannel,
};
use aps_platform::CancellationToken;
use aps_ui_foundation::{Language, TextKey};
use gpui_kit::{prelude::*, *};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

mod measurements;

#[derive(Clone)]
struct Options {
    heap: bool,
    native: bool,
    art: bool,
    bitmap: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            heap: true,
            native: true,
            art: true,
            bitmap: true,
        }
    }
}
#[derive(Default)]
pub(in crate::import) struct ComprehensiveUi {
    session: Option<Arc<ComprehensiveSession>>,
    root: Option<PathBuf>,
    busy: bool,
    error: Option<String>,
    generation: u64,
    cancel: Option<CancellationToken>,
    options: Options,
    selected: Option<MemoryChannel>,
    measurements: Option<Arc<measurements::Measurements>>,
    measurements_loading: Option<String>,
    detail: Option<DetailView>,
    show_raw: bool,
}
impl Drop for ComprehensiveUi {
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
    }
}
struct DetailRow {
    label: String,
    value: String,
}
struct DetailSection {
    title: String,
    rows: Vec<DetailRow>,
}
struct DetailView {
    sections: Vec<DetailSection>,
    raw_lines: Vec<String>,
}
fn format_mib(value: Option<u64>, language: Language) -> String {
    value.map_or_else(
        || localized(language, "unknown", "未知").to_owned(),
        measurements::mib_value,
    )
}
fn detail_section(
    title: impl Into<String>,
    rows: impl IntoIterator<Item = (String, String)>,
) -> DetailSection {
    DetailSection {
        title: title.into(),
        rows: rows
            .into_iter()
            .map(|(label, value)| DetailRow { label, value })
            .collect(),
    }
}

fn graphics_accounting(language: Language) -> DetailSection {
    detail_section(
        language.text(TextKey::MemoryComprehensiveGraphicsAccounting),
        [
            (
                TextKey::MemoryComprehensiveGraphicsSameSource,
                TextKey::MemoryComprehensiveGraphicsSameSourceNote,
            ),
            (
                TextKey::MemoryComprehensiveGraphicsOverlap,
                TextKey::MemoryComprehensiveGraphicsOverlapNote,
            ),
            (
                TextKey::MemoryComprehensiveGraphicsPrecision,
                TextKey::MemoryComprehensiveGraphicsPrecisionNote,
            ),
            (
                TextKey::MemoryComprehensiveGraphicsCoverage,
                TextKey::MemoryComprehensiveGraphicsCoverageNote,
            ),
        ]
        .into_iter()
        .map(|(label, note)| {
            (
                language.text(label).to_owned(),
                language.text(note).to_owned(),
            )
        }),
    )
}

fn graphics_accounting_notes(language: Language, colors: &StudioColors) -> Div {
    let section = graphics_accounting(language);
    div()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(crate::studio::section_title(section.title, colors))
        .children(
            section.rows.into_iter().map(|row| {
                crate::studio::supporting(format!("{}: {}", row.label, row.value), colors)
            }),
        )
}

fn localized(language: Language, en: &'static str, zh: &'static str) -> &'static str {
    if language.resolved() == Language::SimplifiedChinese {
        zh
    } else {
        en
    }
}
fn channel_label(channel: MemoryChannel, language: Language) -> &'static str {
    match channel {
        MemoryChannel::Java => localized(language, "Java heap", "Java 堆"),
        MemoryChannel::Native => localized(language, "Native heap", "Native 堆"),
        MemoryChannel::Bitmap => localized(language, "Bitmap heap", "Bitmap 堆"),
        MemoryChannel::Graphics => localized(language, "Graphics", "图形"),
        MemoryChannel::Art => localized(language, "ART", "ART"),
        MemoryChannel::Threads => localized(language, "Threads", "线程"),
        MemoryChannel::DirectBuffer => localized(language, "Direct buffers", "直接缓冲区"),
        MemoryChannel::JniCpp => localized(language, "JNI / C++", "JNI / C++"),
        MemoryChannel::Sqlite => localized(language, "SQLite", "SQLite"),
        MemoryChannel::MediaCamera => localized(language, "Media / Camera", "媒体 / 相机"),
        MemoryChannel::WebView => localized(language, "WebView", "WebView"),
        MemoryChannel::MapsSmaps => localized(language, "Maps / smaps", "Maps / smaps"),
    }
}
fn state_label(state: CaptureState, language: Language) -> &'static str {
    match state {
        CaptureState::Captured => localized(language, "Captured", "已采集"),
        CaptureState::Partial => localized(language, "Partial evidence", "部分证据"),
        CaptureState::PermissionDenied => localized(language, "Permission denied", "权限不足"),
        CaptureState::Unsupported => localized(language, "Unsupported", "不支持"),
        CaptureState::Unavailable => localized(language, "Unavailable", "不可用"),
        CaptureState::Failed => localized(language, "Failed", "失败"),
        CaptureState::Cancelled => localized(language, "Cancelled", "已取消"),
        CaptureState::NotRequested => localized(language, "Not requested", "未请求"),
    }
}
fn evidence_count(count: usize, language: Language) -> String {
    if language.resolved() == Language::SimplifiedChinese {
        format!("{count} 份证据")
    } else {
        format!("{count} evidence files")
    }
}
fn detail_lines(text: &str) -> Div {
    let mut content = div().flex().flex_col().gap(px(2.));
    for line in text.lines() {
        content = content.child(div().child(line.to_owned()));
    }
    content
}
fn storage() -> Result<PathBuf, String> {
    let settings = crate::settings_path()?;
    let root = settings
        .parent()
        .ok_or("Settings directory is unavailable")?
        .join("memory-comprehensive");
    aps_platform::create_private_directory(&root).map_err(|e| e.to_string())?;
    Ok(root)
}
fn elapsed(start: Instant) -> u64 {
    start.elapsed().as_millis().min(u64::MAX as u128) as u64
}
fn state(
    session: &mut ComprehensiveSession,
    channel: MemoryChannel,
    value: CaptureState,
    detail: String,
) {
    let row = session
        .channels
        .iter_mut()
        .find(|c| c.channel == channel)
        .expect("all channels");
    let was_partial = row.state == CaptureState::Partial;
    row.state = if (was_partial && value == CaptureState::Captured)
        || (!row.artifacts.is_empty()
            && !matches!(value, CaptureState::Captured | CaptureState::Partial))
    {
        CaptureState::Partial
    } else {
        value
    };
    let detail = match row.detail.take() {
        Some(previous) if was_partial && previous != detail => format!("{previous}; {detail}"),
        _ => detail,
    };
    row.detail = Some(detail.chars().take(1000).collect());
}
fn retain(source: &Path, destination: &Path, cancel: &CancellationToken) -> Result<(), String> {
    let metadata = fs::symlink_metadata(source).map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > model::MAX_ARTIFACT_BYTES {
        return Err("Artifact exceeds session limit or is not a regular file".into());
    }
    let mut input = fs::File::open(source).map_err(|e| e.to_string())?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
        .map_err(|e| e.to_string())?;
    let mut total = 0u64;
    let mut buffer = [0u8; 65536];
    loop {
        if cancel.is_cancelled() {
            return Err("Capture cancelled".into());
        }
        let count = input.read(&mut buffer).map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        total += count as u64;
        if total > model::MAX_ARTIFACT_BYTES {
            return Err("Artifact grew beyond session limit".into());
        }
        output
            .write_all(&buffer[..count])
            .map_err(|e| e.to_string())?;
    }
    output.sync_all().map_err(|e| e.to_string())
}
fn capture(
    target: HeapCaptureTarget,
    options: Options,
    cancel: CancellationToken,
) -> Result<(ComprehensiveSession, PathBuf), String> {
    let id = format!(
        "memory-{}-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
        std::process::id()
    );
    let root = storage()?.join(&id);
    fs::create_dir(&root).map_err(|e| e.to_string())?;
    aps_platform::create_private_directory(&root.join("artifacts")).map_err(|e| e.to_string())?;
    let probe = DiagnosisProbe::open(target.clone(), &root, &cancel)?;
    let start = Instant::now();
    let mut session = ComprehensiveSession::new(
        id,
        probe.process(),
        CaptureInterval {
            start_ms: 0,
            end_ms: 0,
        },
    )?;
    let raw = transport::comprehensive::capture_process_observations(&probe, &cancel)?;
    session.verify_process(&raw.process)?;
    session.interval.end_ms = elapsed(start);
    for row in &mut session.channels {
        row.state = CaptureState::Unavailable;
        row.detail = Some("No usable observation was returned for this source".into());
    }
    for (index, artifact) in raw.artifacts.into_iter().enumerate() {
        let channel = if artifact.source == "task_inventory" || artifact.source.starts_with("task_")
        {
            MemoryChannel::Threads
        } else if artifact.source == "proc_maps" || artifact.source == "proc_smaps" {
            MemoryChannel::MapsSmaps
        } else {
            MemoryChannel::Java
        };
        match artifact.result {
            Ok(text) => {
                if artifact.source == "meminfo" {
                    match super::live_compare::meminfo::parse_meminfo(
                        &text,
                        target.pid,
                        &target.process_name,
                    ) {
                        Ok(parsed) => {
                            for (key, value) in &parsed.metrics {
                                session.observations.push(format!(
                                    "meminfo {:?} / {} / {} = {} {:?}",
                                    key.section, key.category, key.measure, value, key.unit
                                ));
                            }
                            for derived in [
                                MemoryChannel::Graphics,
                                MemoryChannel::Sqlite,
                                MemoryChannel::Art,
                                MemoryChannel::Native,
                                MemoryChannel::WebView,
                            ] {
                                let present = parsed.metrics.keys().any(|key| match derived {
                                    MemoryChannel::Graphics => {
                                        measurements::is_graphics_metric(key)
                                    }
                                    MemoryChannel::Sqlite => {
                                        key.section
                                            == super::live_compare::meminfo::MetricSection::Sql
                                    }
                                    MemoryChannel::Art => {
                                        key.category.contains("Dalvik")
                                            || key.category.contains(".art")
                                            || key.category.contains("JIT")
                                    }
                                    MemoryChannel::Native => key.category == "Native Heap",
                                    MemoryChannel::WebView => {
                                        key.category.to_ascii_lowercase().contains("webview")
                                    }
                                    _ => false,
                                });
                                if present {
                                    let path =
                                        format!("artifacts/meminfo-{}.txt", derived as usize);
                                    fs::write(root.join(&path), text.as_bytes())
                                        .map_err(|e| e.to_string())?;
                                    session.add_artifact(
                                        &root,
                                        derived,
                                        &path,
                                        CaptureInterval {
                                            start_ms: artifact.started_ms,
                                            end_ms: artifact.ended_ms,
                                        },
                                    )?;
                                    state(&mut session, derived, CaptureState::Partial, "Per-process meminfo fields only; not complete resource ownership, heap allocations or renderer attribution".into());
                                }
                            }
                        }
                        Err(error) => session
                            .observations
                            .push(format!("meminfo parse failed: {error}")),
                    }
                }
                let parsed = match artifact.source.as_str() {
                    "proc_smaps" => model::parse_smaps(&text).map(|p| {
                        session.accounting = Some(p.accounting);
                        session.observations.extend(p.observations);
                    }),
                    "proc_maps" => model::parse_maps(&text).map(|p| {
                        session.observations.extend(p.observations);
                    }),
                    name if name.starts_with("task_") && name.ends_with("_status") => {
                        model::parse_thread_status(&text).and_then(|thread| {
                            if thread.tgid != session.process.pid {
                                return Err("Thread does not belong to selected process".into());
                            }
                            session.threads.push(thread);
                            Ok(())
                        })
                    }
                    _ => Ok(()),
                };
                let parse_failed = parsed.is_err();
                if let Err(error) = parsed {
                    session
                        .observations
                        .push(format!("{}: {error}", artifact.source));
                }
                if session
                    .channels
                    .iter()
                    .map(|c| c.artifacts.len())
                    .sum::<usize>()
                    >= 240
                {
                    session.observations.push(
                        "Raw task artifact limit reached; remaining task data omitted".into(),
                    );
                    break;
                }
                let relative = format!("artifacts/observation-{index:03}.txt");
                session
                    .observations
                    .push(format!("{relative}: source {}", artifact.source));
                fs::write(root.join(&relative), text.as_bytes()).map_err(|e| e.to_string())?;
                session.add_artifact(
                    &root,
                    channel,
                    &relative,
                    CaptureInterval {
                        start_ms: artifact.started_ms,
                        end_ms: artifact.ended_ms,
                    },
                )?;
                if channel == MemoryChannel::Java
                    || channel == MemoryChannel::Threads
                    || parse_failed
                {
                    state(&mut session, channel, CaptureState::Partial, "Bounded process observations only; see raw sources and recorded limitations".into());
                }
            }
            Err(error) => {
                session.observations.push(format!(
                    "{}: {:?}: {}",
                    artifact.source, error.kind, error.message
                ));
                state(
                    &mut session,
                    channel,
                    CaptureState::Partial,
                    format!("{}: {}", artifact.source, error.message),
                );
            }
        }
    }
    // Channels without a process-owned runtime observation are not inferred from
    // mappings or a similarly named process. Their absence is part of the receipt.
    for channel in [
        MemoryChannel::DirectBuffer,
        MemoryChannel::JniCpp,
        MemoryChannel::MediaCamera,
    ] {
        state(&mut session, channel, CaptureState::Unsupported, "No verified process-owned runtime observation adapter; mapping names are not ownership evidence".into());
    }
    for (channel, enabled, filename) in [
        (MemoryChannel::Java, options.heap, "java.hprof"),
        (MemoryChannel::Native, options.native, "native.pftrace"),
        (MemoryChannel::Art, options.art, "art.pftrace"),
        (MemoryChannel::Bitmap, options.bitmap, "bitmap.hprof"),
    ] {
        if !enabled {
            continue;
        }
        if cancel.is_cancelled() {
            state(
                &mut session,
                channel,
                CaptureState::Cancelled,
                "Capture cancelled before this channel".into(),
            );
            continue;
        }
        let begin = elapsed(start);
        let relative = format!("artifacts/{filename}");
        let result = (|| {
            probe.verify(&cancel)?;
            if matches!(channel, MemoryChannel::Native | MemoryChannel::Art) {
                let kind = if channel == MemoryChannel::Native {
                    aps_perfetto::heap_profile::HeapProfileKind::Native
                } else {
                    aps_perfetto::heap_profile::HeapProfileKind::Art
                };
                let artifact = transport::capture_trace(&target, &root, kind, &cancel)?;
                if artifact.boot_id != session.process.boot_id
                    || artifact.start_ticks != session.process.start_ticks
                {
                    return Err("Trace process identity mismatch".into());
                }
                probe.verify(&cancel)?;
                retain(&artifact.path, &root.join(&relative), &cancel)?;
            } else {
                let artifact = if channel == MemoryChannel::Java {
                    transport::capture_diagnosis_heap(
                        &target,
                        &root,
                        (&session.process.boot_id, session.process.start_ticks),
                        &cancel,
                    )?
                } else {
                    transport::capture_bitmap_heap_with_progress(
                        &target,
                        &root,
                        &cancel,
                        &transport::BitmapCaptureProgress::default(),
                    )?
                };
                if artifact.boot_id != session.process.boot_id
                    || artifact.start_ticks != session.process.start_ticks
                {
                    return Err("Heap process identity mismatch".into());
                }
                probe.verify(&cancel)?;
                retain(&artifact.path, &root.join(&relative), &cancel)?;
            }
            probe.verify(&cancel)?;
            Ok::<_, String>(())
        })();
        session.interval.end_ms = elapsed(start);
        match result {
            Ok(()) => {
                session.add_artifact(
                    &root,
                    channel,
                    &relative,
                    CaptureInterval {
                        start_ms: begin,
                        end_ms: session.interval.end_ms,
                    },
                )?;
                state(
                    &mut session,
                    channel,
                    CaptureState::Captured,
                    if matches!(channel, MemoryChannel::Native | MemoryChannel::Art) {
                        "Selected-PID sampled heap trace; fixed 10-second recording window, 4096-byte sampling interval; not complete allocation accounting".into()
                    } else {
                        "Identity-bound raw heap; bitmap extension requires API 35; maximum retained artifact 512 MiB".into()
                    },
                );
            }
            Err(error) => state(
                &mut session,
                channel,
                if cancel.is_cancelled() {
                    CaptureState::Cancelled
                } else {
                    CaptureState::Failed
                },
                error,
            ),
        }
    }
    session.interval.end_ms = elapsed(start);
    session.observations.push("Source categories overlap and must not be summed. Thread metadata is not stack resident memory. Meminfo/maps/smaps are bounded observations, not complete runtime ownership attribution.".into());
    session.validate()?;
    session.export(&root)?;
    Ok((session, root))
}

impl ImportWorkspace {
    pub(super) fn capture_comprehensive(&mut self, cx: &mut Context<Self>) {
        if self.memory_comprehensive.busy {
            return;
        }
        let Some(target) = self.memory_capture.target().cloned() else {
            self.memory_comprehensive.error = Some("Select a verified process target first".into());
            cx.notify();
            return;
        };
        let ui = &mut self.memory_comprehensive;
        ui.generation = ui.generation.wrapping_add(1);
        let generation = ui.generation;
        ui.busy = true;
        ui.error = None;
        let cancel = CancellationToken::new();
        ui.cancel = Some(cancel.clone());
        let options = ui.options.clone();
        cx.notify();
        let captured_target = target.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { capture(target, options, cancel) }).await;
            this.update(cx, |this, cx| {
                let target_unchanged = this.memory_capture.target() == Some(&captured_target);
                let ui = &mut this.memory_comprehensive;
                if !ui.busy || ui.generation != generation { return; }
                ui.busy = false; ui.cancel = None;
                if !target_unchanged { ui.error = Some("Selected target changed; completed session was retained on disk but not published".into()); cx.notify(); return; }
                match result { Ok((session, root)) => { ui.session = Some(Arc::new(session)); ui.root = Some(root); ui.detail = None; }, Err(error) => ui.error = Some(error) }
                cx.notify();
            }).ok();
        }).detach();
    }

    fn comprehensive_reopen(&mut self, cx: &mut Context<Self>) {
        if self.memory_comprehensive.busy {
            return;
        }
        self.memory_comprehensive.generation = self.memory_comprehensive.generation.wrapping_add(1);
        let generation = self.memory_comprehensive.generation;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picker.await {
                if paths.len() == 1 {
                    let root = paths[0].clone();
                    let result = cx
                        .background_executor()
                        .spawn(async move { ComprehensiveSession::load(&root).map(|s| (s, root)) })
                        .await;
                    this.update(cx, |this, cx| {
                        if this.memory_comprehensive.busy
                            || this.memory_comprehensive.generation != generation
                        {
                            return;
                        }
                        match result {
                            Ok((session, root)) => {
                                this.memory_comprehensive.session = Some(Arc::new(session));
                                this.memory_comprehensive.root = Some(root);
                                this.memory_comprehensive.detail = None;
                            }
                            Err(error) => this.memory_comprehensive.error = Some(error),
                        }
                        cx.notify();
                    })
                    .ok();
                }
            }
        })
        .detach();
    }
    fn comprehensive_export(&mut self, cx: &mut Context<Self>) {
        if self.memory_comprehensive.busy {
            return;
        }
        let (Some(session), Some(source)) = (
            self.memory_comprehensive.session.clone(),
            self.memory_comprehensive.root.clone(),
        ) else {
            return;
        };
        let picker = cx.prompt_for_new_path(&source, Some(&session.id));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(destination))) = picker.await {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        ComprehensiveSession::load(&source)?;
                        fs::create_dir(&destination).map_err(|e| e.to_string())?;
                        aps_platform::create_private_directory(&destination.join("artifacts"))
                            .map_err(|e| e.to_string())?;
                        let cancel = CancellationToken::new();
                        for receipt in session.channels.iter().flat_map(|c| &c.artifacts) {
                            retain(
                                &source.join(&receipt.relative_path),
                                &destination.join(&receipt.relative_path),
                                &cancel,
                            )?;
                        }
                        session.export(&destination)
                    })
                    .await;
                this.update(cx, |this, cx| {
                    if let Err(error) = result {
                        this.memory_comprehensive.error = Some(error);
                    }
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }
    fn comprehensive_detail(&mut self, channel: MemoryChannel, cx: &mut Context<Self>) {
        self.load_comprehensive_detail(channel, false, cx);
    }

    fn load_comprehensive_detail(
        &mut self,
        channel: MemoryChannel,
        show_raw: bool,
        cx: &mut Context<Self>,
    ) {
        self.memory_comprehensive.selected = Some(channel);
        self.memory_comprehensive.detail = None;
        self.memory_comprehensive.show_raw = show_raw;
        cx.notify();
        let (Some(session), Some(root)) = (
            self.memory_comprehensive.session.clone(),
            self.memory_comprehensive.root.clone(),
        ) else {
            return;
        };
        let show_raw = self.memory_comprehensive.show_raw;
        let language = self.language;
        cx.spawn(async move |this, cx| {
            let id = session.id.clone();
            let detail = cx
                .background_executor()
                .spawn(async move {
                    let row = session
                        .channels
                        .iter()
                        .find(|r| r.channel == channel)
                        .unwrap();
                    let mut sections = vec![detail_section(
                        localized(language, "Source", "来源"),
                        [
                            (
                                localized(language, "Source", "来源").to_owned(),
                                channel_label(channel, language).to_owned(),
                            ),
                            (
                                localized(language, "Status", "状态").to_owned(),
                                state_label(row.state, language).to_owned(),
                            ),
                            (
                                localized(language, "Reason", "说明").to_owned(),
                                row.detail.clone().unwrap_or_else(|| {
                                    localized(language, "No additional detail", "无其他说明")
                                        .to_owned()
                                }),
                            ),
                        ],
                    )];
                    sections.push(detail_section(
                        localized(language, "Process and capture", "进程与采集"),
                        [
                            (
                                localized(language, "Process", "进程").to_owned(),
                                format!(
                                    "{} / PID {} / {}",
                                    session.process.serial,
                                    session.process.pid,
                                    session.process.process_name
                                ),
                            ),
                            (
                                localized(language, "Identity", "身份").to_owned(),
                                format!(
                                    "{} / start ticks {}",
                                    session.process.boot_id, session.process.start_ticks
                                ),
                            ),
                            (
                                localized(language, "Capture interval", "采集区间").to_owned(),
                                format!(
                                    "{}..{} ms",
                                    session.interval.start_ms, session.interval.end_ms
                                ),
                            ),
                        ],
                    ));
                    if channel == MemoryChannel::Graphics {
                        sections.push(graphics_accounting(language));
                    }
                    if channel == MemoryChannel::MapsSmaps {
                        let accounting = session.accounting.as_ref();
                        sections.push(detail_section(
                            localized(
                                language,
                                "Process mapping accounting (MiB)",
                                "进程映射统计 (MiB)",
                            ),
                            [
                                (
                                    localized(language, "Virtual", "虚拟内存").to_owned(),
                                    format_mib(accounting.and_then(|a| a.virtual_kib), language),
                                ),
                                (
                                    localized(language, "Resident (RSS)", "常驻内存 (RSS)")
                                        .to_owned(),
                                    format_mib(accounting.and_then(|a| a.rss_kib), language),
                                ),
                                (
                                    localized(language, "Proportional (PSS)", "比例分摊 (PSS)")
                                        .to_owned(),
                                    format_mib(accounting.and_then(|a| a.pss_kib), language),
                                ),
                                (
                                    localized(language, "Private", "私有内存").to_owned(),
                                    format_mib(accounting.and_then(|a| a.private_kib), language),
                                ),
                                (
                                    localized(language, "Shared", "共享内存").to_owned(),
                                    format_mib(accounting.and_then(|a| a.shared_kib), language),
                                ),
                            ],
                        ));
                    }
                    if channel == MemoryChannel::Threads {
                        let thread_rows = session
                            .threads
                            .iter()
                            .take(32)
                            .map(|thread| DetailRow {
                                label: format!("TID {}", thread.tid),
                                value: format!("{} · {}", thread.name, thread.state),
                            })
                            .collect::<Vec<_>>();
                        sections.push(DetailSection {
                            title: format!(
                                "{} ({} / {})",
                                localized(language, "Thread metadata", "线程元数据"),
                                thread_rows.len(),
                                session.threads.len()
                            ),
                            rows: thread_rows,
                        });
                    }
                    if !row.artifacts.is_empty() {
                        sections.push(detail_section(
                            localized(language, "Evidence", "证据"),
                            row.artifacts.iter().map(|artifact| {
                                (
                                    artifact.relative_path.clone(),
                                    format!(
                                        "{}: {} · {}: {} bytes · {}..{} ms",
                                        localized(language, "SHA-256", "SHA-256"),
                                        artifact.sha256,
                                        localized(language, "File size", "文件大小"),
                                        artifact.size_bytes,
                                        artifact.interval.start_ms,
                                        artifact.interval.end_ms
                                    ),
                                )
                            }),
                        ));
                    }
                    let mut raw_lines = Vec::new();
                    if show_raw {
                        let mut total = 0usize;
                        for artifact in &row.artifacts {
                            if !artifact.relative_path.ends_with(".txt") || total >= 65_536 {
                                continue;
                            }
                            let remaining = (65_536 - total).min(16_384);
                            if let Ok(file) = fs::File::open(root.join(&artifact.relative_path)) {
                                let mut bytes = Vec::new();
                                if file.take(remaining as u64).read_to_end(&mut bytes).is_ok() {
                                    total += bytes.len();
                                    raw_lines.push(artifact.relative_path.clone());
                                    raw_lines.extend(
                                        String::from_utf8_lossy(&bytes).lines().map(str::to_owned),
                                    );
                                }
                            }
                        }
                    }
                    DetailView {
                        sections,
                        raw_lines,
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                if this.memory_comprehensive.selected == Some(channel)
                    && this.memory_comprehensive.show_raw == show_raw
                    && this
                        .memory_comprehensive
                        .session
                        .as_ref()
                        .is_some_and(|s| s.id == id)
                {
                    this.memory_comprehensive.detail = Some(detail);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
    fn refresh_comprehensive_measurements(&mut self, cx: &mut Context<Self>) {
        let (Some(session), Some(root)) = (
            self.memory_comprehensive.session.clone(),
            self.memory_comprehensive.root.clone(),
        ) else {
            return;
        };
        if self.memory_comprehensive.measurements_loading.as_deref() == Some(&session.id) {
            return;
        }
        self.memory_comprehensive.measurements_loading = Some(session.id.clone());
        self.memory_comprehensive.measurements = None;
        cx.spawn(async move |this, cx| {
            let id = session.id.clone();
            let data = cx
                .background_executor()
                .spawn(async move { measurements::Measurements::load(&session, &root) })
                .await;
            this.update(cx, |this, cx| {
                if this
                    .memory_comprehensive
                    .session
                    .as_ref()
                    .is_some_and(|session| session.id == id)
                {
                    this.memory_comprehensive.measurements = Some(Arc::new(data));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn render_memory_comprehensive(
        &mut self,
        _window: &mut Window,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.refresh_comprehensive_measurements(cx);
        let busy = self.memory_comprehensive.busy;
        let language = self.language;
        let mut actions = div().flex().flex_wrap().gap(px(6.));
        for (id, label, enabled, action) in [
            (
                "capture",
                localized(language, "Capture once", "单次采集"),
                !busy,
                0,
            ),
            ("cancel", localized(language, "Cancel", "取消"), busy, 1),
            (
                "reopen",
                localized(language, "Reopen session", "重新打开会话"),
                !busy,
                2,
            ),
            (
                "export",
                localized(language, "Export session", "导出会话"),
                !busy && self.memory_comprehensive.session.is_some(),
                3,
            ),
        ] {
            actions = actions.child(toolbar_button(id, label, enabled, false, colors).on_click(
                cx.listener(move |this, _, _, cx| match action {
                    0 => this.capture_comprehensive(cx),
                    1 => {
                        if let Some(cancel) = &this.memory_comprehensive.cancel {
                            cancel.cancel();
                        }
                    }
                    2 => this.comprehensive_reopen(cx),
                    _ => this.comprehensive_export(cx),
                }),
            ));
        }
        let o = &self.memory_comprehensive.options;
        for (index, label, selected) in [
            (0, "HPROF", o.heap),
            (
                1,
                localized(language, "Native (10 s)", "Native（10 秒）"),
                o.native,
            ),
            (2, localized(language, "ART (10 s)", "ART（10 秒）"), o.art),
            (3, "Bitmap", o.bitmap),
        ] {
            actions = actions.child(
                toolbar_button(
                    ("comprehensive-option", index as usize),
                    label,
                    !busy,
                    selected,
                    colors,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.memory_comprehensive.busy {
                        return;
                    }
                    let o = &mut this.memory_comprehensive.options;
                    match index {
                        0 => o.heap = !o.heap,
                        1 => o.native = !o.native,
                        2 => o.art = !o.art,
                        _ => o.bitmap = !o.bitmap,
                    }
                    cx.notify();
                })),
            );
        }
        let mut body = div()
            .id("memory-comprehensive")
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .p(px(12.))
            .gap(px(8.))
            .child(actions);
        if busy {
            body = body.child(div().child(localized(
                language,
                "Capturing selected process; raw observations then optional channels sequentially",
                "正在采集所选进程；先采集原始观察，再依次采集可选来源",
            )));
        }
        if let Some(error) = &self.memory_comprehensive.error {
            body = body.child(div().text_color(colors.error).child(error.clone()));
        }
        if let Some(session) = &self.memory_comprehensive.session {
            let stack = self
                .memory_comprehensive
                .measurements
                .as_ref()
                .and_then(|data| data.process_stack_virtual_kib);
            body = body.child(
                div()
                    .id("comprehensive-process-summary")
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(studio::section_title(
                        localized(language, "Process summary", "进程摘要"),
                        colors,
                    ))
                    .child(studio::supporting(
                        format!("{} · PID {}", session.process.process_name, session.process.pid),
                        colors,
                    ))
                    .child(studio::supporting(
                        format!("VmStk (MiB): {}", format_mib(stack, language)),
                        colors,
                    ))
                    .child(studio::supporting(
                        localized(language,
                            "Process address-space stack accounting from /proc/<pid>/status; not a per-thread stack size, resident memory or actual usage. Do not multiply by the thread count.",
                            "来源为 /proc/<pid>/status 的进程地址空间栈统计；不是每线程栈大小、驻留内存或实际使用量，不能乘以线程数。"),
                        colors,
                    )),
            );
        }
        let mut rows = div()
            .id("comprehensive-source-list")
            .w(px(400.))
            .flex_shrink_0()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();
        rows = rows.child(
            div()
                .flex()
                .justify_between()
                .pb(px(4.))
                .border_b_1()
                .border_color(colors.border)
                .child(div().child(localized(language, "Source", "来源")))
                .child(div().child(localized(language, "Status", "状态")))
                .child(
                    div()
                        .w(px(110.))
                        .child(localized(language, "Memory (PSS)", "内存 (PSS)")),
                ),
        );
        for channel in MemoryChannel::ALL {
            let capture = self
                .memory_comprehensive
                .session
                .as_ref()
                .and_then(|s| s.channels.iter().find(|r| r.channel == channel));
            let state = capture
                .map(|r| state_label(r.state, language))
                .unwrap_or_else(|| localized(language, "Not requested", "未请求"));
            let memory = self
                .memory_comprehensive
                .session
                .as_ref()
                .and_then(|session| {
                    self.memory_comprehensive
                        .measurements
                        .as_ref()
                        .and_then(|data| data.pss(channel, session))
                });
            let selected = self.memory_comprehensive.selected == Some(channel);
            let mut row = div()
                .id(("comprehensive-source", channel as usize))
                .flex()
                .justify_between()
                .py(px(6.))
                .px(px(4.))
                .border_b_1()
                .border_color(colors.border)
                .cursor_pointer();
            if selected {
                row = row.bg(colors.selected_row);
            }
            rows = rows.child(
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(channel_label(channel, language)),
                )
                .child(div().flex_1().min_w_0().child(state))
                .child(
                    div()
                        .w(px(110.))
                        .flex_shrink_0()
                        .child(measurements::memory_size(memory, language)),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.memory_comprehensive.selected = Some(channel);
                    cx.notify();
                })),
            );
        }
        let mut details = div()
            .id("comprehensive-details")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.));
        if let (Some(channel), Some(session)) = (
            self.memory_comprehensive.selected,
            self.memory_comprehensive.session.as_ref(),
        ) {
            let mut data = self
                .memory_comprehensive
                .measurements
                .as_ref()
                .map(|data| data.rows(channel))
                .unwrap_or_default();
            if channel == MemoryChannel::MapsSmaps {
                if let Some(accounting) = &session.accounting {
                    for (label, value) in [
                        (
                            localized(language, "Virtual", "虚拟内存"),
                            accounting.virtual_kib,
                        ),
                        ("RSS", accounting.rss_kib),
                        ("PSS", accounting.pss_kib),
                        (
                            localized(language, "Private", "私有内存"),
                            accounting.private_kib,
                        ),
                        (
                            localized(language, "Shared", "共享内存"),
                            accounting.shared_kib,
                        ),
                    ] {
                        data.push((
                            label.to_owned(),
                            format_mib(value, language),
                            "MiB".to_owned(),
                        ));
                    }
                }
            }
            details = details.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(channel_label(channel, language)),
            );
            if channel == MemoryChannel::Graphics {
                details = details.child(graphics_accounting_notes(language, colors));
            }
            if !data.is_empty() {
                details = details.child(measurements::table(
                    &[
                        localized(language, "Metric", "指标"),
                        localized(language, "Value", "数值"),
                        localized(language, "Unit", "单位"),
                    ],
                    data.into_iter()
                        .map(|(metric, value, unit)| vec![metric, value, unit])
                        .collect(),
                    colors,
                    measurements::TableLayout::Metrics,
                ));
            }
            if channel == MemoryChannel::Threads && !session.threads.is_empty() {
                details = details.child(measurements::table(
                    &[
                        "TID",
                        localized(language, "Name", "名称"),
                        localized(language, "State", "状态"),
                    ],
                    session
                        .threads
                        .iter()
                        .take(128)
                        .map(|thread| {
                            vec![
                                thread.tid.to_string(),
                                thread.name.clone(),
                                thread.state.clone(),
                            ]
                        })
                        .collect(),
                    colors,
                    measurements::TableLayout::Threads,
                ));
            } else if self
                .memory_comprehensive
                .measurements
                .as_ref()
                .is_none_or(|data| data.rows(channel).is_empty())
                && channel != MemoryChannel::MapsSmaps
            {
                details = details.child(localized(
                    language,
                    "No available measurements",
                    "暂无可用实测数据",
                ));
            }
        } else {
            details = details.child(localized(language, "Select a source", "请选择来源"));
        }
        body.child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .gap(px(12.))
                .child(rows)
                .child(details),
        )
        .into_any_element()
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn graphics_accounting_is_localized_and_shared_by_page_and_details() {
        for language in [Language::English, Language::SimplifiedChinese] {
            let section = graphics_accounting(language);
            assert_eq!(
                section.title,
                language.text(TextKey::MemoryComprehensiveGraphicsAccounting)
            );
            assert_eq!(section.rows.len(), 4);
            for row in &section.rows {
                assert!(!row.label.is_empty());
                assert!(!row.value.is_empty());
            }
            assert!(section.rows[0].value.contains("memtrack"));
            assert!(section.rows[1].value.contains("Gfx dev"));
            assert!(
                section.rows[1]
                    .value
                    .contains("Private Clean + Private Dirty")
            );
            assert!(section.rows[2].value.contains("KiB"));
            assert!(section.rows[3].value.contains("GPU"));
        }
        let source = include_str!("comprehensive.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let capture = source
            .split_once("fn capture(")
            .unwrap()
            .1
            .split_once("impl ImportWorkspace {")
            .unwrap()
            .0;
        assert!(capture.contains("measurements::is_graphics_metric(key)"));
        assert!(capture.contains("CaptureState::Partial"));
        let detail = source
            .split_once("fn load_comprehensive_detail(")
            .unwrap()
            .1
            .split_once("fn refresh_comprehensive_measurements(")
            .unwrap()
            .0;
        let graphics_detail = detail
            .split_once("if channel == MemoryChannel::Graphics {")
            .unwrap()
            .1;
        assert!(graphics_detail.contains("sections.push(graphics_accounting(language));"));
        let page = source
            .split_once("pub(super) fn render_memory_comprehensive(")
            .unwrap()
            .1;
        let graphics_page = page
            .split_once("if channel == MemoryChannel::Graphics {")
            .unwrap()
            .1;
        assert!(
            graphics_page.contains("details.child(graphics_accounting_notes(language, colors))")
        );
    }

    #[::core::prelude::v1::test]
    fn status_count_and_unknown_values_are_explicit() {
        let language = Language::English;
        assert_eq!(state_label(CaptureState::Captured, language), "Captured");
        assert_eq!(evidence_count(2, language), "2 evidence files");
        assert_eq!(format_mib(None, language), "unknown");
        assert_eq!(format_mib(Some(0), language), "0.00");
        assert_eq!(format_mib(Some(512), language), "0.50");
        assert_eq!(format_mib(Some(2048), language), "2.00");
    }
    #[::core::prelude::v1::test]
    fn selection_starts_without_a_stale_detail_or_preview() {
        let ui = ComprehensiveUi::default();
        assert!(ui.detail.is_none());
        assert!(!ui.show_raw);
    }
    #[::core::prelude::v1::test]
    fn optional_channels_default_to_actual_capture() {
        let o = Options::default();
        assert!(o.heap && o.native && o.art && o.bitmap);
    }
    #[::core::prelude::v1::test]
    fn cancellation_token_is_independent() {
        let token = CancellationToken::new();
        let mut ui = ComprehensiveUi::default();
        ui.cancel = Some(token.clone());
        drop(ui);
        assert!(token.is_cancelled());
    }
}
