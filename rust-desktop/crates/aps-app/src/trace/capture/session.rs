use super::*;

impl Capture {
    pub(in crate::trace) fn new(data_dir: Option<PathBuf>) -> Self {
        let (config_draft, config_notice) = match data_dir.as_deref() {
            Some(directory) => match super::capture_config::load_draft(directory) {
                Ok(Some(text)) => (super::capture_config::migrate_legacy_default(text), None),
                Ok(None) => (super::capture_config::default_text().to_owned(), None),
                Err(error) => (
                    super::capture_config::default_text().to_owned(),
                    Some(error),
                ),
            },
            None => (super::capture_config::default_text().to_owned(), None),
        };
        Self {
            data_dir,
            language: Language::English,
            devices: Vec::new(),
            devices_loaded: false,
            selected_serial: None,
            refresh_in_progress: false,
            refresh_error: None,
            device_generation: 0,
            capabilities: None,
            capabilities_in_progress: false,
            capability_generation: 0,
            state: CaptureState::Idle,
            active: None,
            generation: 0,
            cancel: CancellationToken::new(),
            selected_template: CaptureTemplate::SystemOverview,
            enabled_probes: CaptureTemplate::SystemOverview.default_probes(),
            inputs: None,
            shared_target_package: None,
            applied_target_package: None,
            selected_categories: atrace_categories(CaptureTemplate::SystemOverview)
                .iter()
                .map(|category| (*category).to_owned())
                .collect(),
            config_draft,
            pending_editor_text: None,
            config_generation: 0,
            config_picking: false,
            config_notice,
            runtime_notice: None,
            preflight: None,
            preflight_dirty: true,
            integrity: None,
        }
    }

    // -- device discovery -------------------------------------------------

    pub(in crate::trace) fn devices(&self) -> &[CaptureDevice] {
        &self.devices
    }

    pub(in crate::trace) fn devices_loaded(&self) -> bool {
        self.devices_loaded
    }

    pub(in crate::trace) fn selected_device(&self) -> Option<&CaptureDevice> {
        let serial = self.selected_serial.as_deref()?;
        self.devices.iter().find(|device| device.serial == serial)
    }

    pub(in crate::trace) fn device_ready(&self) -> bool {
        self.selected_device().is_some_and(|device| device.online)
    }

    pub(in crate::trace) fn refresh_in_progress(&self) -> bool {
        self.refresh_in_progress
    }

    pub(in crate::trace) fn refresh_error(&self) -> Option<&str> {
        self.refresh_error.as_deref()
    }

    pub(in crate::trace) fn publish_devices(&mut self, devices: &[AdbDevice]) {
        self.devices = devices
            .iter()
            .map(|device| CaptureDevice {
                serial: device.serial.clone(),
                display_name: device.display_name(),
                online: device.is_online(),
            })
            .collect();
        self.devices_loaded = true;
        // A newer shared snapshot supersedes a pending page-local refresh.
        self.device_generation = self.device_generation.wrapping_add(1);
        self.refresh_in_progress = false;
        self.refresh_error = None;
        let preferred = preferred_device_serial(self.selected_serial.as_deref(), &self.devices);
        self.set_selected_serial(preferred);
    }

    pub(super) fn set_selected_serial(&mut self, serial: Option<String>) {
        if self.selected_serial == serial {
            return;
        }
        self.selected_serial = serial;
        self.capabilities = None;
        self.capabilities_in_progress = false;
        self.capability_generation = self.capability_generation.wrapping_add(1);
        if self.selected_template == CaptureTemplate::FullCapture {
            self.selected_categories.clear();
            self.invalidate_preflight();
        }
    }

    pub(in crate::trace) fn apply_devices(
        &mut self,
        devices: &[AdbDevice],
        cx: &mut Context<crate::trace::TraceWorkspace>,
    ) {
        self.publish_devices(devices);
        self.refresh_missing_capabilities(cx);
        cx.notify();
    }

