use super::super::widgets::{TABLE_FONT, TABLE_LINE};
use super::*;
use crate::source::{memory_art::ArtMethodEvidence, memory_native::NativeLineEvidence};
use aps_perfetto::{
    heap_profile::{HeapCallstack, HeapProfileRow, HeapProfileWindow, HeapStackFrame},
    native_symbols::{ElfAbi, NativeFrameAddress, NativeSymbol, NativeSymbolFile},
};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{
    popover::Popover,
    resizable::{h_resizable, resizable_panel},
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct StackKey {
    trace: SourceDigest,
    page: usize,
    window: Option<HeapProfileWindow>,
    upid: Option<u64>,
    kind: AdvancedMemoryKind,
    row: usize,
}
impl StackKey {
    fn matches_page(
        self,
        trace: SourceDigest,
        page: usize,
        window: Option<HeapProfileWindow>,
        upid: Option<u64>,
        kind: AdvancedMemoryKind,
        rows: usize,
    ) -> bool {
        self.trace == trace
            && self.page == page
            && self.window == window
            && self.upid == upid
            && self.kind == kind
            && self.row < rows
    }
}
#[derive(Default)]
pub(super) struct StackUi {
    generation: u64,
    key: Option<StackKey>,
    result: Option<Result<Arc<HeapCallstack>, String>>,
    symbols: Option<Vec<Option<ResolvedFrame>>>,
    root_first: bool,
    symbol_loading: bool,
    symbol_error: Option<String>,
    filter: Option<StackFilter>,
}
struct ResolvedFrame {
    symbol: NativeSymbol,
    elf_digest: SourceDigest,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct OpenVerifiedNativeSource {
    key: StackKey,
    generation: u64,
    frame_index: usize,
    pub(crate) evidence: NativeLineEvidence,
}

impl EventEmitter<OpenVerifiedNativeSource> for ImportWorkspace {}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct OpenVerifiedArtSource {
    key: StackKey,
    generation: u64,
    frame_index: usize,
    pub(crate) evidence: ArtMethodEvidence,
}

impl EventEmitter<OpenVerifiedArtSource> for ImportWorkspace {}

fn apk_owns_mapping(apk_path: &str, module: &str) -> bool {
    // Never resolve by filename, by an APK-like prefix, or by guessing the
    // corresponding dex for an oat/JIT cache.
    if apk_path == module {
        return true;
    }
    module
        .strip_prefix(apk_path)
        .and_then(|tail| tail.strip_prefix("!classes"))
        .and_then(|entry| entry.strip_suffix(".dex"))
        .is_some_and(|index| index.bytes().all(|byte| byte.is_ascii_digit()))
}

impl StackUi {
    fn allocation_selection(&self, data: &HeapDataset, kind: AdvancedMemoryKind) -> Option<usize> {
        let key = self.key?;
        let page = &data.page;
        key.matches_page(
            page.source_digest,
            page.offset,
            page.window,
            data.upid,
            kind,
            page.rows.len(),
        )
        .then_some(key.row)
    }

    pub(super) fn invalidate(&mut self, kind: AdvancedMemoryKind) {
        if self.key.is_some_and(|key| key.kind == kind) {
            self.generation = self.generation.wrapping_add(1);
            self.key = None;
            self.result = None;
            self.symbols = None;
            self.symbol_loading = false;
            self.symbol_error = None;
        }
    }

    fn source_request(
        &self,
        key: StackKey,
        frame_index: usize,
    ) -> Option<OpenVerifiedNativeSource> {
        if self.key != Some(key) || key.kind != AdvancedMemoryKind::Native || self.symbol_loading {
            return None;
        }
        let frame = self.symbols.as_ref()?.get(frame_index)?.as_ref()?;
        let hint = frame
            .symbol
            .source_hint
            .as_ref()
            .filter(|hint| hint.unique_file_key)?;
        Some(OpenVerifiedNativeSource {
            key,
            generation: self.generation,
            frame_index,
            evidence: NativeLineEvidence {
                elf_digest: frame.elf_digest,
                hint: hint.clone(),
            },
        })
    }

    fn art_source_request(
        &self,
        data: &HeapDataset,
        key: StackKey,
        frame_index: usize,
    ) -> Option<OpenVerifiedArtSource> {
        if self.key != Some(key)
            || key.kind != AdvancedMemoryKind::Art
            || data.page.source_digest != key.trace
            || data.page.offset != key.page
            || data.page.window != key.window
            || data.upid != key.upid
        {
            return None;
        }
        let capture = data._capture.as_ref()?;
        let apks = capture.art_apks.as_ref()?;
        let row = data.page.rows.get(key.row)?;
        let stack = self.result.as_ref()?.as_ref().ok()?;
        if row.pid != capture.target.pid
            || stack.upid != row.upid
            || stack.callsite_id != row.callsite_id
            || stack.source_digest != key.trace
            || stack.completeness == aps_perfetto::heap_profile::HeapStackCompleteness::Invalid
        {
            return None;
        }
        let frame = stack.frames.get(frame_index)?;
        let module = frame.module.as_deref()?;
        if apks
            .iter()
            .filter(|(path, _)| apk_owns_mapping(path, module))
            .count()
            != 1
        {
            return None;
        }
        Some(OpenVerifiedArtSource {
            key,
            generation: self.generation,
            frame_index,
            evidence: ArtMethodEvidence {
                package: capture.target.package_name.clone(),
                apk_digests: apks.iter().map(|(_, digest)| *digest).collect(),
                method: frame.managed_method.clone()?,
                position: frame.managed_position.clone(),
            },
        })
    }
}
struct StackFilter {
    key: (SourceDigest, AdvancedMemoryKind),
    upid: Entity<InputState>,
    start: Entity<InputState>,
    end: Entity<InputState>,
}
fn tr(lang: Language, en: &'static str, zh: &'static str) -> &'static str {
    if lang.resolved() == Language::SimplifiedChinese {
        zh
    } else {
        en
    }
}

pub(super) fn allocation_bytes(value: i64) -> String {
    let magnitude = super::super::auxiliary::memory_bytes(value.unsigned_abs());
    if value < 0 {
        format!("-{magnitude}")
    } else {
        magnitude
    }
}

fn allocation_row_height(kind: AdvancedMemoryKind) -> f32 {
    if kind == AdvancedMemoryKind::Native {
        32.
    } else {
        28.
    }
}

fn native_allocation_empty(message: &'static str, colors: &studio::StudioColors) -> Div {
    div()
        .size_full()
        .min_h(px(120.))
        .flex()
        .items_center()
        .justify_center()
        .p(px(24.))
        .child(
            studio::supporting(message, colors)
                .max_w(px(360.))
                .text_center()
                .line_height(px(18.)),
        )
}

fn allocation_cell(value: impl Into<SharedString>, width: f32) -> Div {
    div()
        .w(px(width))
        .flex_shrink_0()
        .px(px(6.))
        .text_right()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(value.into())
}

fn allocation_site(row: &HeapProfileRow, language: Language) -> String {
    language.format(
        TextKey::MemoryAllocationSite,
        &[
            ("pid", &row.pid),
            ("upid", &row.upid),
            ("heap", &row.heap_name.as_deref().unwrap_or("—")),
            ("site", &row.callsite_id),
        ],
    )
}

fn allocation_evidence(
    id: impl Into<ElementId>,
    text: String,
    language: Language,
    colors: &studio::StudioColors,
    native: bool,
) -> impl IntoElement {
    let colors = *colors;
    let id = id.into();
    let trigger = toolbar_button(
        id.clone(),
        language.text(TextKey::MemoryAllocationEvidence),
        true,
        false,
        &colors,
    )
    .when(native, |button| {
        super::presentation::action(button, true, false, &colors)
    });
    let popover_id: ElementId = (id, "popover").into();
    Popover::new(popover_id)
        .trigger(trigger)
        .content(move |_, _, _| {
            let copy = text.clone();
            div()
                .w(px(440.))
                .max_h(px(320.))
                .overflow_y_scrollbar()
                .flex()
                .flex_col()
                .gap_2()
                .child(studio::selectable(text.clone()))
                .child(
                    toolbar_button(
                        "allocation-copy-evidence",
                        language.text(TextKey::MemoryAllocationCopy),
                        true,
                        false,
                        &colors,
                    )
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                    }),
                )
        })
}

