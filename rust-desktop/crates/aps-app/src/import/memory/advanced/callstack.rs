use super::*;
use crate::source::{memory_art::ArtMethodEvidence, memory_native::NativeLineEvidence};
use aps_perfetto::{
    heap_profile::{HeapCallstack, HeapProfileRow, HeapProfileWindow, HeapStackFrame},
    native_symbols::{ElfAbi, NativeFrameAddress, NativeSymbol, NativeSymbolFile},
};
use gpui_kit::component::input::{Input, InputState};

#[derive(Clone, Copy, PartialEq, Eq)]
struct StackKey {
    trace: SourceDigest,
    page: usize,
    window: Option<HeapProfileWindow>,
    upid: Option<u64>,
    kind: AdvancedMemoryKind,
    row: usize,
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
        let key = (data.page.source_digest, kind);
        if self
            .memory_advanced
            .stack
            .filter
            .as_ref()
            .is_none_or(|filter| filter.key != key)
        {
            let upid = cx.new(|cx| InputState::new(window, cx).placeholder("UPID"));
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
            .flex_col()
            .gap_1()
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
                    .child(
                        div()
                            .w(px(85.))
                            .child(Input::new(&upid).disabled(self.busy)),
                    )
                    .child(
                        div()
                            .w(px(165.))
                            .child(Input::new(&start).disabled(self.busy)),
                    )
                    .child(
                        div()
                            .w(px(165.))
                            .child(Input::new(&end).disabled(self.busy)),
                    )
                    .child(
                        toolbar_button(
                            "heap-profile-window",
                            tr(lang, "Apply trace window", "应用轨迹时间窗"),
                            !self.busy,
                            false,
                            colors,
                        )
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
        if data.page.source_digest != key.trace
            || data.page.offset != key.page
            || data.page.window != key.window
            || data.upid != key.upid
        {
            return;
        }
        let stack = &mut self.memory_advanced.stack;
        stack.generation = stack.generation.wrapping_add(1);
        stack.symbol_error = None;
        let generation = stack.generation;
        if stack.key == Some(key) {
            stack.key = None;
            stack.result = None;
            stack.symbols = None;
            stack.symbol_loading = false;
            cx.notify();
            return;
        }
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

    pub(super) fn heap_stack_row(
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
        let header = format!(
            "PID {} · UPID {} · {} · #{} · {} {} · {} / {} B{}\n{}",
            row.pid,
            row.upid,
            row.heap_name.as_deref().unwrap_or("—"),
            row.callsite_id,
            row.sample_rows,
            tr(lang, "samples", "条样本"),
            row.allocated_count,
            row.allocated_bytes,
            if kind == AdvancedMemoryKind::Native {
                format!(" · net {} / {} B", row.net_count, row.net_bytes)
            } else {
                String::new()
            },
            row.leaf_frame
                .as_deref()
                .unwrap_or(tr(lang, "Unresolved leaf", "叶帧未解析")),
        );
        let mut card = studio::card(colors)
            .p(px(6.))
            .child(studio::selectable(header))
            .child(
                toolbar_button(
                    ("heap-profile-stack", index),
                    if open {
                        tr(lang, "Close call stack", "收起调用栈")
                    } else {
                        tr(lang, "Open call stack", "展开调用栈")
                    },
                    true,
                    open,
                    colors,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.show_heap_stack(key, cx))),
            );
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
                tr(lang, "verified ELF function", "已校验 ELF 函数")
            } else if frame.managed_method.is_some() {
                tr(lang, "managed method · recorded", "托管方法 · 轨迹记录")
            } else {
                tr(lang, "recorded / unresolved", "轨迹记录／未解析")
            };
            let pc = frame
                .relative_pc
                .map(|pc| format!("0x{pc:x}"))
                .unwrap_or_else(|| "—".into());
            let verified_address = verified
                .map(|symbol| format!(" · ELF VA 0x{:x} · +0x{:x}", symbol.address, symbol.offset))
                .unwrap_or_default();
            card = card.child(studio::selectable(format!(
                "#{i}  {title} · {badge} · {} · {} {pc} · ELF {}{verified_address}",
                frame.module.as_deref().unwrap_or("—"),
                tr(lang, "recorded PC", "轨迹 PC"),
                frame.build_id.as_deref().unwrap_or("—")
            )));
            if let Some(request) = stack_ui.art_source_request(data, key, i) {
                card = card.child(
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
                card = card.child(studio::selectable(format!(
                    "    {label}: {}:{}",
                    hint.compiler_path, hint.line
                )));
                if let Some(request) = stack_ui.source_request(key, i) {
                    card = card.child(
                        toolbar_button(
                            ("heap-verified-native-source", i),
                            tr(lang, "Verify & open source", "校验并打开源码"),
                            !self.busy,
                            false,
                            colors,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.native_source_request_is_current(&request) {
                                cx.emit(request.clone());
                            }
                        })),
                    );
                }
            }
        }
        card
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aps_perfetto::{TraceProcessor, heap_profile::HeapStackCompleteness};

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
