use super::*;

impl CpuWorkspace {
    pub(super) fn cycle_tab(&mut self, next: bool, cx: &mut Context<Self>) {
        let index = CpuTab::ALL
            .iter()
            .position(|tab| *tab == self.tab)
            .unwrap_or(0);
        let len = CpuTab::ALL.len();
        let index = if next {
            (index + 1) % len
        } else {
            (index + len - 1) % len
        };
        self.switch_tab(CpuTab::ALL[index], cx);
    }

    pub(super) fn switch_tab(&mut self, tab: CpuTab, cx: &mut Context<Self>) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        self.chart_drag = None;
        self.query.offset = 0;
        self.row_selected = None;
        self.chart_selected = None;
        self.chart_hover = None;
        self.chart_hover_position = None;
        self.chart_menu = None;
        self.pending_focus = None;
        self.collapsed.clear();
        self.reload(cx);
    }

    pub(super) fn zoom(&mut self, inward: bool, cx: &mut Context<Self>) {
        if self.tab != CpuTab::FlameGraph {
            return;
        }
        let width = self.zoom_end - self.zoom_start;
        let next = if inward {
            width * 0.5
        } else {
            (width * 2.0).min(1.0)
        };
        let middle = (self.zoom_start + self.zoom_end) * 0.5;
        self.zoom_start = (middle - next * 0.5).max(0.0);
        self.zoom_end = (self.zoom_start + next).min(1.0);
        self.reload(cx);
    }

    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        self.firefox_viewer = None;
        self.local_viewer_url = None;
        self.import_cancel.store(true, Ordering::Release);
        self.disassembly_generation = self.disassembly_generation.wrapping_add(1);
        self.close_disassembly(cx);
        self.recent_generation += 1;
        self.shared_generation += 1;
        self.recent_busy = false;
        self.shared_busy = false;
        self.association = None;
        self.metadata_error = None;
        self.generation += 1;
        self.busy = false;
        self.session = None;
        self.catalog = None;
        self.import_timing.clear();
        self.pending_import_started = None;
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
        self.chart_selected = None;
        self.row_selected = None;
        self.pending_focus = None;
        self.collapsed.clear();
        self.export_message = None;
        self.tab = CpuTab::Overview;
        self.transforms.clear();
        self.chart_hover = None;
        self.chart_hover_position = None;
        self.chart_menu = None;
        self.chart_drag = None;
        self.timeline_drag = None;
        self.query = Query {
            limit: PAGE_SIZE,
            ..Default::default()
        };
        self.pending_time_input_sync = true;
        self.zoom_start = 0.0;
        self.zoom_end = 1.0;
        self.error = None;
        cx.notify();
    }

    pub(super) fn copy_csv(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        let query = self.query.clone();
        let tab = self.tab;
        if !matches!(tab, CpuTab::CallTree | CpuTab::TopFunctions) {
            return;
        }
        self.busy = true;
        self.error = None;
        self.generation += 1;
        let generation = self.generation;
        let metadata_path = self.metadata_path.clone();
        let association = self.association.clone();
        let task = cx.background_executor().spawn(async move {
            let mut session = session
                .lock()
                .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSessionUnavailable))?;
            let csv = match tab {
                CpuTab::CallTree => session.export_call_tree_csv(&query),
                CpuTab::TopFunctions => session.export_top_functions_csv(&query),
                _ => unreachable!("tab checked before task"),
            }?;
            Ok::<_, CpuError>((
                csv,
                check_cpu_binding(metadata_path.as_deref(), association),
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
                    Ok((csv, binding)) => {
                        this.apply_binding_check(binding);
                        cx.write_to_clipboard(ClipboardItem::new_string(csv));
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

    pub(super) fn save_export(&mut self, kind: ExportKind, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        self.busy = true;
        self.error = None;
        self.export_message = None;
        self.generation += 1;
        let generation = self.generation;
        let query = self.query.clone();
        let language = self.language;
        let directory = self
            .metadata_path
            .as_deref()
            .and_then(Path::parent)
            .unwrap_or(Path::new("."));
        let filename = format!("{}.{}", kind.file_stem(), kind.extension());
        let picker = cx.prompt_for_new_path(directory, Some(&filename));
        cx.spawn(async move |this, cx| {
            let selected = match picker.await {
                Ok(Ok(Some(path))) => Some(path),
                Ok(Err(error)) => {
                    this.update(cx, |this, cx| {
                        if this.generation == generation {
                            this.busy = false;
                            this.error = Some(error.to_string().into());
                            cx.notify();
                        }
                    })
                    .ok();
                    return;
                }
                _ => None,
            };
            let Some(destination) = selected else {
                this.update(cx, |this, cx| {
                    if this.generation == generation {
                        this.busy = false;
                        cx.notify();
                    }
                })
                .ok();
                return;
            };
            if !this
                .update(cx, |this, _| this.generation == generation)
                .unwrap_or(false)
            {
                return;
            }
            let task = cx.background_executor().spawn(async move {
                let mut session = session
                    .lock()
                    .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSessionUnavailable))?;
                let (bytes, max_bytes) = match kind {
                    ExportKind::ReportJson => (
                        session.export_report_json(&query)?.into_bytes(),
                        aps_cpu::MAX_REPORT_JSON_BYTES,
                    ),
                    ExportKind::Folded => (
                        session.export_folded_stacks(&query)?.into_bytes(),
                        aps_cpu::MAX_FOLDED_BYTES,
                    ),
                    ExportKind::Html => (
                        session.export_html_report(&query)?.into_bytes(),
                        aps_cpu::MAX_HTML_BYTES,
                    ),
                    ExportKind::Pprof => (session.export_pprof(&query)?, aps_cpu::MAX_PPROF_BYTES),
                    ExportKind::SessionPackage => (
                        session.export_session_package(&query)?,
                        aps_cpu::MAX_SESSION_PACKAGE_BYTES,
                    ),
                };
                if bytes.len() > max_bytes {
                    return Err(CpuError::Local(TextKey::ProfilerCpuExportBudgetExceeded));
                }
                write_new_blob(&destination, &bytes)?;
                Ok::<_, CpuError>(kind.saved_message(language).to_owned())
            });
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.busy = false;
                match result {
                    Ok(message) => this.export_message = Some(message),
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn save_firefox(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        self.busy = true;
        self.error = None;
        self.export_message = None;
        self.generation += 1;
        let generation = self.generation;
        let directory = self
            .metadata_path
            .as_deref()
            .and_then(Path::parent)
            .unwrap_or(Path::new("."));
        let picker = cx.prompt_for_new_path(directory, Some("cpu-profile.json.gz"));
        cx.spawn(async move |this, cx| {
            let selected = match picker.await {
                Ok(Ok(Some(path))) => Some(path),
                Ok(Err(error)) => {
                    this.update(cx, |this, cx| {
                        if this.generation == generation {
                            this.busy = false;
                            this.error = Some(error.to_string().into());
                            cx.notify();
                        }
                    })
                    .ok();
                    return;
                }
                _ => None,
            };
            let Some(destination) = selected else {
                this.update(cx, |this, cx| {
                    if this.generation == generation {
                        this.busy = false;
                        cx.notify();
                    }
                })
                .ok();
                return;
            };
            if !this
                .update(cx, |this, _| this.generation == generation)
                .unwrap_or(false)
            {
                return;
            }
            let task = cx.background_executor().spawn(async move {
                let session = session
                    .lock()
                    .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSessionUnavailable))?;
                let bytes = session.export_firefox_profile()?;
                write_new_export(&destination, &bytes)
            });
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.busy = false;
                match result {
                    Ok(()) => {
                        this.export_message = Some(
                            this.language
                                .text(TextKey::CpuFirefoxProfileExportedExistingFilesAreNever)
                                .into(),
                        );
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

    pub(super) fn apply_time(&mut self, cx: &mut Context<Self>) {
        let parse = |input: &Entity<InputState>| {
            let value = input.read(cx).value();
            let value = value.trim();
            if value.is_empty() {
                Ok(None)
            } else {
                value
                    .parse::<u64>()
                    .map(Some)
                    .map_err(|_| CpuError::Local(TextKey::ProfilerCpuInvalidTimeBounds))
            }
        };
        let bounds = parse(&self.start).and_then(|start| parse(&self.end).map(|end| (start, end)));
        match bounds {
            Ok((start, end)) => {
                let mut query = self.query.clone();
                query.start = start;
                query.end = end;
                query.offset = 0;
                match query.validate() {
                    Ok(()) => {
                        self.query = query;
                        self.reset_results();
                        self.refresh_shared(cx);
                        self.reload(cx);
                    }
                    Err(error) => {
                        self.error = Some(error.into());
                        cx.notify();
                    }
                }
            }
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    pub(super) fn toggle_direction(&mut self, cx: &mut Context<Self>) {
        self.query.direction = match self.query.direction {
            Direction::Forward => Direction::Inverted,
            Direction::Inverted => Direction::Forward,
        };
        self.query.offset = 0;
        self.reset_results();
        self.refresh_shared(cx);
        self.reload(cx);
    }

    pub(super) fn toggle_weight(&mut self, cx: &mut Context<Self>) {
        self.query.weight_type = match self.query.weight_type {
            WeightType::Samples => WeightType::EventCount,
            WeightType::EventCount => WeightType::Samples,
        };
        self.query.offset = 0;
        self.reset_results();
        self.refresh_shared(cx);
        self.reload(cx);
    }

    pub(super) fn cycle_thread(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<_> = self
            .catalog
            .as_ref()
            .map(|catalog| catalog.threads.iter().map(|thread| thread.id).collect())
            .unwrap_or_default();
        let current = self.query.thread_ids.first().copied();
        let next = current
            .and_then(|id| ids.iter().position(|candidate| *candidate == id))
            .map_or_else(|| ids.first().copied(), |index| ids.get(index + 1).copied());
        self.select_thread_filter(next, cx);
    }

    pub(super) fn cycle_event(&mut self, cx: &mut Context<Self>) {
        let events = self
            .catalog
            .as_ref()
            .map(|catalog| catalog.events.as_slice())
            .unwrap_or_default();
        let next = self
            .query
            .event_types
            .first()
            .and_then(|event| events.iter().position(|candidate| candidate == event))
            .map_or_else(
                || events.first().cloned(),
                |index| events.get(index + 1).cloned(),
            );
        self.query.event_types = next.into_iter().collect();
        self.query.offset = 0;
        self.reset_results();
        self.refresh_shared(cx);
        self.reload(cx);
    }

    pub(super) fn page_by(&mut self, next: bool, cx: &mut Context<Self>) {
        let (offset, limit, total) = self
            .top
            .as_ref()
            .map(|page| (page.offset, PAGE_SIZE, page.total))
            .unwrap_or((0, PAGE_SIZE, 0));
        let next_offset = if next {
            offset.saturating_add(limit).min(total.saturating_sub(1))
        } else {
            offset.saturating_sub(limit)
        };
        if next_offset == offset {
            return;
        }
        self.query.offset = next_offset;
        self.reload(cx);
    }

    pub(super) fn select_row(&mut self, id: String, cx: &mut Context<Self>) {
        self.row_selected = Some(id);
        cx.notify();
    }

    pub(super) fn focus_timeline_sample(&mut self, thread: i32, time: u64, cx: &mut Context<Self>) {
        self.query.thread_ids = [thread].into();
        self.query.offset = 0;
        self.tab = CpuTab::CallTree;
        self.details_visible = true;
        self.pending_focus = None;
        self.row_selected = None;
        self.timeline_selection = None;
        self.timeline_highlights = Rc::new(BTreeSet::new());
        self.timeline_focus = Some((thread, time));
        self.reload(cx);
    }

    pub(super) fn reveal_timeline_function(&mut self, node: String, cx: &mut Context<Self>) {
        let Some(tree) = &self.tree else { return };
        let Some(index) = tree.rows.iter().position(|row| row.id == node) else {
            return;
        };
        let mut parent = tree.rows[index].parent_id.as_deref();
        while let Some(id) = parent {
            self.collapsed.remove(id);
            parent = tree
                .rows
                .iter()
                .find(|row| row.id == id)
                .and_then(|row| row.parent_id.as_deref());
        }
        self.row_selected = Some(node);
        self.build_tree_cache(cx);
        if let Some(position) = self.tree_visible.iter().position(|row| *row == index) {
            self.tree_scroll
                .scroll_to_item(position, ScrollStrategy::Center);
        }
        self.tree_h_scroll.set_offset(point(px(0.), px(0.)));
    }

    pub(super) fn toggle_collapsed(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&id) {
            self.collapsed.insert(id);
        }
        cx.notify();
    }

    pub(super) fn expand_all(&mut self, cx: &mut Context<Self>) {
        self.collapsed.clear();
        cx.notify();
    }

    pub(super) fn collapse_all(&mut self, cx: &mut Context<Self>) {
        if let Some(tree) = &self.tree {
            for (index, row) in tree.rows.iter().enumerate() {
                let has_children = tree
                    .rows
                    .get(index + 1)
                    .is_some_and(|next| next.depth > row.depth);
                if has_children {
                    self.collapsed.insert(row.id.clone());
                }
            }
        }
        cx.notify();
    }

    pub(super) fn update_chart_hover(
        &mut self,
        id: Option<String>,
        position: Option<(f32, f32)>,
        cx: &mut Context<Self>,
    ) {
        // Hit testing works in chart-content coordinates; the facts card is
        // positioned inside the chart viewport, so store the scrolled-into-view
        // position and let the card choose its side against real viewport bounds.
        let offset = self.chart_scroll.offset();
        let position = position.map(|(x, y)| (x + f32::from(offset.x), y + f32::from(offset.y)));
        let mut changed = self.chart_hover != id;
        let quantized =
            |value: Option<(f32, f32)>| value.map(|(x, y)| (x as i32 / 4, y as i32 / 4));
        if quantized(self.chart_hover_position) != quantized(position) {
            self.chart_hover_position = position;
            changed = true;
        }
        self.chart_hover = id;
        if changed {
            cx.notify();
        }
    }

    pub(super) fn open_chart_menu(
        &mut self,
        position: (f32, f32),
        id: String,
        cx: &mut Context<Self>,
    ) {
        self.chart_menu = Some((position.0, position.1, id));
        cx.notify();
    }

    pub(super) fn close_chart_menu(&mut self, cx: &mut Context<Self>) {
        if self.chart_menu.take().is_some() {
            cx.notify();
        }
    }

    /// Zooms the flame graph to the weight range occupied by the block.
    pub(super) fn focus_flame_block(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(frame) = self.chart.as_ref() else {
            return;
        };
        let Some(block) = frame.blocks.iter().find(|block| block.id == id) else {
            return;
        };
        let width = frame.width_px.max(1.0);
        let lo = (block.x / width).clamp(0.0, 1.0) as f64;
        let hi = ((block.x + block.width) / width).clamp(0.0, 1.0) as f64;
        let zoom_width = self.zoom_end - self.zoom_start;
        let start = self.zoom_start + zoom_width * lo;
        let end = self.zoom_start + zoom_width * hi;
        if end - start > 0.0001 {
            self.zoom_start = start.max(0.0);
            self.zoom_end = end.min(1.0);
            self.chart_menu = None;
            self.reload(cx);
        }
    }

    /// Opens the indexed source declaration for the current selection. Requires
    /// a registered and indexed Source Workspace; otherwise that page explains
    /// the prerequisite.
    pub(super) fn open_source(
        &mut self,
        symbol: String,
        resource: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(studio) = self.studio.clone() else {
            self.error = Some(CpuError::Local(
                TextKey::ProfilerCpuSourceNavigationUnavailable,
            ));
            cx.notify();
            return;
        };
        studio
            .update(cx, |studio, cx| {
                studio.open_source_symbol(symbol, resource, window, cx)
            })
            .ok();
    }

    /// Primary export of the CPU page: Compose assigns Cmd+E to the page's most
    /// common export, which is the JSON/CSV report. Runs the same report export
    /// as File > Export > Report JSON and the toolbar dropdown.
    pub(crate) fn export_primary(&mut self, cx: &mut Context<Self>) {
        self.save_export(ExportKind::ReportJson, cx);
    }

    /// Open Folder… of the CPU page (Compose Cmd+Shift+O): the page's folder
    /// picker selects the folder that holds the symbols/binary_cache artifacts,
    /// which is the only folder this screen can open today.
    pub(crate) fn open_folder_primary(&mut self, cx: &mut Context<Self>) {
        self.pick_binary_root(cx);
    }

    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |state, cx| {
            state.focus_handle(cx).focus(window, cx);
        });
    }

    pub(super) fn begin_chart_drag(&mut self, fraction: f32, cx: &mut Context<Self>) {
        self.chart_drag = Some((fraction, fraction));
        cx.notify();
    }

    pub(super) fn update_chart_drag(&mut self, fraction: f32, cx: &mut Context<Self>) {
        if let Some((start, _)) = self.chart_drag {
            self.chart_drag = Some((start, fraction));
            cx.notify();
        }
    }

    /// Commits a chart drag. Flame graphs zoom into the dragged weight range;
    /// stack charts crop the sampled time range. A drag shorter than 0.5% of
    /// the plot is treated as a click (selection is handled separately).
    pub(super) fn commit_chart_drag(&mut self, cx: &mut Context<Self>) {
        let Some((a, b)) = self.chart_drag.take() else {
            return;
        };
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        if hi - lo < 0.005 {
            cx.notify();
            return;
        }
        match self.tab {
            CpuTab::StackChart => {
                let domain = self.time_bounds();
                self.apply_time_fraction(domain, (lo, hi), cx);
            }
            CpuTab::FlameGraph => {
                let width = self.zoom_end - self.zoom_start;
                let start = self.zoom_start + width * f64::from(lo);
                let end = self.zoom_start + width * f64::from(hi);
                if end - start > 0.0001 {
                    self.zoom_start = start.max(0.0);
                    self.zoom_end = end.min(1.0);
                    self.reload(cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Applies a normalized sub-range of a sample-timestamp domain as the
    /// active time filter.
    pub(super) fn apply_time_fraction(
        &mut self,
        domain: (u64, u64),
        range: (f32, f32),
        cx: &mut Context<Self>,
    ) {
        let Some((from, to)) = time_fraction_bounds(domain, range) else {
            return;
        };
        self.query.start = Some(from);
        self.query.end = Some(to);
        self.pending_time_input_sync = true;
        self.query.offset = 0;
        self.reset_results();
        self.refresh_shared(cx);
        self.reload(cx);
    }

    pub(super) fn reset_time_range(&mut self, cx: &mut Context<Self>) {
        if self.query.start.is_none() && self.query.end.is_none() {
            return;
        }
        self.query.start = None;
        self.query.end = None;
        self.pending_time_input_sync = true;
        self.query.offset = 0;
        self.reset_results();
        self.refresh_shared(cx);
        self.reload(cx);
    }

    pub(super) fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        if self.zoom_start == 0.0 && self.zoom_end == 1.0 {
            return;
        }
        self.zoom_start = 0.0;
        self.zoom_end = 1.0;
        self.reload(cx);
    }

    pub(super) fn select_thread_filter(&mut self, thread_id: Option<i32>, cx: &mut Context<Self>) {
        self.timeline_selection = None;
        self.timeline_focus = None;
        self.timeline_highlights = Rc::new(BTreeSet::new());
        self.query.thread_ids = thread_id.into_iter().collect();
        self.query.offset = 0;
        self.row_selected = None;
        self.chart_hover = None;
        self.chart_hover_position = None;
        self.chart_menu = None;
        self.pending_focus = None;
        self.collapsed.clear();
        self.export_message = None;
        self.refresh_shared(cx);
        self.reload(cx);
    }

    pub(super) fn copy_symbol(&mut self, symbol: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(symbol));
    }

    pub(super) fn set_top_sort(&mut self, sort: TopSort, cx: &mut Context<Self>) {
        if self.top_sort == sort {
            return;
        }
        self.top_sort = sort;
        self.query.offset = 0;
        self.row_selected = None;
        self.reload(cx);
    }

    pub(super) fn engine_transforms(&self) -> TransformSet {
        let mut set = TransformSet::default();
        for op in &self.transforms {
            match op {
                TransformOp::Focus(name) => set.focus = Some(name.clone()),
                TransformOp::Merge(name) => {
                    set.merge.insert(name.clone());
                }
                TransformOp::Collapse(name) => {
                    set.collapse.insert(name.clone());
                }
                TransformOp::Drop(name) => {
                    set.drop.insert(name.clone());
                }
                TransformOp::CollapseRecursion => set.collapse_recursion = true,
            }
        }
        set
    }

    pub(super) fn apply_transform(&mut self, op: TransformOp, cx: &mut Context<Self>) {
        if self.transforms.contains(&op) {
            return;
        }
        self.transforms.push(op);
        self.reload(cx);
    }

    pub(super) fn remove_transform(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.transforms.len() {
            self.transforms.remove(index);
            self.reload(cx);
        }
    }

    pub(super) fn reset_transforms(&mut self, cx: &mut Context<Self>) {
        if !self.transforms.is_empty() {
            self.transforms.clear();
            self.reload(cx);
        }
    }

    pub(super) fn data_root(&self) -> Option<PathBuf> {
        self.metadata_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(PathBuf::from)
    }

    pub(super) fn pick_binary_root(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let language = self.language;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(language.text(TextKey::CpuSelectBinaryFolder).into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picker.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| {
                    this.binary_root = Some(path);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn disassemble(&mut self, symbol: String, resource: String, cx: &mut Context<Self>) {
        if symbol.trim().is_empty() {
            return;
        }
        self.disassembly_cancel.store(true, Ordering::Release);
        self.disassembly_cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.disassembly_cancel.clone();
        self.disassembly_generation += 1;
        let generation = self.disassembly_generation;
        self.disassembly_busy = true;
        self.disassembly = Some(DisassemblyPanel {
            symbol: symbol.clone(),
            ..Default::default()
        });
        let request = crate::disassembly::DisassemblyRequest {
            symbol,
            resource,
            binary_root: self.binary_root.clone(),
            data_root: self.data_root(),
        };
        let task = cx
            .background_executor()
            .spawn(async move { crate::disassembly::resolve_disassembly(&request, &cancel) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.disassembly_generation != generation {
                    return;
                }
                this.disassembly_busy = false;
                match result {
                    Ok(disassembly) => {
                        this.disassembly = Some(DisassemblyPanel {
                            symbol: disassembly.symbol,
                            binary: Some(disassembly.binary),
                            tool: Some(disassembly.tool),
                            lines: disassembly.lines,
                            error: None,
                        });
                    }
                    Err(error) => {
                        if let Some(panel) = &mut this.disassembly {
                            panel.error = Some(error);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn close_disassembly(&mut self, cx: &mut Context<Self>) {
        self.disassembly_cancel.store(true, Ordering::Release);
        self.disassembly = None;
        self.disassembly_busy = false;
        cx.notify();
    }

    pub(super) fn copy_disassembly(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &self.disassembly else {
            return;
        };
        let text = panel.lines.join(
            "
",
        );
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    pub(super) fn toggle_top_order(&mut self, cx: &mut Context<Self>) {
        self.top_descending = !self.top_descending;
        self.query.offset = 0;
        self.reload(cx);
    }

    pub(super) fn set_details_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.details_visible = visible;
        cx.notify();
    }

    pub(super) fn begin_timeline_drag(&mut self, y: f32, cx: &mut Context<Self>) {
        self.timeline_drag = Some((y, self.timeline_height));
        cx.notify();
    }

    pub(super) fn update_timeline_drag(&mut self, y: f32, cx: &mut Context<Self>) {
        if let Some((start, base)) = self.timeline_drag {
            self.timeline_height = (base + (y - start)).clamp(
                studio::metrics::TIMELINE_MIN_HEIGHT,
                studio::metrics::TIMELINE_MAX_HEIGHT,
            );
            cx.notify();
        }
    }

    pub(super) fn end_timeline_drag(&mut self, cx: &mut Context<Self>) {
        self.timeline_drag = None;
        cx.notify();
    }

    /// Builds the cached visible-row projection and uniform virtual-list item
    /// sizes for the full call tree. Recomputing is keyed by tree generation,
    /// collapsed set and search text so scrolling never rebuilds them.
    pub(super) fn build_tree_cache(&mut self, cx: &App) {
        let Some(tree) = self.tree.as_ref() else {
            self.tree_visible = Rc::new(Vec::new());
            self.tree_content_width = 0.0;
            self.tree_sizes = Rc::new(Vec::new());
            self.tree_cache_key = None;
            return;
        };
        let search = self.search.read(cx).value().to_lowercase().to_string();
        let collapse_hash = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            for id in &self.collapsed {
                id.hash(&mut hasher);
            }
            hasher.finish()
        };
        let key = (self.tree_generation, collapse_hash, search.clone());
        if self.tree_cache_key.as_ref() == Some(&key) {
            return;
        }
        let empty = BTreeSet::new();
        let collapsed = if search.is_empty() {
            &self.collapsed
        } else {
            &empty
        };
        let visible = visible_row_indices(&tree.rows, collapsed);
        self.tree_content_width = call_tree_content_width(&tree.rows);
        self.tree_sizes = Rc::new(vec![size(px(1.), px(TREE_ROW_HEIGHT)); visible.len()]);
        self.tree_visible = Rc::new(visible);
        self.tree_cache_key = Some(key);
    }

    /// Renders one virtualized window of the full call tree.
    pub(super) fn call_tree_rows(
        &mut self,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let colors = studio::StudioColors::from_theme(cx);
        let lang = self.language;
        let total_weight = match self.query.weight_type {
            WeightType::Samples => self
                .catalog
                .as_ref()
                .map_or(0, |catalog| catalog.summary.sample_count),
            WeightType::EventCount => self
                .catalog
                .as_ref()
                .map_or(0, |catalog| catalog.summary.total_event_count),
        };
        let selected = self.row_selected.clone();
        let search = self.search.read(cx).value().to_lowercase().to_string();
        let Some(tree) = self.tree.as_ref() else {
            return Vec::new();
        };
        let visible = self.tree_visible.clone();
        let mut rendered = Vec::new();
        for visible_index in range {
            let Some(row_index) = visible.get(visible_index).copied() else {
                continue;
            };
            let Some(row) = tree.rows.get(row_index) else {
                continue;
            };
            let is_selected = selected.as_deref() == Some(row.id.as_str());
            let foreground = if is_selected {
                colors.accent_text
            } else {
                colors.text
            };
            let secondary = if is_selected {
                colors.accent_text
            } else {
                colors.secondary_text
            };
            let has_children = tree
                .rows
                .get(row_index + 1)
                .is_some_and(|next| next.depth > row.depth);
            let collapsed = self.collapsed.contains(&row.id);
            let highlighted = !search.is_empty() && row.name.to_lowercase().contains(&search);
            let toggle_id = row.id.clone();
            let select_id = row.id.clone();
            let name = row.name.clone();
            let resource = row.resource.clone();
            let depth = row.depth;
            let percent = if total_weight > 0 {
                format_percent(row.inclusive_weight as f64 / total_weight as f64)
            } else {
                format_percent(0.0)
            };
            let inclusive = format_count(row.inclusive_weight);
            let own = format_count(row.self_weight);
            let samples = format_count(row.sample_count);
            let mut function = call_tree::function(depth);
            if has_children {
                function = function.child(
                    div()
                        .id(("cpu-call-toggle", row_index))
                        .w(px(18.))
                        .flex_shrink_0()
                        .cursor_pointer()
                        .text_size(px(studio::FONT_SUPPORTING))
                        .text_color(secondary)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_collapsed(toggle_id.clone(), cx)
                        }))
                        .child(if collapsed { "▸" } else { "▾" }),
                );
            } else {
                function = function.child(div().w(px(18.)).flex_shrink_0());
            }
            function = function.child(call_tree_category_swatch(colors.dark, &name, &resource));
            function = function.child(
                div()
                    .text_size(px(studio::FONT_SUPPORTING))
                    .text_color(if highlighted {
                        colors.accent
                    } else {
                        foreground
                    })
                    .when(highlighted, |this| this.font_weight(FontWeight::SEMIBOLD))
                    .whitespace_nowrap()
                    .child(crate::studio::selectable(name)),
            );
            if !resource.is_empty() {
                function = function.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pl(px(10.))
                        .text_size(px(studio::FONT_SUPPORTING))
                        .text_color(secondary)
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(resource),
                );
            }
            rendered.push(
                call_tree::row(&colors, visible_index, is_selected)
                    .id(("cpu-call-tree-row", row_index))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.tree_focus, cx);
                        this.select_row(select_id.clone(), cx);
                    }))
                    .child(table_value(
                        percent,
                        call_tree::COLUMN_WIDTHS[0],
                        foreground,
                    ))
                    .child(table_value(
                        inclusive,
                        call_tree::COLUMN_WIDTHS[1],
                        foreground,
                    ))
                    .child(table_value(own, call_tree::COLUMN_WIDTHS[2], foreground))
                    .child(table_value(
                        samples,
                        call_tree::COLUMN_WIDTHS[3],
                        foreground,
                    ))
                    .child(function)
                    .into_any_element(),
            );
        }
        let _ = lang;
        rendered
    }

    /// Top-functions keys: Up/Down move the selection and Enter focuses the
    /// selected function in the flame graph.
    pub(super) fn handle_top_functions_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(page) = self.top.as_ref() else {
            return;
        };
        let rows: Vec<(String, String)> = page
            .rows
            .iter()
            .map(|row| (row.id.clone(), row.name.clone()))
            .collect();
        if rows.is_empty() {
            return;
        }
        let current = self
            .row_selected
            .as_deref()
            .and_then(|id| rows.iter().position(|(row_id, _)| row_id == id));
        match event.keystroke.key.to_ascii_lowercase().as_str() {
            "up" => {
                let position = current
                    .map(|position| position.saturating_sub(1))
                    .unwrap_or(0);
                self.row_selected = Some(rows[position].0.clone());
                self.top_scroll.scroll_to_item(position);
                cx.notify();
            }
            "down" => {
                let position = current
                    .map(|position| (position + 1).min(rows.len() - 1))
                    .unwrap_or(0);
                self.row_selected = Some(rows[position].0.clone());
                self.top_scroll.scroll_to_item(position);
                cx.notify();
            }
            "enter" => {
                let Some(position) = current else {
                    return;
                };
                self.row_selected = Some(rows[position].0.clone());
                let name = rows[position].1.clone();
                self.focus_in_flame(name, cx);
            }
            _ => {}
        }
        let _ = window;
    }

    /// Firefox-style call-tree keys: Up/Down move the selection, Right expands
    /// or descends, Left collapses or ascends, the multiply key expands the
    /// selected subtree and Enter focuses the selected function in the flame graph.
    pub(super) fn handle_call_tree_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tree) = self.tree.as_ref() else {
            return;
        };
        let rows: Vec<(String, Option<String>, usize, String)> = tree
            .rows
            .iter()
            .map(|row| {
                (
                    row.id.clone(),
                    row.parent_id.clone(),
                    row.depth,
                    row.name.clone(),
                )
            })
            .collect();
        let search = self.search.read(cx).value().to_string();
        let empty = BTreeSet::new();
        let collapsed = if search.is_empty() {
            &self.collapsed
        } else {
            &empty
        };
        let visible = visible_row_indices(&tree.rows, collapsed);
        if visible.is_empty() {
            return;
        }
        let current = self
            .row_selected
            .as_deref()
            .and_then(|id| visible.iter().position(|index| rows[*index].0 == id));
        let key = event.keystroke.key.to_ascii_lowercase();
        let shift = event.keystroke.modifiers.shift;
        let mut selection = self.row_selected.clone();
        let mut scroll_to = None;
        match key.as_str() {
            "up" => {
                let position = current
                    .map(|position| position.saturating_sub(1))
                    .unwrap_or(0);
                selection = Some(rows[visible[position]].0.clone());
                scroll_to = Some(position);
            }
            "down" => {
                let position = current
                    .map(|position| (position + 1).min(visible.len() - 1))
                    .unwrap_or(0);
                selection = Some(rows[visible[position]].0.clone());
                scroll_to = Some(position);
            }
            "left" => {
                let Some(position) = current else {
                    return;
                };
                let (id, parent, depth, _) = &rows[visible[position]];
                let has_children = rows
                    .iter()
                    .position(|row| &row.0 == id)
                    .and_then(|index| rows.get(index + 1))
                    .is_some_and(|next| &next.2 > depth);
                if has_children && !collapsed.contains(id) {
                    self.collapsed.insert(id.clone());
                } else if let Some(parent) = parent {
                    selection = Some(parent.clone());
                }
            }
            "right" => {
                let Some(position) = current else {
                    return;
                };
                let (id, _, depth, _) = &rows[visible[position]];
                let abs = rows.iter().position(|row| &row.0 == id);
                let child = abs.and_then(|index| rows.get(index + 1));
                let has_children = child.is_some_and(|next| next.2 > *depth);
                if has_children
                    && !self.collapsed.remove(id)
                    && let Some(child) = child
                {
                    selection = Some(child.0.clone());
                    scroll_to = Some(position + 1);
                }
            }
            "enter" => {
                let Some(position) = current else {
                    return;
                };
                let name = rows[visible[position]].3.clone();
                if shift {
                    self.focus_in_call_tree(name, cx);
                } else {
                    self.focus_in_flame(name, cx);
                }
                return;
            }
            "*" => {
                let Some(position) = current else {
                    return;
                };
                let (id, _, depth, _) = &rows[visible[position]];
                if let Some(index) = rows.iter().position(|row| &row.0 == id) {
                    for row in rows.iter().skip(index + 1) {
                        if row.2 <= *depth {
                            break;
                        }
                        self.collapsed.remove(&row.0);
                    }
                }
            }
            "escape" => {
                selection = None;
            }
            _ => return,
        }
        if self.row_selected != selection {
            self.row_selected = selection;
        }
        if let Some(position) = scroll_to {
            self.tree_scroll
                .scroll_to_item(position, ScrollStrategy::Top);
        }
        cx.notify();
        let _ = window;
    }

    pub(super) fn focus_in_call_tree(&mut self, symbol: String, cx: &mut Context<Self>) {
        self.pending_focus = Some(symbol);
        self.tab = CpuTab::CallTree;
        self.query.offset = 0;
        self.row_selected = None;
        self.collapsed.clear();
        self.reload(cx);
    }

    pub(super) fn focus_in_flame(&mut self, symbol: String, cx: &mut Context<Self>) {
        self.pending_focus = Some(symbol);
        self.tab = CpuTab::FlameGraph;
        self.chart_selected = None;
        self.reload(cx);
    }
}