fn frame_address(frame: &HeapStackFrame, abi: ElfAbi) -> Option<NativeFrameAddress<'_>> {
    let rel_pc = frame.relative_pc?;
    let mapping_start_offset = frame.mapping_start_offset?;
    let mapping_exact_offset = frame.mapping_exact_offset?;
    let mapping_load_bias = frame.mapping_load_bias?;
    let position = rel_pc
        .checked_sub(mapping_load_bias)?
        .checked_sub(mapping_exact_offset.checked_sub(mapping_start_offset)?)?;
    if position >= frame.mapping_end?.checked_sub(frame.mapping_start?)? {
        return None;
    }
    Some(NativeFrameAddress {
        build_id: frame.build_id.as_deref()?,
        abi,
        rel_pc,
        mapping_start_offset,
        mapping_exact_offset,
        mapping_load_bias,
    })
}

fn resolve_native_frames(
    file: &NativeSymbolFile,
    abi: ElfAbi,
    stack: &HeapCallstack,
) -> Result<Vec<Option<ResolvedFrame>>, String> {
    if file.abi() != abi {
        return Err("ELF ABI does not match the captured process ABI.".into());
    }
    let mut matched = false;
    let rows = stack
        .frames
        .iter()
        .map(|frame| {
            let address = frame_address(frame, abi)?;
            if !address.build_id.eq_ignore_ascii_case(file.build_id()) {
                return None;
            }
            matched = true;
            file.resolve(address)
                .ok()
                .flatten()
                .map(|symbol| ResolvedFrame {
                    symbol,
                    elf_digest: file.digest(),
                })
        })
        .collect();
    if !matched {
        return Err(
            "No frame with the ELF build ID and complete mapping coordinates was found.".into(),
        );
    }
    Ok(rows)
}

impl ImportWorkspace {
    pub(crate) fn art_source_request_is_current(&self, request: &OpenVerifiedArtSource) -> bool {
        !self.busy
            && self.memory_state.view_mode == MemoryViewMode::SampledArt
            && self
                .memory_advanced
                .heap(AdvancedMemoryKind::Art)
                .and_then(|data| {
                    self.memory_advanced.stack.art_source_request(
                        data,
                        request.key,
                        request.frame_index,
                    )
                })
                .as_ref()
                == Some(request)
    }

    pub(crate) fn native_source_request_is_current(
        &self,
        request: &OpenVerifiedNativeSource,
    ) -> bool {
        let key = request.key;
        !self.busy
            && self.memory_state.view_mode == MemoryViewMode::NativeHeap
            && self
                .memory_advanced
                .heap(AdvancedMemoryKind::Native)
                .is_some_and(|data| {
                    data._capture
                        .as_ref()
                        .and_then(|capture| capture.abi)
                        .is_some()
                        && data.page.source_digest == key.trace
                        && data.page.offset == key.page
                        && data.page.window == key.window
                        && data.upid == key.upid
                })
            && self
                .memory_advanced
                .stack
                .source_request(key, request.frame_index)
                .as_ref()
                == Some(request)
    }

