use super::*;

impl Studio {
    pub(super) fn open_frame_layout(
        &mut self,
        request: &FrameLayoutInspectionRequest,
        cx: &mut Context<Self>,
    ) {
        self.inspector.update(cx, |inspector, cx| {
            inspector.set_target(request.device_serial.clone(), cx)
        });
        self.navigate(Destination::LayoutInspector, cx);
    }

    pub(super) fn invalidate_ai(
        &mut self,
        origin: Destination,
        current_identity: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if origin == Destination::Memory && self.destination == Destination::Memory {
            self.ai_request_epoch.cancel();
        }
        let changed = origin != Destination::Cpu || self.ai_origin_identity != current_identity;
        if self.ai_origin == Some(origin) && changed {
            self.ai.update(cx, |ai, cx| ai.invalidate_origin(cx));
            self.ai_origin = None;
            self.ai_origin_identity = None;
            cx.notify();
        }
    }

    /// Build a stable identity from profiler-owned evidence only. The shell
    /// rewrites request run metadata while binding, so those fields must not
    /// participate in later profiler notification comparisons.
    pub(super) fn ai_request_identity(request: &aps_ai::AnalysisRequest) -> Option<String> {
        if request.profiler != "cpu" {
            return None;
        }
        let payload = request
            .evidence
            .iter()
            .find(|evidence| evidence.kind == "profiler-selection")?
            .payload
            .as_object()?;
        let source_digest = payload.get("sourceDigest")?.as_str()?;
        let query_generation = payload.get("queryGeneration")?.as_u64()?;
        let view = payload.get("view")?.as_str()?;
        let direction = payload.get("direction")?.as_str()?;
        let weight_type = payload.get("weightType")?.as_str()?;
        let start = payload.get("startNanos")?.to_string();
        let end = payload.get("endNanos")?.to_string();
        Some(format!(
            "cpu|{}|{}|{}|{}|{}|{}|{}",
            source_digest, query_generation, view, direction, weight_type, start, end
        ))
    }
    pub(crate) fn open_source_symbol(
        &mut self,
        symbol: String,
        resource: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_destination(Destination::SourceWorkspaces, cx);
        self.source.update(cx, |source, cx| {
            source.navigate_to_symbol(symbol, resource, cx)
        });
        cx.notify();
    }

    pub(super) fn memory_source_request_current(
        &self,
        epoch: u64,
        request: &OpenVerifiedMemoryField,
        cx: &Context<Self>,
    ) -> bool {
        self.memory_source_request_epoch
            .accepts(epoch, Destination::Memory, self.destination)
            && self
                .imports
                .get(&Destination::Memory)
                .and_then(|memory| {
                    memory
                        .read(cx)
                        .diagnosis_field_request(&request.declaring_class, &request.field_name)
                })
                .as_ref()
                == Some(request)
    }