    /// Explicit refresh only: adb devices -l through the read-only adapter.
    pub(in crate::trace) fn refresh_devices(
        &mut self,
        cx: &mut Context<crate::trace::TraceWorkspace>,
    ) {
        if self.refresh_in_progress {
            return;
        }
        self.refresh_in_progress = true;
        self.refresh_error = None;
        self.device_generation = self.device_generation.wrapping_add(1);
        let generation = self.device_generation;
        let cancel = CancellationToken::new();
        let task = cx.background_executor().spawn(async move {
            let location = AdbLocator::new()
                .locate(None)
                .map_err(|error| error.to_string())?;
            let client = aps_adb::AdbClient::new(location);
            client
                .list_devices(&cancel)
                .map_err(|error| error.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.capture.device_generation != generation {
                    return;
                }
                this.capture.refresh_in_progress = false;
                match result {
                    Ok(devices) => {
                        this.capture.apply_devices(&devices, cx);
                    }
                    Err(error) => this.capture.refresh_error = Some(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(in crate::trace) fn select_device(
        &mut self,
        serial: Option<String>,
        cx: &mut Context<crate::trace::TraceWorkspace>,
    ) {
        self.set_selected_serial(serial);
        self.refresh_missing_capabilities(cx);
        cx.notify();
    }

    // -- capability detection --------------------------------------------

    pub(in crate::trace) fn capabilities(&self) -> Option<&DeviceCapabilities> {
        self.capabilities.as_ref()
    }

    #[allow(dead_code)]
    pub(in crate::trace) fn capabilities_in_progress(&self) -> bool {
        self.capabilities_in_progress
    }

    pub(super) fn refresh_missing_capabilities(
        &mut self,
        cx: &mut Context<crate::trace::TraceWorkspace>,
    ) {
        if self.device_ready() && self.capabilities.is_none() && !self.capabilities_in_progress {
            self.refresh_capabilities(cx);
        }
    }

    pub(super) fn refresh_capabilities(&mut self, cx: &mut Context<crate::trace::TraceWorkspace>) {
        let Some(serial) = self.selected_serial.clone() else {
            self.capabilities = None;
            self.capabilities_in_progress = false;
            if self.selected_template == CaptureTemplate::FullCapture {
                self.selected_categories.clear();
                self.invalidate_preflight();
            }
            return;
        };
        self.capability_generation = self.capability_generation.wrapping_add(1);
        let generation = self.capability_generation;
        self.capabilities = None;
        self.capabilities_in_progress = true;
        if self.selected_template == CaptureTemplate::FullCapture {
            self.selected_categories.clear();
            self.invalidate_preflight();
        }
        let cancel = CancellationToken::new();
        let task = cx
            .background_executor()
            .spawn(async move { detect_capabilities_blocking(serial, cancel) });
        cx.spawn(async move |this, cx| {
            let capabilities = task.await;
            this.update(cx, |this, cx| {
                if this.capture.apply_capabilities(generation, capabilities) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn apply_capabilities(
        &mut self,
        generation: u64,
        capabilities: DeviceCapabilities,
    ) -> bool {
        if self.capability_generation != generation {
            return false;
        }
        self.capabilities = Some(capabilities);
        self.capabilities_in_progress = false;
        self.preflight = None;
        self.preflight_dirty = true;
        if self.selected_template == CaptureTemplate::FullCapture {
            self.select_all_categories(true);
        }
        true
    }

    // -- config UI state --------------------------------------------------

    pub(super) fn invalidate_preflight(&mut self) {
        self.preflight = None;
        self.preflight_dirty = true;
        self.config_generation = self.config_generation.wrapping_add(1);
    }

    pub(in crate::trace) fn selected_categories(&self) -> &BTreeSet<String> {
        &self.selected_categories
    }

    pub(in crate::trace) fn toggle_category(&mut self, name: &str, selected: bool) {
        if self.is_active()
            || !self.capabilities.as_ref().is_some_and(|capabilities| {
                capabilities.atrace_categories.contains_key(name)
                    && (self.selected_template != CaptureTemplate::FullCapture
                        || capabilities.category_query_error.is_none())
            })
        {
            return;
        }
        if selected {
            self.selected_categories.insert(name.to_owned());
        } else {
            self.selected_categories.remove(name);
        }
        self.invalidate_preflight();
    }

    pub(in crate::trace) fn select_all_categories(&mut self, selected: bool) {
        if self.is_active() {
            return;
        }
        self.selected_categories = if selected {
            self.capabilities
                .as_ref()
                .filter(|capabilities| {
                    self.selected_template != CaptureTemplate::FullCapture
                        || capabilities.category_query_error.is_none()
                })
                .map(|capabilities| capabilities.atrace_categories.keys().cloned().collect())
                .unwrap_or_default()
        } else {
            BTreeSet::new()
        };
        self.invalidate_preflight();
    }

    pub(in crate::trace) fn preflight_report(
        &self,
    ) -> Option<&super::capture_config::PreflightReport> {
        self.preflight.as_ref()
    }

    pub(in crate::trace) fn config_notice(&self) -> Option<&str> {
        self.config_notice.as_deref()
    }

    pub(in crate::trace) fn runtime_notice(&self) -> Option<&str> {
        self.runtime_notice.as_deref()
    }

    pub(in crate::trace) fn integrity(&self) -> Option<&CaptureIntegritySummary> {
        self.integrity.as_ref()
    }

    pub(in crate::trace) fn reveal_integrity_report(
        &self,
        cx: &mut Context<crate::trace::TraceWorkspace>,
    ) {
        if let Some(path) = self
            .integrity
            .as_ref()
            .and_then(|report| report.report_path.as_ref())
        {
            cx.reveal_path(path);
        }
    }

    pub(super) fn inspect_config(
        &self,
        config: &CaptureConfig,
    ) -> super::capture_config::PreflightReport {
        let capabilities = self.capabilities.as_ref();
        let sources = capabilities
            .filter(|capabilities| {
                capabilities.query_error.is_none() && !capabilities.data_source_names.is_empty()
            })
            .map(|capabilities| &capabilities.data_source_names);
        let categories: Option<BTreeSet<String>> = capabilities
            .filter(|capabilities| {
                capabilities.category_query_error.is_none()
                    && !capabilities.atrace_categories.is_empty()
            })
            .map(|capabilities| capabilities.atrace_categories.keys().cloned().collect());
        let mut report = super::capture_config::preflight(
            &build_config_text(config),
            sources,
            categories.as_ref(),
        );
        report.warnings.push(STARTUP_UNCONFIRMED.to_owned());
        if config.template == CaptureTemplate::FullCapture {
            if capabilities.is_none_or(|capabilities| {
                capabilities.query_error.is_some() || capabilities.data_source_names.is_empty()
            }) {
                report.errors.push(
                    "Full capture requires a successful device capability query before recording"
                        .to_owned(),
                );
            } else if config
                .enabled_probes
                .as_ref()
                .is_some_and(|probes| probes.contains(&Probe::Atrace))
                && categories.is_none()
            {
                report.errors.push(
                    "Full capture with Atrace requires a successful device category query before recording"
                        .to_owned(),
                );
            }
        }
        report
    }

    pub(in crate::trace) fn run_preflight(
        &mut self,
        cx: &mut Context<crate::trace::TraceWorkspace>,
    ) {
        self.preflight = Some(self.inspect_config(&self.config(cx)));
        self.preflight_dirty = false;
        cx.notify();
    }

    pub(in crate::trace) fn save_config(&mut self, cx: &mut Context<crate::trace::TraceWorkspace>) {
        if self.is_active() {
            return;
        }
        let text = self
            .inputs
            .as_ref()
            .map(|inputs| inputs.custom_config.read(cx).value().to_string())
            .unwrap_or_else(|| self.config_draft.clone());
        self.config_notice = Some(match self.data_dir.as_deref() {
            Some(directory) => match super::capture_config::save_draft(directory, &text) {
                Ok(()) => {
                    self.config_draft = text;
                    self.language
                        .text(TextKey::TraceCaptureConfigSaved)
                        .to_owned()
                }
                Err(error) => error,
            },
            None => "The application data directory is unavailable".to_owned(),
        });
        cx.notify();
    }

    pub(super) fn set_custom_text(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<crate::trace::TraceWorkspace>,
    ) {
        self.config_draft = text.clone();
        self.selected_template = CaptureTemplate::Custom;
        let inspection = super::capture_config::preflight(&text, None, None);
        self.selected_categories = inspection.atrace_categories.into_iter().collect();
        if let Some(inputs) = &self.inputs {
            inputs
                .custom_config
                .update(cx, |state, cx| state.set_value(text, window, cx));
        } else {
            self.pending_editor_text = Some(text);
        }
        self.invalidate_preflight();
    }

    pub(in crate::trace) fn reset_config(
        &mut self,
        window: &mut Window,
        cx: &mut Context<crate::trace::TraceWorkspace>,
    ) {
        if self.is_active() {
            return;
        }
        self.set_custom_text(super::capture_config::default_text().to_owned(), window, cx);
        self.save_config(cx);
    }

    pub(in crate::trace) fn import_config(
        &mut self,
        _: &mut Window,
        cx: &mut Context<crate::trace::TraceWorkspace>,
    ) {
        if self.is_active() || self.config_picking {
            return;
        }
        self.invalidate_preflight();
        let generation = self.config_generation;
        self.config_picking = true;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("TraceConfig (.pbtx, .pbtxt, .textproto)".into()),
        });
        cx.spawn(async move |this, cx| {
            let selected = picker.await;
            let path = match selected {
                Ok(Ok(Some(paths))) if paths.len() == 1 => paths[0].clone(),
                _ => {
                    this.update(cx, |this, cx| {
                        this.capture.config_picking = false;
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let task = cx
                .background_executor()
                .spawn(async move { super::capture_config::read_config(&path) });
            let result = task.await;
            this.update(cx, |this, cx| {
                this.capture.config_picking = false;
                if this.capture.config_generation != generation || this.capture.is_active() {
                    return;
                }
                match result {
                    Ok(text) => {
                        let inspection = super::capture_config::preflight(&text, None, None);
                        this.capture.selected_categories =
                            inspection.atrace_categories.into_iter().collect();
                        this.capture.config_draft = text.clone();
                        this.capture.pending_editor_text = Some(text);
                        this.capture.selected_template = CaptureTemplate::Custom;
                        this.capture.config_notice = None;
                        this.capture.preflight = None;
                        this.capture.preflight_dirty = true;
                    }
                    Err(error) => this.capture.config_notice = Some(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(in crate::trace) fn selected_template(&self) -> CaptureTemplate {
        self.selected_template
    }

    pub(in crate::trace) fn enabled_probes(&self) -> &BTreeSet<Probe> {
        &self.enabled_probes
    }

    pub(in crate::trace) fn select_template(&mut self, template: CaptureTemplate, cx: &App) {
        if self.is_active() || self.selected_template == template {
            return;
        }
        let custom_categories = if template == CaptureTemplate::Custom {
            let live = self
                .inputs
                .as_ref()
                .map(|inputs| inputs.custom_config.read(cx).value());
            custom_category_selection(live.as_deref(), &self.config_draft)
        } else {
            BTreeSet::new()
        };
        self.apply_template(template, custom_categories);
    }

    pub(super) fn apply_template(
        &mut self,
        template: CaptureTemplate,
        custom_categories: BTreeSet<String>,
    ) {
        if self.is_active() || self.selected_template == template {
            return;
        }
        self.selected_template = template;
        self.enabled_probes = template.default_probes();
        self.selected_categories = if template == CaptureTemplate::Custom {
            custom_categories
        } else {
            atrace_categories(template)
                .iter()
                .map(|category| (*category).to_owned())
                .collect()
        };
        if template == CaptureTemplate::FullCapture {
            self.select_all_categories(true);
        }
        self.invalidate_preflight();
    }

    pub(in crate::trace) fn toggle_probe(&mut self, probe: Probe, enabled: bool) {
        if self.is_active()
            || (probe == Probe::ProcessThreadAssociation
                && self.selected_template.requires_process_identity())
        {
            return;
        }
        if enabled {
            self.enabled_probes.insert(probe);
        } else {
            self.enabled_probes.remove(&probe);
            if probe == Probe::Atrace {
                self.selected_categories.clear();
            }
        }
        self.invalidate_preflight();
    }

    pub(in crate::trace) fn inputs(&self) -> Option<&CaptureInputs> {
        self.inputs.as_ref()
    }

    /// The title-bar process selection seeds the target package so heap probes
    /// are usable without retyping it; an operator-entered value always wins.
    pub(in crate::trace) fn set_shared_target_package(
        &mut self,
        package: Option<String>,
        cx: &mut Context<crate::trace::TraceWorkspace>,
    ) {
        if self.shared_target_package == package {
            return;
        }
        self.shared_target_package = package;
        cx.notify();
    }

    pub(in crate::trace) fn sync_shared_target_package(
        &mut self,
        window: &mut Window,
        cx: &mut Context<crate::trace::TraceWorkspace>,
    ) {
        let Some(package) = self.shared_target_package.clone() else {
            return;
        };
        let Some(inputs) = &self.inputs else {
            return;
        };
        if self.applied_target_package.as_deref() == Some(package.as_str()) {
            return;
        }
        let current = inputs.target_package.read(cx).value().trim().to_owned();
        if should_apply_shared_target(&current, self.applied_target_package.as_deref()) {
            inputs
                .target_package
                .update(cx, |state, cx| state.set_value(package.clone(), window, cx));
        }
        self.applied_target_package = Some(package);
    }

    /// Lazily creates the configuration fields and applies the current language.
    pub(in crate::trace) fn ensure_inputs(
        &mut self,
        language: Language,
        window: &mut Window,
        cx: &mut Context<crate::trace::TraceWorkspace>,
    ) {
        if self.inputs.is_some() {
            if let Some(text) = self.pending_editor_text.take()
                && let Some(inputs) = &self.inputs
            {
                inputs
                    .custom_config
                    .update(cx, |state, cx| state.set_value(text, window, cx));
            }
            self.set_language(language, window, cx);
            if self.preflight_dirty {
                self.preflight = Some(self.inspect_config(&self.config(cx)));
                self.preflight_dirty = false;
            }
            return;
        }
        let target_package = cx.new(|cx| InputState::new(window, cx));
        let duration = cx.new(|cx| InputState::new(window, cx).default_value("10"));
        let buffer_mb = cx.new(|cx| InputState::new(window, cx).default_value("32"));
        let additional_categories = cx.new(|cx| InputState::new(window, cx));
        let draft = self
            .pending_editor_text
            .take()
            .unwrap_or_else(|| self.config_draft.clone());
        let custom_config = cx.new(|cx| TextareaState::new(window, cx).default_value(draft));
        let subscriptions = vec![
            cx.subscribe(&target_package, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.capture.invalidate_preflight();
                    cx.notify();
                }
            }),
            cx.subscribe(&duration, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.capture.invalidate_preflight();
                    cx.notify();
                }
            }),
            cx.subscribe(&buffer_mb, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.capture.invalidate_preflight();
                    cx.notify();
                }
            }),
            cx.subscribe(&additional_categories, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.capture.invalidate_preflight();
                    cx.notify();
                }
            }),
            cx.subscribe(&custom_config, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.capture.invalidate_preflight();
                    if this.capture.inputs.as_ref().is_some_and(|inputs| {
                        inputs.custom_config.read(cx).value().as_ref()
                            != this.capture.config_draft.as_str()
                    }) {
                        this.capture.config_notice = None;
                    }
                    cx.notify();
                }
            }),
        ];
        self.inputs = Some(CaptureInputs {
            target_package,
            duration,
            buffer_mb,
            additional_categories,
            custom_config,
            _subscriptions: subscriptions,
        });
        self.language = language;
        self.apply_placeholders(language, window, cx);
        self.preflight = Some(self.inspect_config(&self.config(cx)));
        self.preflight_dirty = false;
    }

    pub(in crate::trace) fn set_language(
        &mut self,
        language: Language,
        window: &mut Window,
        cx: &mut Context<crate::trace::TraceWorkspace>,
    ) {
        if self.language == language {
            return;
        }
        self.language = language;
        self.apply_placeholders(language, window, cx);
    }

    pub(super) fn apply_placeholders(
        &self,
        language: Language,
        window: &mut Window,
        cx: &mut Context<crate::trace::TraceWorkspace>,
    ) {
        let Some(inputs) = &self.inputs else {
            return;
        };
        inputs.target_package.update(cx, |state, cx| {
            state.set_placeholder(
                language.text(TextKey::SystemWideForExampleComExampleApp),
                window,
                cx,
            );
        });
        inputs.additional_categories.update(cx, |state, cx| {
            state.set_placeholder(
                language.text(TextKey::CommaSeparatedAtraceCategoriesOrFtraceEvents),
                window,
                cx,
            );
        });
        inputs.custom_config.update(cx, |state, cx| {
            state.set_placeholder(
                language.text(TextKey::PasteAValidPerfettoTraceconfig),
                window,
                cx,
            );
        });
    }

    /// The config implied by the current fields, filtered to supported probes.
    pub(in crate::trace) fn config(&self, cx: &App) -> CaptureConfig {
        let mut config = CaptureConfig::new(self.selected_template);
        let mut target_package = None;
        let mut duration_seconds = 10;
        let mut buffer_size_kb = 32_768;
        let mut additional_categories = Vec::new();
        let mut custom_config_text = None;
        if let Some(inputs) = &self.inputs {
            let target = inputs.target_package.read(cx).value().trim().to_owned();
            target_package = (!target.is_empty()).then_some(target);
            duration_seconds =
                clamp_parse_u32(inputs.duration.read(cx).value().as_ref(), 10, 1, 600);
            buffer_size_kb =
                clamp_parse_u32(inputs.buffer_mb.read(cx).value().as_ref(), 32, 1, 1_024) * 1_024;
            additional_categories = inputs
                .additional_categories
                .read(cx)
                .value()
                .split(|character: char| character == ',' || character.is_whitespace())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .collect();
            let custom = inputs.custom_config.read(cx).value().to_string();
            if self.selected_template == CaptureTemplate::Custom && !custom.trim().is_empty() {
                custom_config_text = Some(custom);
            }
        }
        config.target_package = target_package;
        config.duration_seconds = duration_seconds;
        config.buffer_size_kb = buffer_size_kb;
        dedup_preserving_order(&mut additional_categories);
        config.additional_categories = additional_categories;
        config.custom_config_text = custom_config_text;
        self.apply_selection(&mut config);
        config
    }

    pub(super) fn apply_selection(&self, config: &mut CaptureConfig) {
        let full_capture = config.template == CaptureTemplate::FullCapture;
        let target_present = config
            .target_package
            .as_deref()
            .is_some_and(|target| !full_capture || is_target_package(target));
        config.enabled_probes = Some(
            self.enabled_probes
                .iter()
                .copied()
                .filter(|probe| {
                    self.capabilities
                        .as_ref()
                        .and_then(|capabilities| capabilities.probe_blocker(*probe))
                        .is_none()
                        && (!probe.requires_target_package() || target_present)
                        && (!full_capture
                            || self.capabilities.as_ref().is_some_and(|capabilities| {
                                capabilities.query_error.is_none()
                                    && probe.required_data_source().is_some_and(|source| {
                                        capabilities.data_source_names.contains(source)
                                    })
                            }))
                })
                .collect(),
        );
        let categories = if full_capture {
            self.capabilities.as_ref().filter(|capabilities| {
                capabilities.category_query_error.is_none()
                    && config
                        .enabled_probes
                        .as_ref()
                        .is_some_and(|probes| probes.contains(&Probe::Atrace))
            })
        } else {
            None
        };
        config.atrace_category_selection = Some(
            self.selected_categories
                .iter()
                .filter(|category| {
                    !full_capture
                        || categories.is_some_and(|capabilities| {
                            capabilities.atrace_categories.contains_key(*category)
                        })
                })
                .cloned()
                .collect(),
        );
        if full_capture {
            config.additional_categories.retain(|category| {
                if category.contains('/') {
                    self.capabilities.as_ref().is_some_and(|capabilities| {
                        capabilities.query_error.is_none()
                            && capabilities.data_source_names.contains("linux.ftrace")
                    })
                } else {
                    categories.is_some_and(|capabilities| {
                        capabilities.atrace_categories.contains_key(category)
                    })
                }
            });
        }
    }

    // -- capture lifecycle ------------------------------------------------

    pub(in crate::trace) fn state(&self) -> &CaptureState {
        &self.state
    }

    pub(in crate::trace) fn is_active(&self) -> bool {
        self.state.in_progress()
    }

    pub(in crate::trace) fn startup_unconfirmed(&self) -> bool {
        self.active.is_some()
    }

    /// Starts one explicit capture on the selected online device.
    pub(in crate::trace) fn start(
        &mut self,
        config: CaptureConfig,
        cx: &mut Context<crate::trace::TraceWorkspace>,
    ) {
        if self.is_active() {
            return;
        }
        if let Err(error) = config.validate() {
            self.state = CaptureState::Failed(error);
            cx.notify();
            return;
        }
        let preflight = self.inspect_config(&config);
        let errors = preflight.errors.join("\n");
        self.preflight = Some(preflight);
        if !errors.is_empty() {
            self.state = CaptureState::Failed(errors);
            cx.notify();
            return;
        }
        let Some(data_dir) = self.data_dir.clone() else {
            self.state =
                CaptureState::Failed("The capture artifact directory is unavailable".to_owned());
            cx.notify();
            return;
        };
        let Some(serial) = self
            .selected_device()
            .filter(|device| device.online)
            .map(|device| device.serial.clone())
        else {
            self.state = CaptureState::Failed(
                "Select an online Android device before starting a capture".to_owned(),
            );
            cx.notify();
            return;
        };
        let capability_query_failed = self
            .capabilities
            .as_ref()
            .is_none_or(|capabilities| capabilities.query_error.is_some());
        if config.template == CaptureTemplate::Custom
            && let Some(text) = config.custom_config_text.as_deref()
        {
            if let Err(error) = super::capture_config::save_draft(&data_dir, text) {
                self.config_notice = Some(error);
                cx.notify();
                return;
            }
            self.config_draft = text.to_owned();
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.cancel.cancel();
        self.cancel = CancellationToken::new();
        let cancel = self.cancel.clone();
        self.active = None;
        self.integrity = None;
        self.runtime_notice = None;
        self.state = CaptureState::Preparing {
            stop_requested: false,
        };
        let task = cx.background_executor().spawn(async move {
            capture_start_blocking(serial, config, data_dir, cancel, capability_query_failed)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.capture.generation != generation {
                    return;
                }
                match result {
                    Ok(active) => {
                        let stop_requested = this.capture.accept_started_capture(active);
                        if stop_requested {
                            this.capture.begin_completion(true, cx);
                        } else {
                            this.capture.observe_supervised_completion(generation, cx);
                        }
                    }
                    Err(error) => {
                        this.capture.active = None;
                        this.capture.state = CaptureState::Failed(error.clone());
                        this.on_capture_failed(error, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Accept a late launch without losing a stop requested while preparing.
    pub(super) fn accept_started_capture(&mut self, active: ActiveCapture) -> bool {
        let stop_requested = self.state.stop_requested();
        self.state = CaptureState::Recording {
            started_unix_ms: active.started_unix_ms,
        };
        self.active = Some(active);
        stop_requested
    }

    /// Queue a preparing capture's stop, or stop/save an owned recording.
    pub(in crate::trace) fn stop(&mut self, cx: &mut Context<crate::trace::TraceWorkspace>) {
        if self.state.request_startup_stop() {
            cx.notify();
            return;
        }
        if !matches!(self.state, CaptureState::Recording { .. }) {
            return;
        }
        self.begin_completion(true, cx);
    }

    /// Cancels any in-flight capture; the next generation ignores late results.
    #[allow(dead_code)]
    pub(in crate::trace) fn cancel(&mut self) {
        self.cancel.cancel();
        self.generation = self.generation.wrapping_add(1);
        self.active = None;
        if self.state.in_progress() {
            self.state = CaptureState::Idle;
        }
    }

    pub(super) fn observe_supervised_completion(
        &self,
        generation: u64,
        cx: &mut Context<crate::trace::TraceWorkspace>,
    ) {
        let Some(active) = self.active.as_ref() else {
            return;
        };
        let delay = if active.stop_signal_sent.load(Ordering::Acquire) {
            Duration::from_secs(1)
        } else {
            active.automatic_delay.unwrap_or(Duration::from_secs(1))
        };
        let executable = active.executable.clone();
        let serial = active.serial.clone();
        let remote = active.remote.clone();
        let pid = active.pid;
        let cancel = self.cancel.clone();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            executor.timer(delay).await;
            loop {
                let observing = this.update(cx, |this, _| {
                    this.capture.generation == generation
                        && matches!(this.capture.state, CaptureState::Recording { .. })
                }).unwrap_or(false);
                if !observing { return; }
                let mut adb = AdbRunner::new(executable.clone(), serial.clone(), cancel.clone());
                adb.remote = remote.clone();
                let stopped = executor.spawn(async move { adb.remote_process_stopped(pid) }).await;
                let again = this.update(cx, |this, cx| {
                    if this.capture.generation != generation
                        || !matches!(this.capture.state, CaptureState::Recording { .. }) {
                        return false;
                    }
                    match stopped {
                        Ok(true) => {
                            this.capture.runtime_notice = None;
                            if let Some(active) = this.capture.active.as_mut() {
                                // Keep the observed exit: never signal this PID
                                // again if it is reused before artifact transfer.
                                active.stop_confirmed.store(true, Ordering::Release);
                            }
                            this.capture.begin_completion(false, cx);
                            false
                        }
                        Ok(false) => {
                            if this.capture.clear_recovered_observation_warning() {
                                cx.notify();
                            }
                            true
                        }
                        Err(error) => {
                            this.capture.runtime_notice = Some(format!(
                                "{error}. The owned run remains tracked; automatic stop was not requested."
                            ));
                            cx.notify();
                            true
                        }
                    }
                }).unwrap_or(false);
                if !again { return; }
                executor.timer(Duration::from_secs(1)).await;
            }
        }).detach();
    }

    pub(super) fn begin_completion(
        &mut self,
        request_remote_stop: bool,
        cx: &mut Context<crate::trace::TraceWorkspace>,
    ) {
        if !matches!(self.state, CaptureState::Recording { .. }) {
            return;
        }
        let Some(active) = self.active.clone() else {
            self.state = CaptureState::Failed("Capture session is unavailable".to_owned());
            cx.notify();
            return;
        };
        let Some(data_dir) = self.data_dir.clone() else {
            self.state =
                CaptureState::Failed("The capture artifact directory is unavailable".to_owned());
            cx.notify();
            return;
        };
        let language = self.language;
        let cancel = self.cancel.clone();
        let generation = self.generation;
        self.state = CaptureState::Pulling;
        let task = cx.background_executor().spawn(async move {
            complete_capture_blocking(active, request_remote_stop, data_dir, cancel, language)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.capture.generation != generation {
                    return;
                }
                match result {
                    Ok(output) => {
                        this.capture.active = None;
                        this.capture.integrity = Some(output.integrity.clone());
                        this.capture.state = CaptureState::Completed {
                            trace_path: output.trace_path.clone(),
                            size_bytes: output.trace_size_bytes,
                        };
                        this.on_capture_completed(output, cx);
                    }
                    Err(error) => {
                        this.capture.apply_completion_failure(error.clone());
                        if matches!(this.capture.state, CaptureState::Recording { .. }) {
                            this.capture.observe_supervised_completion(generation, cx);
                        }
                        this.on_capture_failed(error, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn clear_recovered_observation_warning(&mut self) -> bool {
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.stop_signal_sent.load(Ordering::Acquire))
        {
            // A successful running probe is not confirmation of graceful stop.
            return false;
        }
        self.runtime_notice.take().is_some()
    }

    pub(super) fn apply_completion_failure(&mut self, error: String) {
        if let Some(active) = self.active.as_ref()
            && !active.stop_confirmed.load(Ordering::Acquire)
        {
            self.state = CaptureState::Recording {
                started_unix_ms: active.started_unix_ms,
            };
            self.runtime_notice = Some(error);
        } else {
            self.active = None;
            self.runtime_notice = None;
            self.state = CaptureState::Failed(error);
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