    pub(super) fn heap_window_controls(
        &mut self,
        kind: AdvancedMemoryKind,
        data: &HeapDataset,
        window: &mut Window,
        colors: &studio::StudioColors,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(bounds) = data.bounds else {
            return div();
        };
        let lang = self.language;
        let native = kind == AdvancedMemoryKind::Native;
        let key = (data.page.source_digest, kind);
        if self
            .memory_advanced
            .stack
            .filter
            .as_ref()
            .is_none_or(|filter| filter.key != key)
        {
            let upid = cx.new(|cx| {
                InputState::new(window, cx).placeholder(lang.text(TextKey::MemoryAllocationUpid))
            });
            let start = cx.new(|cx| {
                InputState::new(window, cx).placeholder(format!("{} ns", bounds.start_ns))
            });
            let end = cx
                .new(|cx| InputState::new(window, cx).placeholder(format!("{} ns", bounds.end_ns)));
            self.memory_advanced.stack.filter = Some(StackFilter {
                key,
                upid,
                start,
                end,
            });
        }
        let filter = self.memory_advanced.stack.filter.as_ref().unwrap();
        let (upid, start, end) = (
            filter.upid.clone(),
            filter.start.clone(),
            filter.end.clone(),
        );
        let applied = data.page.window.unwrap_or(bounds);
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .when(native, |this| {
                this.flex_col()
                    .items_start()
                    .w_full()
                    .p(px(8.))
                    .bg(colors.panel)
                    .border_1()
                    .border_color(colors.border)
                    .rounded(px(6.))
            })
            .child(studio::supporting(
                format!(
                    "{} [{}, {}) ns · UPID {}",
                    tr(
                        lang,
                        "Applied dump observation window:",
                        "当前分配样本观察窗："
                    ),
                    applied.start_ns,
                    applied.end_ns,
                    data.upid.map(|upid| upid.to_string()).unwrap_or_else(|| tr(
                        lang,
                        "all (separate rows)",
                        "全部（分开统计）"
                    )
                    .into())
                ),
                colors,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .items_center()
                    .when(native, |this| this.items_end())
                    .child(
                        div()
                            .w(px(85.))
                            .when(native, |this| this.flex().flex_col().gap(px(4.)))
                            .child(studio::supporting("UPID", colors))
                            .child(
                                Input::new(&upid)
                                    .disabled(self.busy)
                                    .when(native, |this| this.h(px(28.))),
                            ),
                    )
                    .child(
                        div()
                            .w(px(165.))
                            .when(native, |this| this.flex().flex_col().gap(px(4.)))
                            .child(studio::supporting(
                                lang.text(TextKey::MemoryAllocationWindowStart),
                                colors,
                            ))
                            .child(
                                Input::new(&start)
                                    .disabled(self.busy)
                                    .when(native, |this| this.h(px(28.))),
                            ),
                    )
                    .child(
                        div()
                            .w(px(165.))
                            .when(native, |this| this.flex().flex_col().gap(px(4.)))
                            .child(studio::supporting(
                                lang.text(TextKey::MemoryAllocationWindowEnd),
                                colors,
                            ))
                            .child(
                                Input::new(&end)
                                    .disabled(self.busy)
                                    .when(native, |this| this.h(px(28.))),
                            ),
                    )
                    .child(
                        toolbar_button(
                            "heap-profile-window",
                            tr(lang, "Apply trace window", "应用轨迹时间窗"),
                            !self.busy,
                            false,
                            colors,
                        )
                        .when(native, |button| {
                            super::presentation::action(button, !self.busy, false, colors)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this
                                .memory_advanced
                                .heap(kind)
                                .is_none_or(|d| d.page.source_digest != key.0)
                            {
                                return;
                            }
                            let start = start.read(cx).value();
                            let end = end.read(cx).value();
                            let upid = upid.read(cx).value();
                            let parse = |s: &str, fallback| {
                                if s.trim().is_empty() {
                                    Some(fallback)
                                } else {
                                    s.trim().parse::<i64>().ok()
                                }
                            };
                            let window = parse(&start, bounds.start_ns)
                                .zip(parse(&end, bounds.end_ns))
                                .filter(|&(start, end)| {
                                    bounds.start_ns <= start && start < end && end <= bounds.end_ns
                                })
                                .map(|(start_ns, end_ns)| HeapProfileWindow { start_ns, end_ns });
                            let target = if upid.trim().is_empty() {
                                Some(None)
                            } else {
                                upid.trim().parse::<u64>().ok().map(Some)
                            };
                            if let (Some(window), Some(target)) = (window, target) {
                                this.query_advanced_memory(
                                    kind,
                                    0,
                                    target,
                                    (window != bounds).then_some(window),
                                    cx,
                                );
                            } else {
                                this.error = Some(
                                    tr(
                                        lang,
                                        "Use numeric UPID and a valid trace window in nanoseconds.",
                                        "请输入数字 UPID 和有效的轨迹时间窗（纳秒）。",
                                    )
                                    .into(),
                                );
                                cx.notify();
                            }
                        })),
                    ),
            )
    }