    pub(super) fn open_verified_native_source(
        &mut self,
        request: OpenVerifiedNativeSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(epoch) = self.memory_source_request_epoch.begin() else {
            return;
        };
        let is_current =
            move |studio: &Self, request: &OpenVerifiedNativeSource, cx: &Context<Self>| {
                studio.memory_source_request_epoch.accepts(
                    epoch,
                    Destination::Memory,
                    studio.destination,
                ) && studio
                    .imports
                    .get(&Destination::Memory)
                    .is_some_and(|memory| memory.read(cx).native_source_request_is_current(request))
            };
        if !is_current(self, &request, cx) {
            return;
        }
        let chinese = self.settings.language.resolved() == Language::SimplifiedChinese;
        let resolver = self.source.read(cx).native_source_resolver();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                if chinese {
                    "选择受信任的 Native 源码凭证"
                } else {
                    "Choose a trusted Native source receipt"
                }
                .into(),
            ),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = match picker.await {
                Ok(Ok(Some(paths))) if paths.len() == 1 => {
                    let path = paths[0].clone();
                    let evidence = request.evidence.clone();
                    cx.background_executor()
                        .spawn(async move { resolver.resolve(&path, &evidence) })
                        .await
                }
                Ok(Err(error)) => Err(error.to_string()),
                _ => return,
            };
            let _ = this.update_in(cx, |studio, _, cx| {
                if !is_current(studio, &request, cx) {
                    return;
                }
                studio.memory_source_request_epoch.cancel();
                match result {
                    Ok(location) => {
                        studio.set_destination(Destination::SourceWorkspaces, cx);
                        studio.source.update(cx, |source, cx| {
                            source.navigate_to_verified_memory_source(location, cx)
                        });
                    }
                    Err(error) => {
                        studio.notice = Some(format!(
                            "{}: {error}",
                            if chinese {
                                "无法验证 Native 源码位置"
                            } else {
                                "Could not verify Native source"
                            }
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_verified_art_source(
        &mut self,
        request: OpenVerifiedArtSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(epoch) = self.memory_source_request_epoch.begin() else {
            return;
        };
        let current = move |studio: &Self, request: &OpenVerifiedArtSource, cx: &Context<Self>| {
            studio.memory_source_request_epoch.accepts(
                epoch,
                Destination::Memory,
                studio.destination,
            ) && studio
                .imports
                .get(&Destination::Memory)
                .is_some_and(|memory| memory.read(cx).art_source_request_is_current(request))
        };
        if !current(self, &request, cx) {
            return;
        }
        let chinese = self.settings.language.resolved() == Language::SimplifiedChinese;
        let resolver = self.source.read(cx).art_source_resolver();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                if chinese {
                    "选择受信任的 ART 构建凭证"
                } else {
                    "Choose a trusted ART build receipt"
                }
                .into(),
            ),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = match picker.await {
                Ok(Ok(Some(paths))) if paths.len() == 1 => {
                    let path = paths[0].clone();
                    let evidence = request.evidence.clone();
                    cx.background_executor()
                        .spawn(async move { resolver.resolve(&path, &evidence) })
                        .await
                }
                Ok(Err(error)) => Err(error.to_string()),
                _ => return,
            };
            let _ = this.update_in(cx, |studio, _, cx| {
                if !current(studio, &request, cx) {
                    return;
                }
                studio.memory_source_request_epoch.cancel();
                match result {
                    Ok(location) => {
                        studio.set_destination(Destination::SourceWorkspaces, cx);
                        studio.source.update(cx, |source, cx| {
                            source.navigate_to_verified_art_method(
                                request.evidence.method.clone(),
                                location,
                                cx,
                            )
                        });
                    }
                    Err(error) => {
                        let message = if chinese {
                            "无法验证 ART 方法"
                        } else {
                            "Could not verify ART method"
                        };
                        studio.notice = Some(format!("{message}: {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_verified_memory_field(
        &mut self,
        request: OpenVerifiedMemoryField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(epoch) = self.memory_source_request_epoch.begin() else {
            return;
        };
        if !self.memory_source_request_current(epoch, &request, cx) {
            return;
        }
        let language = self.settings.language.resolved();
        let chinese = language == Language::SimplifiedChinese;
        let resolver = self.source.read(cx).memory_field_resolver();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                if chinese {
                    "选择受信任的本地构建凭证"
                } else {
                    "Choose a trusted local build receipt"
                }
                .into(),
            ),
        });
        cx.spawn_in(window, async move |this, cx| {
            let receipt = match picker.await {
                Ok(Ok(Some(paths))) if paths.len() == 1 => {
                    let path = paths[0].clone();
                    let request = request.clone();
                    cx.background_executor()
                        .spawn(async move {
                            let receipt = BuildReceipt::read(&path)?;
                            receipt.verify_capture(&request)?;
                            Ok::<_, String>(receipt)
                        })
                        .await
                }
                Ok(Err(error)) => Err(error.to_string()),
                _ => return,
            };
            let result = match receipt {
                Err(error) => Err(error),
                Ok(receipt) => {
                    let mapping_path = if receipt.needs_mapping() {
                        let picker = this
                            .update_in(cx, |studio, _, cx| {
                                studio
                                    .memory_source_request_current(epoch, &request, cx)
                                    .then(|| {
                                        cx.prompt_for_paths(PathPromptOptions {
                                            files: true,
                                            directories: false,
                                            multiple: false,
                                            prompt: Some(
                                                if chinese {
                                                    "选择凭证对应的 mapping.txt"
                                                } else {
                                                    "Choose the receipt's mapping.txt"
                                                }
                                                .into(),
                                            ),
                                        })
                                    })
                            })
                            .ok()
                            .flatten();
                        let Some(picker) = picker else { return };
                        match picker.await {
                            Ok(Ok(Some(paths))) if paths.len() == 1 => Some(paths[0].clone()),
                            _ => return,
                        }
                    } else {
                        None
                    };
                    let request = request.clone();
                    cx.background_executor()
                        .spawn(async move {
                            resolver.resolve(&receipt, &request, mapping_path.as_deref())
                        })
                        .await
                }
            };
            let _ = this.update_in(cx, |studio, _, cx| {
                if !studio.memory_source_request_current(epoch, &request, cx) {
                    return;
                }
                studio.memory_source_request_epoch.cancel();
                match result {
                    Ok(field) => {
                        studio.set_destination(Destination::SourceWorkspaces, cx);
                        studio.source.update(cx, |source, cx| {
                            source.navigate_to_verified_memory_field(field, cx)
                        });
                    }
                    Err(error) => {
                        studio.notice = Some(format!(
                            "{}: {error}",
                            if chinese {
                                "无法验证字段源码位置"
                            } else {
                                "Could not verify field source"
                            }
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn prepare_ai(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ai_request_epoch.cancel();
        let origin = self.destination;
        if origin == Destination::Cpu
            && let Some(query) = self.cpu.read(cx).firefox_ai_query()
        {
            let query = match query {
                Ok(query) => query,
                Err(error) => {
                    self.present_ai_request(origin, Err(error), window, cx);
                    return;
                }
            };
            let epoch = match self.ai_request_epoch.begin() {
                Ok(epoch) => epoch,
                Err(error) => {
                    self.present_ai_request(origin, Err(error), window, cx);
                    return;
                }
            };
            let binding = query.binding;
            cx.spawn_in(window, async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { query.wait() })
                    .await;
                let _ = this.update_in(cx, |studio, window, cx| {
                    if !studio
                        .ai_request_epoch
                        .accepts(epoch, origin, studio.destination)
                    {
                        return;
                    }
                    studio.ai_request_epoch.cancel();
                    if !studio.cpu.read(cx).firefox_ai_binding_is_current(binding) {
                        return;
                    }
                    studio.present_ai_request(origin, result, window, cx);
                });
            })
            .detach();
            return;
        }
        let result = match origin {
            Destination::Cpu => self.cpu.read(cx).analysis_request(),
            Destination::MethodRecording => self.method.read(cx).analysis_request(),
            Destination::LayoutInspector => self.inspector.read(cx).analysis_request(),
            Destination::SourceWorkspaces => self.source.read(cx).analysis_request(),
            Destination::Trace => self.trace.read(cx).analysis_request(),
            Destination::Frame => self.frame.read(cx).analysis_request(),
            Destination::Benchmark => self.benchmark.read(cx).analysis_request(),
            kind => self
                .imports
                .get(&kind)
                .ok_or_else(|| {
                    self.settings
                        .language
                        .text(TextKey::ShellSelectProfilerFirst)
                        .to_owned()
                })
                .and_then(|workspace| workspace.read(cx).analysis_request()),
        };
        self.present_ai_request(origin, result, window, cx);
    }

    /// Present a local preflight; this never sends evidence to a provider.
    pub(crate) fn present_ai_request(
        &mut self,
        origin: Destination,
        result: Result<aps_ai::AnalysisRequest, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ai_request_epoch.cancel();
        let result = match (origin, result) {
            (Destination::Memory, Ok(request)) if request.is_memory_hprof() => {
                let plan = self.source.read(cx).memory_source_plan();
                if let Some(plan) = plan {
                    self.prepare_memory_source_request(request, plan, window, cx);
                    return;
                }
                Ok(request)
            }
            (_, result) => result,
        };
        if origin == Destination::Memory {
            // Finish the current UI update before binding. Navigation, a changed
            // snapshot, or a newer request must invalidate even this short handoff.
            let epoch = match self.ai_request_epoch.begin() {
                Ok(epoch) => epoch,
                Err(error) => {
                    self.bind_ai_request(origin, Err(error), None, window, cx);
                    return;
                }
            };
            let studio = cx.entity();
            window.defer(cx, move |window, cx| {
                studio.update(cx, |studio, cx| {
                    if studio
                        .ai_request_epoch
                        .take_current(epoch, origin, studio.destination)
                    {
                        studio.bind_ai_request(origin, result, None, window, cx);
                    }
                });
            });
        } else {
            self.bind_ai_request(origin, result, None, window, cx);
        }
    }

    pub(super) fn prepare_memory_source_request(
        &mut self,
        request: aps_ai::AnalysisRequest,
        plan: crate::source::memory_ai::MemorySourcePlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Freeze the request identity before asynchronous source lookup; the
        // selected Memory snapshot may change while the lookup runs.
        let binding = request
            .evidence
            .iter()
            .find(|evidence| evidence.kind == "memory-hprof-leak-findings")
            .and_then(|evidence| evidence.payload.get("sourceDigest"))
            .and_then(aps_json::Value::as_str)
            .map(|digest| {
                (
                    request.session_id.clone(),
                    request.generation,
                    digest.to_owned(),
                )
            });
        let epoch = match self.ai_request_epoch.begin() {
            Ok(epoch) => epoch,
            Err(error) => {
                self.bind_ai_request(Destination::Memory, Err(error), None, window, cx);
                return;
            }
        };
        self.ai.update(cx, |ai, cx| ai.invalidate_origin(cx));
        self.ai_origin = None;
        self.notice = Some(
            self.settings
                .language
                .text(TextKey::MemoryAiResolvingSource)
                .into(),
        );
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { plan.enrich(request) })
                .await;
            let _ = this.update_in(cx, |studio, window, cx| {
                if !studio
                    .ai_request_epoch
                    .accepts(epoch, Destination::Memory, studio.destination)
                {
                    return;
                }
                studio.ai_request_epoch.cancel();
                let current = studio
                    .imports
                    .get(&Destination::Memory)
                    .and_then(|memory| memory.read(cx).memory_ai_binding());
                if current != binding || current.is_none() {
                    return;
                }
                match result {
                    Ok((request, guard)) => {
                        studio.bind_ai_request(Destination::Memory, Ok(request), guard, window, cx)
                    }
                    Err(error) => {
                        studio.bind_ai_request(Destination::Memory, Err(error), None, window, cx)
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn bind_ai_request(
        &mut self,
        origin: Destination,
        result: Result<aps_ai::AnalysisRequest, String>,
        source_guard: Option<crate::source::memory_ai::MemorySourceGuard>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(mut request) => {
                let origin_identity = (origin == Destination::Cpu)
                    .then(|| self.cpu.read(cx).ai_context_identity())
                    .flatten()
                    .or_else(|| {
                        (origin == Destination::Cpu)
                            .then(|| Self::ai_request_identity(&request))
                            .flatten()
                    });
                let Some(generation) = self.ai_generation.checked_add(1) else {
                    self.notice = Some(
                        self.settings
                            .language
                            .text(TextKey::ShellAiGenerationExhausted)
                            .into(),
                    );
                    cx.notify();
                    return;
                };
                self.ai_generation = generation;
                request.generation = generation;
                request.run_id = format!("ai-run-{generation}");
                self.ai.update(cx, |ai, cx| {
                    ai.bind_context(request, window, cx);
                    ai.bind_memory_source_guard(source_guard);
                });
                self.ai_origin = Some(origin);
                self.ai_origin_identity = origin_identity;
                self.set_destination(Destination::Ai, cx);
                self.notice = None;
            }
            Err(error) => self.notice = Some(error),
        }
        cx.notify();
    }
    /// Opens the bundled user documentation in the default browser.
    pub(super) fn open_user_guide(&mut self, cx: &mut Context<Self>) {
        // A file:// page cannot load the docsify bundle: it requests markdown with
        // an absolute basePath and browsers block XHR from file://. Serve the tree
        // from loopback instead, matching the Compose launcher.
        match crate::user_guide::url(self.settings.language) {
            Ok(url) => cx.open_url(&url),
            Err(error) => {
                self.notice = Some(error);
                cx.notify();
            }
        }
    }
}
