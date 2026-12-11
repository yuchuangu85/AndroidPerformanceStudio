use super::*;

impl CpuWorkspace {
    pub(crate) fn set_viewer_engine(&mut self, engine: u8, cx: &mut Context<Self>) {
        if engine <= 2 && self.viewer_engine != engine {
            self.viewer_engine = engine;
            self.viewer_epoch = self.viewer_epoch.saturating_add(1);
            cx.notify();
        }
    }

    pub(crate) fn open_selected_viewer(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.shared_busy || self.session.is_none() {
            return;
        }
        match self.viewer_engine {
            1 => self.open_local_firefox(false, cx),
            2 => self.open_online_firefox(cx),
            _ => {
                self.tab = CpuTab::CallTree;
                self.reload(cx);
            }
        }
    }

    pub(super) fn open_local_firefox(&mut self, handoff_to_viewer: bool, cx: &mut Context<Self>) {
        self.open_firefox(FirefoxView::Bundled { handoff_to_viewer }, cx);
    }

    pub(super) fn open_online_firefox(&mut self, cx: &mut Context<Self>) {
        self.open_firefox(FirefoxView::Online, cx);
    }

    pub(super) fn open_firefox(&mut self, mode: FirefoxView, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let Some(root) = self.snapshot_root.clone() else {
            self.error = Some(CpuError::Local(TextKey::CpuViewerStorageUnavailable));
            cx.notify();
            return;
        };
        let mut viewer = self
            .firefox_viewer
            .take()
            .unwrap_or_else(FirefoxViewer::new);
        self.busy = true;
        self.error = None;
        self.export_message = None;
        self.generation += 1;
        let generation = self.generation;
        let viewer_epoch = self.viewer_epoch;
        let chinese = self.language.resolved() == Language::SimplifiedChinese;
        let task = cx.background_executor().spawn(async move {
            let bytes = session
                .lock()
                .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSessionUnavailable))?
                .export_firefox_profile()?;
            let url = match mode {
                FirefoxView::Bundled { .. } => viewer.open(&bytes, &root)?,
                FirefoxView::Online => viewer.open_online(&bytes, &root, chinese)?,
            };
            Ok::<_, CpuError>((viewer, url))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.busy = false;
                if this.viewer_epoch != viewer_epoch {
                    cx.notify();
                    return;
                }
                match result {
                    Ok((viewer, url)) => {
                        let already_open = this.local_viewer_url.as_deref() == Some(url.as_str());
                        this.firefox_viewer = Some(viewer);
                        if !already_open {
                            cx.open_url(&url);
                        }
                        this.local_viewer_url =
                            matches!(mode, FirefoxView::Bundled { .. }).then_some(url);
                        let message = match mode {
                            FirefoxView::Bundled { .. } => TextKey::CpuViewerLocalOpened,
                            FirefoxView::Online => TextKey::CpuViewerOnlineOpened,
                        };
                        this.export_message = Some(this.language.text(message).into());
                        if matches!(
                            mode,
                            FirefoxView::Bundled {
                                handoff_to_viewer: true
                            }
                        ) && !already_open
                            && let Some(studio) = this.studio.clone()
                        {
                            let _ = studio.update(cx, |studio, cx| {
                                studio.show_home_after_external_viewer(cx)
                            });
                        }
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn selected_converter(&self) -> Option<PathBuf> {
        self.converter.clone()
    }

    pub(crate) fn can_accept_captured_profile(&self) -> bool {
        capture_import_available(self.busy, self.shared_busy)
    }

    pub fn set_follow_tooltip(&mut self, follow: bool, cx: &mut Context<Self>) {
        if self.follow_tooltip != follow {
            self.follow_tooltip = follow;
            cx.notify();
        }
    }

    pub fn new(
        language: Language,
        metadata_path: Option<PathBuf>,
        snapshot_root: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            follow_tooltip: false,
            viewer_engine: 0,
            viewer_epoch: 0,
            firefox_viewer: None,
            local_viewer_url: None,
            language,
            metadata_path,
            snapshot_root,
            metadata_error: None,
            association: None,
            recent: None,
            recent_busy: false,
            recent_generation: 0,
            import_cancel: Arc::new(AtomicBool::new(false)),
            import_timing: ImportTiming::default(),
            pending_import_started: None,
            session: None,
            catalog: None,
            comparison: None,
            comparison_busy: false,
            comparison_generation: 0,
            tab: CpuTab::Overview,
            top: None,
            overview_top: None,
            chart: None,
            timeline: None,
            timeline_selection: None,
            timeline_focus: None,
            timeline_highlights: Rc::new(BTreeSet::new()),
            chart_selected: None,
            row_selected: None,
            pending_focus: None,
            chart_hover: None,
            top_sort: TopSort::SelfWeight,
            top_descending: true,
            chart_drag: None,
            chart_hover_position: None,
            chart_scroll: ScrollHandle::new(),
            chart_reset_scroll: false,
            chart_menu: None,
            tree: None,
            tree_generation: 0,
            tree_visible: Rc::new(Vec::new()),
            tree_sizes: Rc::new(Vec::new()),
            tree_content_width: 0.0,
            tree_cache_key: None,
            tree_scroll: VirtualListScrollHandle::new(),
            tree_h_scroll: ScrollHandle::new(),
            top_scroll: ScrollHandle::new(),
            tree_focus: cx.focus_handle(),
            page_focus: cx.focus_handle(),
            converter: None,
            transforms: Vec::new(),
            disassembly: None,
            disassembly_busy: false,
            disassembly_generation: 0,
            disassembly_cancel: Arc::new(AtomicBool::new(false)),
            binary_root: None,
            collapsed: BTreeSet::new(),
            details_visible: true,
            timeline_height: studio::metrics::TIMELINE_DEFAULT_HEIGHT,
            timeline_drag: None,
            export_message: None,
            zoom_start: 0.0,
            zoom_end: 1.0,
            query: Query {
                limit: PAGE_SIZE,
                ..Default::default()
            },
            busy: false,
            shared_busy: false,
            pending_time_input_sync: false,
            generation: 0,
            shared_generation: 0,
            error: None,
            search: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(language.text(TextKey::CpuSearchSymbolsPlaceholder))
            }),
            start: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(language.text(TextKey::CpuStartNsOptionalPlaceholder))
            }),
            end: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(language.text(TextKey::CpuEndNsOptionalPlaceholder))
            }),
            studio: None,
            capture: None,
            _capture_subscription: None,
        }
    }

    pub(crate) fn bind_capture(
        &mut self,
        capture: Entity<CaptureWorkspace>,
        cx: &mut Context<Self>,
    ) {
        self._capture_subscription = Some(cx.observe(&capture, |_, _, cx| cx.notify()));
        self.capture = Some(capture);
        cx.notify();
    }

    /// The shell injects its own weak handle so the page-level "Run AI
    /// Analysis" action can open the shared AI preflight exactly like the
    /// workspace header action does.
    pub fn set_studio(&mut self, studio: WeakEntity<crate::shell::Studio>) {
        self.studio = Some(studio);
    }
    pub fn set_language(
        &mut self,
        language: Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.language = language;
        self.search.update(cx, |state, cx| {
            state.set_placeholder(
                language.text(TextKey::CpuSearchSymbolsPlaceholder),
                window,
                cx,
            )
        });
        self.start.update(cx, |state, cx| {
            state.set_placeholder(
                language.text(TextKey::CpuStartNsOptionalPlaceholder),
                window,
                cx,
            )
        });
        self.end.update(cx, |state, cx| {
            state.set_placeholder(
                language.text(TextKey::CpuEndNsOptionalPlaceholder),
                window,
                cx,
            )
        });
        cx.notify();
    }
    pub fn open_artifact(&mut self, path: PathBuf, digest: SourceDigest, cx: &mut Context<Self>) {
        self.open_path(path, None, Some(digest), cx);
    }
    /// Debug-only verification seam: open a picked CPU source on launch without
    /// driving the platform file picker.
    pub(crate) fn open_debug_source(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.open_path(path, None, None, cx);
    }
    pub fn analysis_request(&self) -> Result<aps_ai::AnalysisRequest, String> {
        use crate::evidence::{clipped, object, request};
        if firefox_ai::uses_live_browser(self.viewer_engine) {
            return Err("Local Firefox Profiler analysis requires a live browser query; native CPU evidence is not a fallback.".into());
        }
        if self.busy {
            return Err(self.language.text(TextKey::ProfilerCpuWaitQuery).into());
        }
        let catalog = self.catalog.as_ref().ok_or_else(|| {
            self.language
                .text(TextKey::ProfilerCpuImportFirst)
                .to_owned()
        })?;
        let rows = if let Some(page) = &self.top {
            page.rows
                .iter()
                .take(12)
                .map(|row| {
                    object([
                        ("symbol", clipped(&row.name, 512).into()),
                        ("inclusiveWeight", row.inclusive_weight.into()),
                        ("selfWeight", row.self_weight.into()),
                        ("sampleCount", row.sample_count.into()),
                    ])
                })
                .collect::<Vec<_>>()
        } else if let Some(tree) = &self.tree {
            tree.rows
                .iter()
                .take(12)
                .map(|row| {
                    object([
                        ("symbol", clipped(&row.name, 512).into()),
                        ("depth", row.depth.into()),
                        ("inclusiveWeight", row.inclusive_weight.into()),
                        ("selfWeight", row.self_weight.into()),
                        ("sampleCount", row.sample_count.into()),
                    ])
                })
                .collect::<Vec<_>>()
        } else if let Some(chart) = &self.chart {
            chart
                .blocks
                .iter()
                .filter(|b| self.chart_selected.as_ref().is_none_or(|id| id == &b.id))
                .take(12)
                .map(|b| {
                    object([
                        ("symbol", clipped(&b.label, 512).into()),
                        ("blockKind", format!("{:?}", b.kind).into()),
                        ("sampleCount", b.sample_count.into()),
                        ("sourceCount", b.source_count.into()),
                        ("inclusiveWeight", b.inclusive_weight.into()),
                    ])
                })
                .collect::<Vec<_>>()
        } else {
            return Err(self.language.text(TextKey::ProfilerCpuNoSelection).into());
        };
        request(
            "cpu",
            "Current CPU query; at most 12 visible rows/blocks; symbols but no paths. Samples are not method duration.",
            &format!(
                "{} samples, {} lost samples, {} threads",
                catalog.summary.sample_count,
                catalog.summary.lost_sample_count,
                catalog.summary.thread_count
            ),
            object([
                ("sourceDigest", catalog.source_digest.to_hex().into()),
                ("queryGeneration", self.generation.into()),
                ("view", format!("{:?}", self.tab).into()),
                ("direction", self.query.direction.as_str().into()),
                ("weightType", self.query.weight_type.as_str().into()),
                (
                    "startNanos",
                    self.query.start.map_or(aps_json::Value::Null, Into::into),
                ),
                (
                    "endNanos",
                    self.query.end.map_or(aps_json::Value::Null, Into::into),
                ),
                ("rows", aps_json::Value::Array(rows)),
            ]),
        )
    }

    /// Stable identity for the profiler evidence bound to an AI conversation.
    /// Projection rows arrive asynchronously and are not part of the evidence
    /// identity, so a late row update must not invalidate an already-bound AI
    /// context.
    pub(crate) fn ai_context_identity(&self) -> Option<String> {
        let catalog = self.catalog.as_ref()?;
        let start = self
            .query
            .start
            .map_or_else(|| "null".to_owned(), |value| value.to_string());
        let end = self
            .query
            .end
            .map_or_else(|| "null".to_owned(), |value| value.to_string());
        Some(format!(
            "cpu|{}|{}|{:?}|{}|{}|{}|{}",
            catalog.source_digest,
            self.generation,
            self.tab,
            self.query.direction.as_str(),
            self.query.weight_type.as_str(),
            start,
            end
        ))
    }
    pub(super) fn pick_converter_for_import(
        &mut self,
        path: PathBuf,
        recent: Option<RecentCpu>,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let language = self.language;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(language.text(TextKey::CpuSelectSimpleperf).into()),
        });
        cx.spawn(async move |this, cx| {
            let result = picker.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) if paths.len() == 1 => {
                        let converter = paths.into_iter().next().expect("one converter path");
                        if executable_file(&converter) {
                            this.converter = Some(converter);
                            this.error = None;
                            this.busy = false;
                            this.open_path(path, recent, None, cx);
                        } else {
                            this.busy = false;
                            this.error = Some(CpuError::Diagnostic(
                                "Selected simpleperf must be an executable file".into(),
                            ));
                        }
                    }
                    Ok(Err(error)) => {
                        this.busy = false;
                        this.error = Some(error.to_string().into());
                    }
                    _ => this.busy = false,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn pick_file(&mut self, cx: &mut Context<Self>) {
        self.pick_source(None, cx);
    }

    pub(super) fn pick_comparison(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.comparison_busy {
            return;
        }
        self.comparison_generation = self.comparison_generation.wrapping_add(1);
        let generation = self.comparison_generation;
        self.comparison_busy = true;
        self.error = None;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(self.language.text(TextKey::CpuCompareProfiles).into()),
        });
        cx.spawn(async move |this, cx| {
            let result = picker.await;
            this.update(cx, |this, cx| {
                if this.comparison_generation != generation {
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) if paths.len() == 2 => {
                        let mut classes = Vec::with_capacity(2);
                        let mut failure = None;
                        for path in &paths {
                            match classify_cpu_source(path) {
                                Ok(class) if class.rejection().is_none() => classes.push(class),
                                Ok(class) => failure = class.rejection(),
                                Err(error) => failure = Some(error),
                            }
                            if failure.is_some() {
                                break;
                            }
                        }
                        if let Some(error) = failure {
                            this.comparison_busy = false;
                            this.error = Some(error);
                        } else if classes
                            .iter()
                            .any(|class| class.kind == CpuSourceKind::PerfData)
                        {
                            this.pick_comparison_converter(paths, classes, generation, cx);
                        } else {
                            this.start_comparison(paths, classes, None, generation, cx);
                        }
                    }
                    Ok(Ok(_)) => {
                        this.comparison_busy = false;
                        this.error = Some(CpuError::Diagnostic(
                            "Select exactly two CPU profile files to compare".into(),
                        ));
                    }
                    Ok(Err(error)) => {
                        this.comparison_busy = false;
                        this.error = Some(error.to_string().into());
                    }
                    _ => this.comparison_busy = false,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn pick_comparison_converter(
        &mut self,
        comparison_paths: Vec<PathBuf>,
        classes: Vec<CpuSourceClass>,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.language.text(TextKey::CpuSelectSimpleperf).into()),
        });
        cx.spawn(async move |this, cx| {
            let result = picker.await;
            this.update(cx, |this, cx| {
                if this.comparison_generation != generation {
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) if paths.len() == 1 => {
                        let converter = paths.into_iter().next().expect("one converter path");
                        if executable_file(&converter) {
                            this.start_comparison(
                                comparison_paths,
                                classes,
                                Some(converter),
                                generation,
                                cx,
                            );
                        } else {
                            this.comparison_busy = false;
                            this.error = Some(CpuError::Diagnostic(
                                "Selected simpleperf must be an executable file".into(),
                            ));
                        }
                    }
                    Ok(Err(error)) => {
                        this.comparison_busy = false;
                        this.error = Some(error.to_string().into());
                    }
                    _ => this.comparison_busy = false,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn start_comparison(
        &mut self,
        paths: Vec<PathBuf>,
        classes: Vec<CpuSourceClass>,
        converter: Option<PathBuf>,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot_root) = self.snapshot_root.clone() else {
            self.comparison_busy = false;
            self.error = Some(CpuError::Local(
                TextKey::ProfilerCpuSnapshotLocationUnavailable,
            ));
            return;
        };
        self.import_cancel.store(true, Ordering::Release);
        self.import_cancel = Arc::new(AtomicBool::new(false));
        self.error = None;
        let cancel = self.import_cancel.clone();
        let task = cx.background_executor().spawn(async move {
            let converter_ref = converter.as_deref();
            let mut first = load_cpu_import(
                &paths[0],
                classes[0],
                converter_ref,
                None,
                Some(&snapshot_root),
                || cancel.load(Ordering::Acquire),
            )?;
            let mut second = load_cpu_import(
                &paths[1],
                classes[1],
                converter_ref,
                None,
                Some(&snapshot_root),
                || cancel.load(Ordering::Acquire),
            )?;
            let query = Query {
                limit: PAGE_SIZE,
                ..Default::default()
            };
            let baseline = comparison_rows(&mut first.session, &mut second.session, &query)?;
            Ok::<_, CpuError>(CpuComparison {
                baseline_label: first.display_label,
                current_label: second.display_label,
                rows: baseline,
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.comparison_generation != generation {
                    return;
                }
                this.comparison_busy = false;
                match result {
                    Ok(comparison) => {
                        this.comparison = Some(comparison);
                        this.tab = CpuTab::Comparison;
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
    pub(super) fn pick_source(&mut self, recent: Option<RecentCpu>, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        self.busy = true;
        self.error = None;
        let prompt = if recent.is_some() {
            self.language
                .text(TextKey::CpuSelectTheSourceFileForThisSaved)
        } else {
            self.language.text(TextKey::CpuImportSimpleperfProtobuf)
        };
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            let result = picker.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.busy = false;
                match result {
                    Ok(Ok(Some(paths))) if paths.len() == 1 => {
                        let path = paths[0].clone();
                        match classify_cpu_source(&path) {
                            Ok(class) if class.rejection().is_none() => {
                                if class.kind == CpuSourceKind::PerfData {
                                    this.busy = true;
                                    this.pick_converter_for_import(path, recent, generation, cx);
                                } else {
                                    this.busy = false;
                                    this.open_path(path, recent, None, cx);
                                }
                            }
                            Ok(class) => {
                                this.error = class.rejection();
                            }
                            Err(error) => this.error = Some(error),
                        }
                    }
                    Ok(Err(error)) => this.error = Some(error.to_string().into()),
                    _ => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
    pub(super) fn open_path(
        &mut self,
        path: PathBuf,
        recent: Option<RecentCpu>,
        expected: Option<SourceDigest>,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        // File selection time is excluded; source classification/conversion,
        // parsing and the initial shared page query are included. Captured
        // artifacts are loaded here too, but are not local file imports.
        let started = expected.is_none().then(Instant::now);
        self.import_cancel.store(true, Ordering::Release);
        self.import_cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.import_cancel.clone();
        self.generation += 1;
        let generation = self.generation;
        self.busy = true;
        self.error = None;
        self.export_message = None;
        self.metadata_error = None;
        let metadata_path = self.metadata_path.clone();
        let snapshot_root = self.snapshot_root.clone();
        // A standalone perf.data record is converted to the SIMPLEPERF protobuf
        // stream with an explicitly resolved host simpleperf. Conversion runs
        // under the bounded process runner and the result is persisted by digest.
        // A gzip-wrapped profile carries either transport, so it is decompressed
        // and then follows the same route. Anything else is classified before the
        // engine so a non-profile file gets an actionable message instead of
        // "invalid SIMPLEPERF magic".
        let class = match classify_cpu_source(&path) {
            Ok(class) => class,
            Err(error) => {
                self.busy = false;
                self.error = Some(error);
                cx.notify();
                return;
            }
        };
        if let Some(error) = class.rejection() {
            self.busy = false;
            self.error = Some(error);
            cx.notify();
            return;
        }
        let converter = if class.kind == CpuSourceKind::PerfData {
            match resolve_simpleperf(self.converter.as_deref()) {
                Ok(converter) => Some(converter),
                Err(error) => {
                    self.busy = false;
                    self.error = Some(error);
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        let task = cx.background_executor().spawn(async move {
            // Reopen requires an existing digest/generation association before
            // touching the explicitly reselected file, never a stored locator.
            if let Some(recent) = &recent {
                let path = metadata_path
                    .as_deref()
                    .ok_or(CpuError::Local(TextKey::ProfilerCpuMetadataNotConfigured))?;
                validate_recent(path, recent)?;
            }
            let loaded = load_cpu_import(
                &path,
                class,
                converter.as_deref(),
                recent.as_ref(),
                snapshot_root.as_deref(),
                || cancel.load(Ordering::Acquire),
            )?;
            if expected.is_some_and(|expected| loaded.digest != expected) {
                return Err(CpuError::Local(TextKey::ProfilerCpuCapturedDigestChanged));
            }
            finish_cpu_open(loaded, metadata_path.as_deref(), recent.as_ref(), || {
                cancel.load(Ordering::Acquire)
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.busy = false;
                this.publish_open_result(result, started, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn publish_open_result(
        &mut self,
        result: Result<CpuOpenResult, CpuError>,
        started: Option<Instant>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok((session, catalog, query, _page, association, metadata_error)) => {
                self.import_timing.clear();
                self.pending_import_started = started;
                self.session = Some(session);
                self.firefox_viewer = None;
                self.local_viewer_url = None;
                self.catalog = Some(catalog);
                self.query = query;
                self.pending_time_input_sync = true;
                self.chart_hover = None;
                self.chart_hover_position = None;
                self.chart_menu = None;
                self.chart_drag = None;
                self.pending_focus = None;
                self.disassembly_generation = self.disassembly_generation.wrapping_add(1);
                self.close_disassembly(cx);
                self.tab = CpuTab::Overview;
                self.zoom_start = 0.0;
                self.zoom_end = 1.0;
                self.tree = None;
                self.tree_generation = self.tree_generation.wrapping_add(1);
                self.tree_visible = Rc::new(Vec::new());
                self.tree_content_width = 0.0;
                self.tree_sizes = Rc::new(Vec::new());
                self.tree_cache_key = None;
                self.top = None;
                self.overview_top = None;
                self.chart = None;
                self.timeline = None;
                self.timeline_selection = None;
                self.timeline_focus = None;
                self.timeline_highlights = Rc::new(BTreeSet::new());
                self.row_selected = None;
                self.chart_selected = None;
                self.collapsed.clear();
                self.transforms.clear();
                self.association = association;
                self.metadata_error = metadata_error;
                if self.association.is_some() {
                    self.refresh_recent(0, cx);
                }
                self.refresh_shared(cx);
                self.reload(cx);
                match self.viewer_engine {
                    1 => self.open_local_firefox(true, cx),
                    2 => self.open_online_firefox(cx),
                    _ => {}
                }
            }
            Err(error) => self.error = Some(error),
        }
    }
    /// Home discovery reads metadata only. Explicit activation repeats the
    /// original binding and full saved-snapshot digest checks before import.
    pub fn open_home_recent(&mut self, item: CpuSnapshotRef, cx: &mut Context<Self>) {
        self.open_recent(
            RecentCpu {
                binding: item.binding,
                artifact_id: item.artifact_id,
                byte_length: item.byte_length,
                last_opened_unix_ms: 0,
            },
            cx,
        );
    }

    pub(super) fn open_recent(&mut self, recent: RecentCpu, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(snapshot_root) = self.snapshot_root.clone() else {
            self.error = Some(CpuError::Local(
                TextKey::ProfilerCpuSnapshotLocationUnavailable,
            ));
            cx.notify();
            return;
        };
        let Some(metadata_path) = self.metadata_path.clone() else {
            self.error = Some(CpuError::Local(TextKey::ProfilerCpuRustMetadataUnavailable));
            cx.notify();
            return;
        };
        let started = Instant::now();
        self.import_cancel.store(true, Ordering::Release);
        self.import_cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.import_cancel.clone();
        self.generation += 1;
        let generation = self.generation;
        self.busy = true;
        self.error = None;
        self.metadata_error = None;
        let task = cx.background_executor().spawn(async move {
            validate_recent(&metadata_path, &recent)?;
            let loaded =
                load_cpu_snapshot(&snapshot_root, &recent, || cancel.load(Ordering::Acquire))?;
            finish_cpu_open(loaded, Some(&metadata_path), Some(&recent), || {
                cancel.load(Ordering::Acquire)
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.busy = false;
                this.publish_open_result(result, Some(started), cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn refresh_recent(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.recent_busy {
            return;
        }
        let Some(path) = self.metadata_path.clone() else {
            self.metadata_error =
                Some(CpuError::Local(TextKey::ProfilerCpuRustMetadataUnavailable));
            cx.notify();
            return;
        };
        self.recent_busy = true;
        self.recent_generation += 1;
        let generation = self.recent_generation;
        let task = cx
            .background_executor()
            .spawn(async move { recent_cpu(&path, offset) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.recent_generation != generation {
                    return;
                }
                this.recent_busy = false;
                match result {
                    Ok(page) => this.recent = Some(page),
                    Err(error) => this.metadata_error = Some(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
    pub(super) fn apply_binding_check(&mut self, result: Option<Result<QueryBinding, CpuError>>) {
        if let Some(result) = result {
            match result {
                Ok(binding) => self.association = Some(binding),
                Err(error) => {
                    self.association = None;
                    self.metadata_error = Some(error);
                }
            }
        }
    }
    /// Drops every published projection while keeping the parsed session open.
    pub(super) fn reset_results(&mut self) {
        self.timeline_selection = None;
        self.timeline_focus = None;
        self.timeline_highlights = Rc::new(BTreeSet::new());
        self.chart_hover = None;
        self.chart_hover_position = None;
        self.chart_menu = None;
        self.tree = None;
        self.tree_generation = self.tree_generation.wrapping_add(1);
        self.tree_visible = Rc::new(Vec::new());
        self.tree_content_width = 0.0;
        self.tree_sizes = Rc::new(Vec::new());
        self.tree_cache_key = None;
        self.top = None;
        self.overview_top = None;
        self.chart = None;
        self.timeline = None;
        self.chart_selected = None;
        self.row_selected = None;
        self.pending_focus = None;
        self.collapsed.clear();
        self.chart_drag = None;
        self.error = None;
        self.export_message = None;
    }

    /// Sample timestamps are trace-local; the session summary bounds the
    /// timeline unless an explicit query range narrows it.
    pub(super) fn time_bounds(&self) -> (u64, u64) {
        let Some(catalog) = &self.catalog else {
            return (0, 1);
        };
        let summary = &catalog.summary;
        let start = self
            .query
            .start
            .or(summary.first_timestamp_nanos)
            .unwrap_or(0);
        let end = self
            .query
            .end
            .or_else(|| {
                summary
                    .last_timestamp_nanos
                    .and_then(|value| value.checked_add(1))
            })
            .unwrap_or(start.saturating_add(1))
            .max(start.saturating_add(1));
        (start, end)
    }

    /// Loads the activity timeline and the KPI/Overview top functions. These
    /// aggregations are shared by every tab, so paging the active projection
    /// never recomputes them.
    pub(super) fn refresh_shared(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        self.shared_busy = true;
        self.shared_generation += 1;
        let generation = self.shared_generation;
        let import_started = self.pending_import_started;
        self.overview_top = None;
        let query = self.query.clone();
        let timeline_query = timeline_query(&query);
        let (start, end) = self.time_bounds();
        let metadata_path = self.metadata_path.clone();
        let association = self.association.clone();
        let task = cx.background_executor().spawn(async move {
            let mut session = session
                .lock()
                .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSessionLockPoisoned))?;
            let viewport = ChartViewport {
                width_px: CHART_WIDTH_PX,
                row_height_px: 6.0,
                first_depth: 0,
                depth_count: 1,
                max_blocks: 20_000,
            };
            let timeline = session.sample_timeline(
                &timeline_query,
                TimelineViewport {
                    chart: viewport,
                    start_nanos: start,
                    end_nanos: end,
                },
            )?;
            let top = session.top_functions(&query, 0, CALLOUT_TOP_FUNCTIONS)?;
            Ok::<_, CpuError>((
                timeline,
                top,
                check_cpu_binding(metadata_path.as_deref(), association),
            ))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.shared_generation != generation {
                    return;
                }
                this.shared_busy = false;
                match result {
                    Ok((timeline, top, binding)) => {
                        this.apply_binding_check(binding);
                        this.timeline = Some(timeline);
                        this.overview_top = Some(top);
                        if let Some(started) = import_started
                            && this.pending_import_started == Some(started)
                        {
                            this.import_timing = ImportTiming::completed(started);
                            this.pending_import_started = None;
                        }
                    }
                    Err(error) => {
                        // Do not turn a later retry/user query into the cost of
                        // an import whose initial projection did not complete.
                        if this.pending_import_started == import_started {
                            this.pending_import_started = None;
                        }
                        this.error = Some(error);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Loads the active tab projection. Paging and tab switches reuse the
    /// already parsed session and only aggregate the current query.
    pub(super) fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let tab = self.tab;
        self.tree = None;
        self.tree_generation = self.tree_generation.wrapping_add(1);
        self.tree_visible = Rc::new(Vec::new());
        self.tree_content_width = 0.0;
        self.tree_sizes = Rc::new(Vec::new());
        self.tree_cache_key = None;
        self.top = None;
        self.chart = None;
        self.chart_selected = None;
        self.error = None;
        self.chart_reset_scroll = matches!(tab, CpuTab::FlameGraph | CpuTab::StackChart);
        if self.chart_reset_scroll {
            // Keep the handle identity; initialize the new projection against
            // its actual viewport during prepaint.
            self.chart_scroll.set_offset(point(px(0.), px(0.)));
        }
        if !tab.needs_query() {
            // Cancel any in-flight projection publication; the new tab owns
            // the current generation.
            self.generation += 1;
            self.busy = false;
            cx.notify();
            return;
        }
        self.busy = true;
        self.generation += 1;
        let generation = self.generation;
        let query = self.query.clone();
        let (start, end) = self.time_bounds();
        let zoom = (self.zoom_start, self.zoom_end);
        let top_sort = self.top_sort;
        let top_descending = self.top_descending;
        let transforms = self.engine_transforms();
        let timeline_focus = self.timeline_focus.take();
        let timeline = self.timeline.clone();
        let metadata_path = self.metadata_path.clone();
        let association = self.association.clone();
        let task = cx.background_executor().spawn(async move {
            let mut session = session
                .lock()
                .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSessionLockPoisoned))?;
            let row_height_px = if matches!(tab, CpuTab::FlameGraph | CpuTab::StackChart) {
                FLAME_ROW_HEIGHT_PX
            } else {
                CHART_ROW_HEIGHT_PX
            };
            let viewport = ChartViewport {
                width_px: CHART_WIDTH_PX,
                row_height_px,
                first_depth: 0,
                depth_count: 64,
                max_blocks: 8_000,
            };
            let mut selected_sample = None;
            let mut selected_node = None;
            let result = match tab {
                CpuTab::CallTree => {
                    if let Some((thread, time)) = timeline_focus {
                        let source_query = timeline_query(&query);
                        selected_sample = session.sample_at_time(&source_query, thread, time)?;
                    }
                    let (tree, node) = session.transformed_call_tree_selecting_sample(
                        &query,
                        &transforms,
                        MAX_FULL_TREE_ROWS,
                        selected_sample,
                    )?;
                    selected_node = node;
                    Ok(CpuResult::Tree(tree))
                }
                CpuTab::TopFunctions => session
                    .top_functions_sorted(
                        &query,
                        top_sort,
                        top_descending,
                        query.offset,
                        query.limit,
                    )
                    .map(CpuResult::Top),
                CpuTab::FlameGraph => if transforms.is_empty() {
                    session.flame_graph_in_range(&query, viewport, zoom.0, zoom.1)
                } else {
                    session.transformed_flame_frame(&query, &transforms, viewport, zoom.0, zoom.1)
                }
                .map(CpuResult::Chart),
                CpuTab::StackChart => session
                    .stack_chart(
                        &query,
                        TimelineViewport {
                            chart: viewport,
                            start_nanos: start,
                            end_nanos: end,
                        },
                    )
                    .map(CpuResult::Chart),
                CpuTab::Overview
                | CpuTab::Comparison
                | CpuTab::MarkerChart
                | CpuTab::MarkerTable => Ok(CpuResult::Empty),
            }?;
            let highlights = selected_sample
                .zip(timeline.as_ref())
                .map(|(ordinal, timeline)| {
                    session
                        .timeline_sample_highlights(timeline, ordinal, query.direction)
                        .into_iter()
                        .collect::<BTreeSet<_>>()
                });
            Ok::<_, CpuError>((
                result,
                check_cpu_binding(metadata_path.as_deref(), association),
                timeline_focus
                    .zip(selected_sample)
                    .map(|((thread, time), ordinal)| (thread, time, ordinal)),
                selected_node,
                highlights,
            ))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.busy = false;
                match result {
                    Ok((result, binding, sample, selected_node, highlights)) => {
                        this.apply_binding_check(binding);
                        match result {
                            CpuResult::Tree(tree) => {
                                this.tree = Some(tree);
                                this.tree_generation = this.tree_generation.wrapping_add(1);
                                this.tree_cache_key = None;
                                this.resolve_pending_focus();
                                if let Some(node) = selected_node {
                                    this.timeline_selection = sample;
                                    this.timeline_highlights =
                                        Rc::new(highlights.unwrap_or_default());
                                    this.reveal_timeline_function(node, cx);
                                }
                            }
                            CpuResult::Top(page) => this.top = Some(page),
                            CpuResult::Chart(frame) => {
                                this.chart = Some(frame);
                                this.resolve_pending_focus();
                            }
                            CpuResult::Empty => {}
                        }
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn resolve_pending_focus(&mut self) {
        let Some(symbol) = self.pending_focus.take() else {
            return;
        };
        match self.tab {
            CpuTab::CallTree => {
                if let Some(tree) = &self.tree
                    && let Some(index) = tree.rows.iter().position(|row| row.name == symbol)
                {
                    let row_id = tree.rows[index].id.clone();
                    // The focused row may sit far below the viewport; use the
                    // current collapse state so a cross-tab focus scrolls to it.
                    let visible = visible_row_indices(&tree.rows, &self.collapsed);
                    let position = visible.iter().position(|visible| *visible == index);
                    self.row_selected = Some(row_id);
                    if let Some(position) = position {
                        self.tree_scroll
                            .scroll_to_item(position, ScrollStrategy::Center);
                    }
                }
            }
            CpuTab::FlameGraph => {
                if let Some(frame) = &self.chart
                    && let Some(block) = frame.blocks.iter().find(|block| block.label == symbol)
                {
                    self.chart_selected = Some(block.id.clone());
                }
            }
            _ => {}
        }
    }
}

impl Drop for CpuWorkspace {
    fn drop(&mut self) {
        self.import_cancel.store(true, Ordering::Release);
    }
}

impl NoticeSource for CpuWorkspace {
    fn notice_snapshot(&self) -> Vec<NoticeSnapshot> {
        let mut notices = Vec::new();
        if let Some(error) = &self.error {
            let message = error.display(self.language);
            notices.push(NoticeSnapshot::error(crate::evidence::clipped(
                &message, 8192,
            )));
        }
        if let Some(error) = &self.metadata_error {
            let message = error.display(self.language);
            notices.push(NoticeSnapshot::error(crate::evidence::clipped(
                &message, 8192,
            )));
        }
        if let Some(error) = self
            .disassembly
            .as_ref()
            .and_then(|panel| panel.error.as_deref())
        {
            notices.push(NoticeSnapshot::error(crate::evidence::clipped(error, 8192)));
        }
        notices.retain(|notice| !notice.message.trim().is_empty());
        notices.truncate(8);
        notices
    }
}