    fn show_heap_stack(&mut self, key: StackKey, cx: &mut Context<Self>) {
        let Some(data) = self.memory_advanced.heap(key.kind).cloned() else {
            return;
        };
        if !key.matches_page(
            data.page.source_digest,
            data.page.offset,
            data.page.window,
            data.upid,
            key.kind,
            data.page.rows.len(),
        ) {
            return;
        }
        if self.memory_advanced.stack.key == Some(key) {
            return;
        }
        let stack = &mut self.memory_advanced.stack;
        stack.generation = stack.generation.wrapping_add(1);
        stack.symbol_error = None;
        let generation = stack.generation;
        stack.key = Some(key);
        stack.result = None;
        stack.symbols = None;
        stack.root_first = true;
        stack.symbol_loading = false;
        let task = cx.background_executor().spawn(async move {
            data.session
                .heap_callstack(&data.page, key.row, &CancellationToken::new())
                .map(Arc::new)
                .map_err(|error| error.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let stack = &mut this.memory_advanced.stack;
                if stack.generation == generation && stack.key == Some(key) {
                    stack.result = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn choose_native_symbols(&mut self, key: StackKey, abi: ElfAbi, cx: &mut Context<Self>) {
        let ui = &mut self.memory_advanced.stack;
        let Some(Ok(stack)) = ui.result.as_ref() else {
            return;
        };
        if ui.key != Some(key) || ui.symbol_loading {
            return;
        }
        let generation = ui.generation;
        let stack = Arc::clone(stack);
        ui.symbol_loading = true;
        ui.symbol_error = None;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                tr(
                    self.language,
                    "Choose matching ELF symbols",
                    "选择与构建匹配的 ELF 符号文件",
                )
                .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let chosen = picker.await;
            let path = match chosen {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                _ => None,
            };
            let result = if let Some(path) = path {
                Some(
                    cx.background_executor()
                        .spawn(async move {
                            let file = NativeSymbolFile::open(&path, &CancellationToken::new())
                                .map_err(|error| error.to_string())?;
                            resolve_native_frames(&file, abi, &stack)
                        })
                        .await,
                )
            } else {
                None
            };
            let _ = this.update(cx, |this, cx| {
                let state = &mut this.memory_advanced.stack;
                if state.generation == generation && state.key == Some(key) {
                    state.symbol_loading = false;
                    if let Some(result) = result {
                        match result {
                            Err(error) => state.symbol_error = Some(error),
                            Ok(next) => {
                                if let Some(existing) = &mut state.symbols {
                                    for (slot, symbol) in existing.iter_mut().zip(next) {
                                        if symbol.is_some() {
                                            *slot = symbol;
                                        }
                                    }
                                } else {
                                    state.symbols = Some(next);
                                }
                            }
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn allocation_trace_details(
        &self,
        data: &HeapDataset,
        colors: &studio::StudioColors,
    ) -> AnyElement {
        let mut text = format!("SHA-256: {}", data.page.source_digest.to_hex());
        if let Ok(report) = &data.analysis {
            let m = &report.metrics;
            text.push_str(&format!("\nUPID {:?} · Window {:?}\nAllocated {} B / {} · Net {} B / {}\nRecords {} · Sites {}\nTree incomplete: {} · Dumps incomplete: {} · Detected loss: {}",data.upid,data.page.window,m.allocated_bytes,m.allocated_count,m.net_bytes,m.net_count,m.sample_records,m.callsites,report.tree_incomplete,report.snapshots_incomplete,report.detected_loss));
        }
        if let Some(capture) = &data._capture {
            text.push_str(&format!(
                "\n{} · PID {} · {}\nboot {} · start {} · API {}",
                capture.target.process_name,
                capture.target.pid,
                capture.target.serial,
                capture.boot_id,
                capture.start_ticks,
                capture.sdk
            ));
        }
        allocation_evidence(
            "allocation-trace-evidence",
            text,
            self.language,
            colors,
            data.page.kind == HeapProfileKind::Native,
        )
        .into_any_element()
    }

    pub(super) fn render_allocation_workspace(
        &self,
        kind: AdvancedMemoryKind,
        data: &HeapDataset,
        colors: &studio::StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let language = self.language;
        let native = kind == AdvancedMemoryKind::Native;
        let selected = self.memory_advanced.stack.allocation_selection(data, kind);
        let mut header = div()
            .h(px(if native { 32. } else { 28. }))
            .flex_shrink_0()
            .flex()
            .items_center()
            .bg(colors.section_background)
            .text_size(px(if native {
                studio::FONT_SUPPORTING
            } else {
                TABLE_FONT
            }))
            .when(native, |this| this.font_weight(FontWeight::SEMIBOLD))
            .text_color(colors.secondary_text)
            .child(
                div()
                    .flex_1()
                    .min_w(px(160.))
                    .px(px(8.))
                    .child(language.text(TextKey::MemoryAllocationFunction)),
            );
        for (label, width) in [
            (TextKey::MemoryAllocationBytes, 100.),
            (TextKey::MemoryAllocationCount, 84.),
            (TextKey::MemoryAllocationSamples, 90.),
        ] {
            header = header.child(allocation_cell(language.text(label), width));
        }
        if kind == AdvancedMemoryKind::Native {
            header = header.child(allocation_cell(
                language.text(TextKey::MemoryAllocationNet),
                100.,
            ));
        }
        let mut rows = div()
            .id("allocation-hotspot-rows")
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .flex()
            .flex_col();
        if data.page.rows.is_empty() {
            rows = rows.child(if native {
                native_allocation_empty(language.text(TextKey::MemoryLiveNoSamples), colors)
            } else {
                div().p(px(12.)).child(studio::supporting(
                    language.text(TextKey::MemoryLiveNoSamples),
                    colors,
                ))
            });
        }
        for (index, row) in data.page.rows.iter().enumerate() {
            rows = rows.child(self.allocation_hotspot_row(kind, data, index, row, colors, cx));
        }
        let columns_width = if kind == AdvancedMemoryKind::Native {
            534.
        } else {
            434.
        };
        let table = div()
            .min_w(px(columns_width))
            .h_full()
            .flex()
            .flex_col()
            .child(header)
            .child(rows);
        let hotspots = div()
            .id("allocation-hotspots")
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(colors.panel)
            .when(native, |this| {
                this.border_1()
                    .border_color(colors.border)
                    .rounded(px(6.))
                    .overflow_hidden()
            })
            .child(
                div()
                    .h(px(if native { 32. } else { 28. }))
                    .flex_shrink_0()
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .child(studio::section_title(
                        language.text(TextKey::MemoryAllocationHotspots),
                        colors,
                    )),
            )
            .child(studio::divider(colors))
            .child(
                div()
                    .id("allocation-hotspot-columns")
                    .flex_1()
                    .min_h_0()
                    .overflow_x_scrollbar()
                    .child(table),
            );
        let mut details = div()
            .id("allocation-stack-details")
            .size_full()
            .min_h_0()
            .min_w_0()
            .bg(colors.panel)
            .flex()
            .flex_col()
            .when(native, |this| {
                this.border_1()
                    .border_color(colors.border)
                    .rounded(px(6.))
                    .overflow_hidden()
            })
            .child(
                div()
                    .h(px(if native { 32. } else { 28. }))
                    .flex_shrink_0()
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .child(studio::section_title(
                        language.text(TextKey::MemoryAllocationStack),
                        colors,
                    )),
            )
            .child(studio::divider(colors));
        let detail = if let Some(index) = selected {
            self.heap_stack_detail(kind, data, index, &data.page.rows[index], colors, cx)
        } else if native {
            native_allocation_empty(language.text(TextKey::MemoryAllocationSelect), colors)
        } else {
            div().p(px(12.)).child(studio::supporting(
                language.text(TextKey::MemoryAllocationSelect),
                colors,
            ))
        };
        details = details.child(
            div()
                .id("allocation-stack-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .when(native && selected.is_none(), |this| this.flex().flex_col())
                .child(detail),
        );
        container_query(move |size, _, _| {
            let width = f32::from(size.width);
            let minimum = (width * 0.35).clamp(0., 280.);
            let maximum = (width - minimum).max(minimum);
            h_resizable("allocation-analysis-split")
                .child(
                    resizable_panel()
                        .size_range(px(minimum)..px(maximum))
                        .child(hotspots),
                )
                .child(
                    resizable_panel()
                        .size(px(width * 0.4))
                        .size_range(px(minimum)..px(maximum))
                        .fixed()
                        .child(details),
                )
        })
        .flex_1()
        .min_h_0()
        .min_w_0()
        .into_any_element()
    }

    fn allocation_hotspot_row(
        &self,
        kind: AdvancedMemoryKind,
        data: &HeapDataset,
        index: usize,
        row: &HeapProfileRow,
        colors: &studio::StudioColors,
        cx: &mut Context<Self>,
    ) -> Div {
        let key = StackKey {
            trace: data.page.source_digest,
            page: data.page.offset,
            window: data.page.window,
            upid: data.upid,
            kind,
            row: index,
        };
        let selected = self.memory_advanced.stack.key == Some(key);
        let language = self.language;
        let mut cells = div()
            .w_full()
            .flex()
            .items_center()
            .text_size(px(TABLE_FONT))
            .line_height(px(TABLE_LINE))
            .child(
                div()
                    .flex_1()
                    .min_w(px(160.))
                    .px(px(8.))
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(row.leaf_frame.clone().unwrap_or_else(|| {
                        language
                            .text(TextKey::MemoryAllocationUnresolved)
                            .to_owned()
                    })),
            )
            .child(allocation_cell(allocation_bytes(row.allocated_bytes), 100.))
            .child(allocation_cell(row.allocated_count.to_string(), 84.))
            .child(allocation_cell(row.sample_rows.to_string(), 90.));
        if kind == AdvancedMemoryKind::Native {
            cells = cells.child(allocation_cell(allocation_bytes(row.net_bytes), 100.));
        }
        div().w_full().flex_shrink_0().child(
            Button::new(("allocation-hotspot", index))
                .ghost()
                .w_full()
                .h(px(allocation_row_height(kind)))
                .p_0()
                .rounded(px(0.))
                .bg(if selected {
                    colors.selected_row
                } else if index.is_multiple_of(2) {
                    colors.panel
                } else {
                    colors.section_background
                })
                .text_color(colors.text)
                .accessibility_label(format!(
                    "{} · {}",
                    row.leaf_frame.as_deref().unwrap_or("—"),
                    allocation_site(row, language)
                ))
                .tooltip(format!(
                    "{}\n{}",
                    row.leaf_frame.as_deref().unwrap_or("—"),
                    allocation_site(row, language)
                ))
                .child(cells)
                .on_click(cx.listener(move |this, _, _, cx| this.show_heap_stack(key, cx))),
        )
    }

    fn heap_stack_detail(
        &self,
        kind: AdvancedMemoryKind,
        data: &HeapDataset,
        index: usize,
        row: &HeapProfileRow,
        colors: &studio::StudioColors,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = self.language;
        let key = StackKey {
            trace: data.page.source_digest,
            page: data.page.offset,
            window: data.page.window,
            upid: data.upid,
            kind,
            row: index,
        };
        let stack_ui = &self.memory_advanced.stack;
        let open = stack_ui.key == Some(key);
        let mut card = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .p(px(8.))
            .child(studio::supporting(allocation_site(row, lang), colors));
        if kind == AdvancedMemoryKind::Native {
            card = card.child(studio::supporting(
                lang.format(
                    TextKey::MemoryAllocationNetCount,
                    &[("count", &row.net_count)],
                ),
                colors,
            ));
        }
        if !open {
            return card;
        }
        let upid = row.upid;
        card = card.child(
            toolbar_button(
                ("heap-profile-impact", index),
                tr(
                    lang,
                    "Analyze system impact in this trace",
                    "在同轨迹分析系统影响",
                ),
                !self.busy && !self.memory_diagnosis.impact.is_busy(),
                false,
                colors,
            )
            .when(kind == AdvancedMemoryKind::Native, |button| {
                super::presentation::action(
                    button,
                    !self.busy && !self.memory_diagnosis.impact.is_busy(),
                    false,
                    colors,
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| this.open_heap_impact(kind, upid, cx))),
        );
        let stack = match &stack_ui.result {
            Some(Ok(stack)) => stack,
            Some(Err(error)) => return card.child(studio::selectable(error.clone())),
            None => {
                return card.child(studio::supporting(
                    tr(lang, "Loading stack…", "正在读取调用栈…"),
                    colors,
                ));
            }
        };
        card = card
            .child(studio::supporting(
                format!(
                    "{}: {:?} · {} {}",
                    tr(lang, "Stack coverage", "栈覆盖状态"),
                    stack.completeness,
                    stack.frames.len(),
                    tr(lang, "frames", "帧")
                ),
                colors,
            ))
            .child(
                toolbar_button(
                    ("heap-profile-reverse", index),
                    if stack_ui.root_first {
                        tr(lang, "Root → leaf", "根 → 叶")
                    } else {
                        tr(lang, "Leaf → root", "叶 → 根")
                    },
                    true,
                    false,
                    colors,
                )
                .when(kind == AdvancedMemoryKind::Native, |button| {
                    super::presentation::action(button, true, false, colors)
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.memory_advanced.stack.root_first = !this.memory_advanced.stack.root_first;
                    cx.notify();
                })),
            );
        let abi = data._capture.as_ref().and_then(|capture| capture.abi);
        if kind == AdvancedMemoryKind::Native {
            if let Some(abi) = abi {
                card = card.child(
                    toolbar_button(
                        ("heap-profile-symbols", index),
                        tr(lang, "Load matching ELF symbols", "加载匹配的 ELF 符号"),
                        !stack_ui.symbol_loading,
                        false,
                        colors,
                    )
                    .when(kind == AdvancedMemoryKind::Native, |button| {
                        super::presentation::action(button, !stack_ui.symbol_loading, false, colors)
                    })
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.choose_native_symbols(key, abi, cx)),
                    ),
                );
            } else {
                card = card.child(studio::supporting(
                    tr(
                        lang,
                        "Verified process ABI unavailable; only recorded frame data is shown.",
                        "缺少已验证的进程 ABI，仅显示轨迹中记录的帧。",
                    ),
                    colors,
                ));
            }
        } else if kind == AdvancedMemoryKind::Art {
            card = card.child(studio::supporting(
                tr(
                    lang,
                    "Source needs a matched app build and an observed APK mapping. A recorded method without verified frame position opens the file without a line.",
                    "源码需匹配应用构建及已观测 APK 映射。只有方法而无已校验帧位置时，仅打开文件，不定位到行。",
                ),
                colors,
            ));
        }
        if let Some(error) = &stack_ui.symbol_error {
            card = card.child(studio::supporting(error.clone(), colors));
        }
        let symbols = abi.and(stack_ui.symbols.as_ref());
        for n in 0..stack.frames.len() {
            let i = if stack_ui.root_first {
                n
            } else {
                stack.frames.len() - 1 - n
            };
            let frame = &stack.frames[i];
            let verified = symbols
                .and_then(|s| s.get(i))
                .and_then(Option::as_ref)
                .map(|frame| &frame.symbol);
            let title = verified
                .map(|s| s.name.as_str())
                .or(frame.managed_method.as_deref())
                .or(frame.name.as_deref())
                .unwrap_or("—");
            let badge = if verified.is_some() {
                TextKey::MemoryAllocationVerified
            } else if frame.managed_method.is_some() {
                TextKey::MemoryAllocationManaged
            } else {
                TextKey::MemoryAllocationRecorded
            };
            let pc = frame
                .relative_pc
                .map(|pc| format!("0x{pc:x}"))
                .unwrap_or_else(|| "—".into());
            let verified_address = verified
                .map(|symbol| format!(" · ELF VA 0x{:x} · +0x{:x}", symbol.address, symbol.offset))
                .unwrap_or_default();
            let module = frame.module.as_deref().unwrap_or("—");
            let evidence = lang.format(
                TextKey::MemoryAllocationRawFrame,
                &[
                    ("module", &module),
                    ("pc", &pc),
                    ("build", &frame.build_id.as_deref().unwrap_or("—")),
                    ("verified", &verified_address),
                ],
            );
            let mut frame_row = div()
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .border_b_1()
                .border_color(colors.border)
                .py(px(6.))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .child(
                            studio::supporting(format!("#{i}"), colors)
                                .w(px(28.))
                                .flex_shrink_0(),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(TABLE_FONT))
                                .line_height(px(TABLE_LINE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(studio::selectable(title.to_owned())),
                        ),
                )
                .child(
                    studio::supporting(module.to_owned(), colors)
                        .whitespace_nowrap()
                        .text_ellipsis(),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(studio::supporting(lang.text(badge), colors))
                        .child(allocation_evidence(
                            ("allocation-frame-evidence", i),
                            evidence,
                            lang,
                            colors,
                            kind == AdvancedMemoryKind::Native,
                        )),
                );
            if let Some(request) = stack_ui.art_source_request(data, key, i) {
                frame_row = frame_row.child(
                    toolbar_button(
                        ("heap-verified-art-source", i),
                        tr(
                            lang,
                            "Verify ART method & open source",
                            "校验 ART 方法并打开源码",
                        ),
                        !self.busy,
                        false,
                        colors,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.art_source_request_is_current(&request) {
                            cx.emit(request.clone());
                        }
                    })),
                );
            }
            if let Some(hint) = verified.and_then(|symbol| symbol.source_hint.as_ref()) {
                let label = if hint.unique_file_key {
                    tr(
                        lang,
                        "DWARF line candidate (source snapshot not verified)",
                        "DWARF 行号候选（源码快照未校验）",
                    )
                } else {
                    tr(
                        lang,
                        "DWARF line candidate (ambiguous file key)",
                        "DWARF 行号候选（编译器路径有歧义）",
                    )
                };
                frame_row = frame_row.child(studio::selectable(format!(
                    "    {label}: {}:{}",
                    hint.compiler_path, hint.line
                )));
                if let Some(request) = stack_ui.source_request(key, i) {
                    frame_row = frame_row.child(
                        toolbar_button(
                            ("heap-verified-native-source", i),
                            tr(lang, "Verify & open source", "校验并打开源码"),
                            !self.busy,
                            false,
                            colors,
                        )
                        .when(kind == AdvancedMemoryKind::Native, |button| {
                            super::presentation::action(button, !self.busy, false, colors)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.native_source_request_is_current(&request) {
                                cx.emit(request.clone());
                            }
                        })),
                    );
                }
            }
            card = card.child(frame_row);
        }
        card
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aps_perfetto::{TraceProcessor, heap_profile::HeapStackCompleteness};

    #[::core::prelude::v1::test]
    fn selected_hotspot_rejects_other_trace_page_window_process_and_kind() {
        let trace = SourceDigest::from_bytes([1; 32]);
        let window = Some(HeapProfileWindow {
            start_ns: 10,
            end_ns: 20,
        });
        let key = StackKey {
            trace,
            page: 100,
            window,
            upid: Some(7),
            kind: AdvancedMemoryKind::Native,
            row: 2,
        };
        assert!(key.matches_page(trace, 100, window, Some(7), AdvancedMemoryKind::Native, 3));
        for stale in [
            StackKey {
                trace: SourceDigest::from_bytes([2; 32]),
                ..key
            },
            StackKey { page: 0, ..key },
            StackKey {
                window: None,
                ..key
            },
            StackKey { upid: None, ..key },
            StackKey {
                kind: AdvancedMemoryKind::Art,
                ..key
            },
            StackKey { row: 3, ..key },
        ] {
            assert!(!stale.matches_page(
                trace,
                100,
                window,
                Some(7),
                AdvancedMemoryKind::Native,
                3
            ));
        }
    }

    #[::core::prelude::v1::test]
    fn signed_bytes_preserve_negative_net_deltas_and_minimum_integer() {
        assert_eq!(allocation_bytes(0), "0 B");
        assert_eq!(allocation_bytes(1024), "1.0 KiB");
        assert_eq!(allocation_bytes(-1024), "-1.0 KiB");
        assert!(allocation_bytes(i64::MIN).starts_with('-'));
    }

    #[::core::prelude::v1::test]
    fn allocation_workspace_separates_hotspots_from_stack_details() {
        let source = include_str!("callstack.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let workspace = source
            .split_once("fn render_allocation_workspace(")
            .unwrap()
            .1;
        assert!(workspace.contains("h_resizable("));
        assert!(workspace.contains("\"allocation-hotspot-rows\""));
        assert!(workspace.contains("\"allocation-stack-details\""));
        assert!(workspace.contains("allocation_selection(data, kind)"));
        let row = source
            .split_once("fn allocation_hotspot_row(")
            .unwrap()
            .1
            .split_once("fn heap_stack_detail(")
            .unwrap()
            .0;
        assert!(!row.contains("heap_stack_detail"));
        assert!(row.contains("show_heap_stack(key, cx)"));
        assert!(row.contains("row.allocated_bytes"));
        assert!(row.contains("row.sample_rows"));
    }

    #[::core::prelude::v1::test]
    fn native_allocation_presentation_keeps_art_density_and_scope_guards() {
        assert_eq!(allocation_row_height(AdvancedMemoryKind::Native), 32.);
        assert_eq!(allocation_row_height(AdvancedMemoryKind::Art), 28.);
        let source = include_str!("callstack.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let filters = source
            .split_once("fn heap_window_controls(")
            .unwrap()
            .1
            .split_once("fn show_heap_stack(")
            .unwrap()
            .0;
        assert!(filters.contains(".when(native, |this|"));
        assert!(filters.contains(".flex_col()"));
        assert!(
            filters.contains("bounds.start_ns <= start && start < end && end <= bounds.end_ns")
        );
        assert!(filters.contains("d.page.source_digest != key.0"));
        assert!(filters.contains("this.query_advanced_memory("));
        let workspace = source
            .split_once("fn render_allocation_workspace(")
            .unwrap()
            .1
            .split_once("fn allocation_hotspot_row(")
            .unwrap()
            .0;
        assert!(workspace.contains("native_allocation_empty("));
        assert!(workspace.contains(".overflow_x_scrollbar()"));
        assert!(workspace.contains(".overflow_y_scrollbar()"));
        assert!(workspace.contains("h_resizable("));
    }

    #[::core::prelude::v1::test]
    fn art_frame_mapping_needs_exact_installed_apk_or_dex_entry() {
        let apk = "/data/app/token/example.app/base.apk";
        assert!(apk_owns_mapping(apk, apk));
        assert!(apk_owns_mapping(apk, &format!("{apk}!classes.dex")));
        assert!(apk_owns_mapping(apk, &format!("{apk}!classes2.dex")));
        for other in [
            "/system/framework/base.apk",
            "base.apk",
            "/data/app/token/example.app/base.apk.extra",
            "/data/app/token/example.app/base.apk!classes/secondary.dex",
            "/data/app/token/example.app/oat/arm64/base.odex",
            "/memfd:jit-cache",
        ] {
            assert!(!apk_owns_mapping(apk, other));
        }
    }

    #[::core::prelude::v1::test]
    fn native_source_request_requires_line_and_tracks_stack_and_elf_replacement() {
        let digest = SourceDigest::from_bytes([1; 32]);
        let key = StackKey {
            trace: digest,
            page: 0,
            window: None,
            upid: Some(1),
            kind: AdvancedMemoryKind::Native,
            row: 0,
        };
        let symbol = NativeSymbol {
            name: "allocate".into(),
            address: 42,
            offset: 2,
            source_hint: None,
        };
        let mut state = StackUi {
            key: Some(key),
            symbols: Some(vec![Some(ResolvedFrame {
                symbol,
                elf_digest: digest,
            })]),
            ..StackUi::default()
        };
        assert!(state.source_request(key, 0).is_none());
        state.symbols.as_mut().unwrap()[0]
            .as_mut()
            .unwrap()
            .symbol
            .source_hint = Some(aps_perfetto::native_symbols::NativeSourceHint {
            compiler_path: "native/usage.c".into(),
            line: 1,
            unique_file_key: true,
        });
        let request = state.source_request(key, 0).unwrap();
        assert!(
            state
                .source_request(StackKey { row: 1, ..key }, 0)
                .is_none()
        );
        assert!(state.source_request(key, 1).is_none());
        state.symbol_loading = true;
        assert!(state.source_request(key, 0).is_none());
        state.symbol_loading = false;
        state.generation += 1;
        let reopened = state.source_request(key, 0).unwrap();
        assert!(reopened != request);
        state.symbols.as_mut().unwrap()[0]
            .as_mut()
            .unwrap()
            .elf_digest = SourceDigest::from_bytes([2; 32]);
        assert!(state.source_request(key, 0).unwrap() != reopened);
        state.invalidate(AdvancedMemoryKind::Art);
        assert!(state.source_request(key, 0).is_some());
        let prior_generation = state.generation;
        state.invalidate(AdvancedMemoryKind::Native);
        assert_eq!(state.generation, prior_generation + 1);
        assert!(state.source_request(key, 0).is_none());
    }

    #[::core::prelude::v1::test]
    #[ignore = "requires a real usage-fixture trace, corresponding ELF, and observed process ELF header"]
    fn native_device_fixture_handoff() {
        let path = |key| PathBuf::from(std::env::var_os(key).expect("missing fixture artifact"));
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let cancel = CancellationToken::new();
        let abi =
            ElfAbi::from_elf_header(&std::fs::read(path("APS_NATIVE_FIXTURE_EXE_HEADER")).unwrap())
                .unwrap();
        let trace = TraceSession::open(
            TraceProcessor::from_repository(&repository, &cancel).unwrap(),
            &path("APS_NATIVE_FIXTURE_TRACE"),
            &cancel,
        )
        .unwrap();
        let page = trace
            .heap_profile(HeapProfileKind::Native, None, 0, 1, &cancel)
            .unwrap();
        assert!(page.rows[0].allocated_bytes >= 8 * 1024 * 1024);
        let stack = trace.heap_callstack(&page, 0, &cancel).unwrap();
        assert_eq!(stack.completeness, HeapStackCompleteness::Complete);
        let file = NativeSymbolFile::open(&path("APS_NATIVE_FIXTURE_ELF"), &cancel).unwrap();
        let resolved = resolve_native_frames(&file, abi, &stack)
            .unwrap()
            .into_iter()
            .flatten()
            .find(|frame| frame.symbol.name == "allocate_fixture_native_pages")
            .unwrap();
        let evidence = NativeLineEvidence {
            elf_digest: resolved.elf_digest,
            hint: resolved.symbol.source_hint.unwrap(),
        };
        assert_eq!(evidence.hint.compiler_path.as_ref(), "./native/usage.c");
        let source =
            std::fs::read_to_string(repository.join("tools/memory-usage-fixture/native/usage.c"))
                .unwrap();
        crate::source::memory_native::tests::assert_immutable_handoff(
            &evidence,
            &source,
            "unsigned char *bytes = malloc(size);",
        );
        eprintln!(
            "{} B allocated · {} frames · {} → {}:{}",
            page.rows[0].allocated_bytes,
            stack.frames.len(),
            resolved.symbol.name,
            evidence.hint.compiler_path,
            evidence.hint.line,
        );
    }
}
