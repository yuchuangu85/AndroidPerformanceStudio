use super::*;

impl Studio {
    pub fn new(
        settings: Settings,
        settings_path: Option<PathBuf>,
        notice: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let metadata_path = settings_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(|root| root.join(aps_storage::DATABASE_FILE_NAME));
        let snapshot_root = settings_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(|root| root.join("cpu-artifacts"));
        let cpu = cx.new(|cx| {
            CpuWorkspace::new(
                settings.language.resolved(),
                metadata_path.clone(),
                snapshot_root,
                window,
                cx,
            )
        });
        // The CPU page owns the "Run AI Analysis" action from its report tab
        // row, so it needs an upward handle to the shell preflight.
        let studio_handle = cx.weak_entity();
        cpu.update(cx, |cpu, _| cpu.set_studio(studio_handle.clone()));
        let ai = cx.new(|cx| AiWorkspace::new(settings.language.resolved(), window, cx));
        // Rust-owned AI state: settings, Keychain-backed credentials, conversation
        // database and report artifacts live under <Rust data dir>/ai only.
        let ai_data_dir = settings_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(|root| root.join("ai"));
        if let Some(directory) = ai_data_dir {
            // Debug-only verification seam: keep AI credentials in memory so a
            // native check never writes to the user's login Keychain.
            #[cfg(debug_assertions)]
            let opened = std::env::var_os("APS_RUST_AI_MEMORY_SECRETS").map_or_else(
                || aps_ai::runtime::AiRuntime::open(directory.clone()),
                |_| {
                    aps_ai::runtime::AiRuntime::open_with_secret_store(
                        directory.clone(),
                        aps_ai::AiSecretStore::memory(),
                    )
                },
            );
            #[cfg(not(debug_assertions))]
            let opened = aps_ai::runtime::AiRuntime::open(directory);
            if let Ok(runtime) = opened {
                let _ = runtime.set_http_client(cx.http_client());
                ai.update(cx, |ai, cx| ai.set_runtime(runtime, cx));
            }
        }
        // Validated AI findings navigate to their persisted source candidates and
        // the chat sidebar opens the real AI settings page.
        let settings_handle = studio_handle.clone();
        let source_handle = studio_handle.clone();
        ai.update(cx, |ai, _| {
            ai.set_open_settings(Box::new(move |window, cx| {
                settings_handle
                    .update(cx, |studio, cx| studio.open_ai_settings(window, cx))
                    .ok();
            }));
            ai.set_open_source(Box::new(move |candidate_id, window, cx| {
                source_handle
                    .update(cx, |studio, cx| {
                        studio.open_source_candidate(candidate_id, window, cx)
                    })
                    .ok();
            }));
        });
        let artifact_root = settings_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(|root| root.join("captures"));
        let capture = cx.new(|cx| {
            CaptureWorkspace::new(
                settings.language.resolved(),
                artifact_root,
                settings.capture_duration_seconds,
                settings.capture_frequency_hz,
                window,
                cx,
            )
        });
        cpu.update(cx, |cpu, cx| cpu.bind_capture(capture.clone(), cx));
        let method = cx.new(|_| MethodWorkspace::new(settings.language.resolved()));
        let source = cx.new(|cx| {
            SourceWorkspace::new(settings.language.resolved(), metadata_path, window, cx)
        });
        // The page owns its "Run AI analysis" and "AI Settings" entries and needs
        // the same upward shell handle as the CPU report.
        source.update(cx, |source, cx| {
            source.set_studio(studio_handle.clone());
            source.set_lsp_enabled(settings.source_lsp_enabled, cx);
        });
        let trace = cx.new(|cx| {
            TraceWorkspace::new(
                settings.language.resolved(),
                settings_path.as_deref(),
                window,
                cx,
            )
        });
        trace.update(cx, |trace, _| trace.set_studio(studio_handle.clone()));
        let frame = cx.new(|cx| {
            FrameWorkspace::new(
                settings.language.resolved(),
                settings_path.as_deref(),
                window,
                cx,
            )
        });
        let benchmark = cx.new(|cx| {
            BenchmarkWorkspace::new(
                settings.language.resolved(),
                settings_path.as_deref(),
                window,
                cx,
            )
        });
        benchmark.update(cx, |benchmark, _| {
            benchmark.set_studio(studio_handle.clone())
        });
        let inspector =
            cx.new(|cx| InspectorWorkspace::new(settings.language.resolved(), window, cx));
        // The Inspector findings pane owns its "Run AI analysis" entry and needs the
        // same upward preflight handle as the CPU report.
        inspector.update(cx, |inspector, _| {
            inspector.set_studio(studio_handle.clone())
        });
        let imports: HashMap<Destination, Entity<ImportWorkspace>> = [
            Destination::Memory,
            Destination::Network,
            Destination::Startup,
            Destination::Battery,
            Destination::Gpu,
        ]
        .into_iter()
        .map(|kind| {
            let workspace = cx.new(|_| ImportWorkspace::new(kind, settings.language.resolved()));
            workspace.update(cx, |workspace, _| {
                workspace.set_studio(studio_handle.clone());
                workspace.set_startup_skip_confirm(settings.startup_skip_confirm);
            });
            (kind, workspace)
        })
        .collect();
        let mut subscriptions = vec![
            cx.subscribe_in(
                &ai,
                window,
                |this, _, diff: &crate::frame::ReviewDiff, window, cx| {
                    if this.destination == Destination::Ai
                        && this.ai_origin == Some(Destination::Frame)
                    {
                        crate::frame::show_optimization(
                            diff,
                            this.settings.language.resolved(),
                            this.frame.clone(),
                            window,
                            cx,
                        );
                    }
                },
            ),
            cx.subscribe(
                &frame,
                |this, _, request: &FrameLayoutInspectionRequest, cx| {
                    if this.destination == Destination::Frame {
                        this.open_frame_layout(request, cx);
                    }
                },
            ),
            cx.subscribe_in(&frame, window, Self::handle_frame_probe),
            cx.subscribe_in(
                &frame,
                window,
                |this, page, _: &AnalysisRequested, window, cx| {
                    if this.destination == Destination::Frame {
                        let request = page.read(cx).analysis_request();
                        this.present_ai_request(Destination::Frame, request, window, cx);
                    }
                },
            ),
            cx.subscribe(
                &inspector,
                |this, _, event: &crate::home_recent::RecentArtifactOpened, cx| {
                    this.record_recent_artifact(event.clone(), cx);
                },
            ),
            cx.subscribe(
                &trace,
                |this, _, event: &crate::home_recent::RecentArtifactOpened, cx| {
                    this.record_recent_artifact(event.clone(), cx);
                },
            ),
            cx.observe(&cpu, |this, _, cx| {
                let identity = this.cpu.read(cx).ai_context_identity();
                this.invalidate_ai(Destination::Cpu, identity, cx);
                this.refresh_route_menus(cx);
            }),
            cx.observe(&method, |this, _, cx| {
                this.invalidate_ai(Destination::MethodRecording, None, cx);
                this.refresh_route_menus(cx);
            }),
            cx.observe(&inspector, |this, _, cx| {
                this.invalidate_ai(Destination::LayoutInspector, None, cx);
                this.refresh_route_menus(cx);
            }),
            cx.observe(&source, |this, _, cx| {
                this.ai_request_epoch.cancel();
                if this.ai_origin.is_some() {
                    this.ai.update(cx, |ai, cx| ai.invalidate_origin(cx));
                    this.ai_origin = None;
                    this.ai_origin_identity = None;
                }
                this.refresh_route_menus(cx);
            }),
            cx.observe(&trace, |this, _, cx| {
                this.invalidate_ai(Destination::Trace, None, cx);
                this.refresh_route_menus(cx);
            }),
            cx.observe(&frame, |this, _, cx| {
                this.invalidate_ai(Destination::Frame, None, cx);
                this.refresh_route_menus(cx);
            }),
            cx.observe(&capture, |_, _, cx| cx.notify()),
            cx.subscribe(&capture, |this, _, completed: &CaptureCompleted, cx| {
                this.captured = completed.0.protobuf.clone();
                let action = capture_completion_action(
                    this.destination,
                    this.settings_page,
                    this.captured.is_some(),
                    this.cpu.read(cx).can_accept_captured_profile(),
                );
                this.notice = Some(this.settings.language.text(action.notice_key()).into());
                if action == CaptureCompletionAction::OpenCpu {
                    this.open_captured(cx);
                }
                this.refresh_route_menus(cx);
                cx.notify();
            }),
        ];
        if let Some(memory) = imports.get(&Destination::Memory) {
            subscriptions.push(cx.subscribe_in(
                memory,
                window,
                |this, _, request: &OpenVerifiedArtSource, window, cx| {
                    this.open_verified_art_source(request.clone(), window, cx);
                },
            ));
            subscriptions.push(cx.subscribe_in(
                memory,
                window,
                |this, _, request: &OpenVerifiedNativeSource, window, cx| {
                    this.open_verified_native_source(request.clone(), window, cx);
                },
            ));
            subscriptions.push(cx.subscribe_in(
                memory,
                window,
                |this, _, request: &OpenVerifiedMemoryField, window, cx| {
                    this.open_verified_memory_field(request.clone(), window, cx);
                },
            ));
            subscriptions.push(cx.subscribe_in(
                memory,
                window,
                |this, page, _: &AnalysisRequested, window, cx| {
                    if this.destination == Destination::Memory {
                        let request = page.read(cx).memory_analysis_request();
                        this.present_ai_request(Destination::Memory, request, window, cx);
                    }
                },
            ));
            subscriptions.push(cx.subscribe(
                memory,
                |this, _, _: &crate::home_recent::RecentHistoryChanged, cx| {
                    this.refresh_home_recent(cx);
                },
            ));
            subscriptions.push(cx.subscribe(
                memory,
                |this, _, event: &crate::home_recent::RecentArtifactOpened, cx| {
                    this.record_recent_artifact(event.clone(), cx);
                },
            ));
        }
        // Pane visibility feeds the Layout Inspector View menu checks.
        subscriptions.push(
            cx.subscribe(&inspector, |this, _, _: &InspectorPanelsChanged, cx| {
                this.refresh_route_menus(cx)
            }),
        );
        for (kind, import) in &imports {
            let kind = *kind;
            subscriptions.push(cx.observe(import, move |this, _, cx| {
                this.invalidate_ai(kind, None, cx);
                this.refresh_route_menus(cx);
            }));
        }
        if let Some(gpu) = imports.get(&Destination::Gpu) {
            subscriptions.push(cx.subscribe(
                gpu,
                |this, _, event: &crate::import::OpenGpuTrace, cx| {
                    if let Some(path) = event.0.clone() {
                        this.trace.update(cx, |trace, cx| {
                            trace.open_trace_path(path, cx);
                        });
                    }
                    this.navigate(Destination::Trace, cx);
                },
            ));
        }
        subscriptions.push(cx.observe(&benchmark, |this, _, cx| {
            this.invalidate_ai(Destination::Benchmark, None, cx);
            this.refresh_route_menus(cx);
        }));
        // A benchmark case may record trace artifacts; opening one goes through the
        // same Trace Analyzer import path as every other page.
        subscriptions.push(
            cx.subscribe(&benchmark, |this, _, event: &OpenBenchmarkTrace, cx| {
                if let Some(path) = event.0.clone() {
                    this.trace
                        .update(cx, |trace, cx| trace.open_trace_path(path, cx));
                }
                this.navigate(Destination::Trace, cx);
            }),
        );
        // The title bar owns the shared ADB target for the whole window; pages
        // follow the published selection instead of rediscovering devices.
        let settings_ui = settings_page::SettingsUi::new(
            &settings,
            settings_path.as_deref(),
            &capture,
            window,
            cx,
            &mut subscriptions,
        );
        let targets = cx.new(|cx| TargetsWorkspace::new(settings.language.resolved(), window, cx));
        let notifications = cx.new(|_cx| NotificationCenter::new(settings.language.resolved()));
        subscriptions.push(cx.observe(&notifications, |_, _, cx| cx.notify()));
        let initial_target_lists = targets.read(cx).current_lists();
        subscriptions.push(cx.subscribe(
            &targets,
            |this, targets, event: &TargetSelectionChanged, cx| {
                let serial = event.serial.clone();
                let pid = event.pid;
                let lists = targets.read(cx).current_lists();
                let package = lists
                    .as_ref()
                    .and_then(|lists| shared_process_package(&lists.processes, pid));
                if let Some(memory) = this.imports.get(&Destination::Memory) {
                    memory.update(cx, |memory, cx| {
                        memory.set_memory_capture_target(serial.clone(), pid, cx);
                        if let Some(lists) = &lists {
                            memory.apply_memory_capture_targets(
                                &lists.devices,
                                &lists.processes,
                                cx,
                            );
                        }
                    });
                }
                for destination in [
                    Destination::Startup,
                    Destination::Battery,
                    Destination::Network,
                ] {
                    if let Some(workspace) = this.imports.get(&destination) {
                        workspace.update(cx, |workspace, cx| {
                            match destination {
                                Destination::Startup => {
                                    workspace.set_startup_capture_target(serial.clone(), pid, cx)
                                }
                                Destination::Battery => {
                                    workspace.set_battery_capture_target(serial.clone(), pid, cx)
                                }
                                Destination::Network => {
                                    workspace.set_network_capture_target(serial.clone(), pid, cx)
                                }
                                _ => unreachable!(),
                            }
                            if let Some(lists) = &lists {
                                match destination {
                                    Destination::Startup => workspace
                                        .apply_startup_capture_targets(
                                            &lists.devices,
                                            &lists.processes,
                                            cx,
                                        ),
                                    Destination::Battery => workspace
                                        .apply_battery_capture_targets(
                                            &lists.devices,
                                            &lists.processes,
                                            cx,
                                        ),
                                    Destination::Network => workspace
                                        .apply_network_capture_targets(
                                            &lists.devices,
                                            &lists.processes,
                                            cx,
                                        ),
                                    _ => unreachable!(),
                                }
                            }
                        });
                    }
                }
                this.benchmark.update(cx, |benchmark, cx| {
                    benchmark.set_shared_device(serial.clone(), cx);
                });
                this.capture.update(cx, |capture, cx| {
                    capture.set_shared_target(serial.clone(), pid, cx)
                });
                this.method.update(cx, |method, cx| {
                    method.sync_shared_target(
                        serial.clone(),
                        pid,
                        lists.as_ref().map_or(&[], |lists| lists.devices.as_slice()),
                        lists
                            .as_ref()
                            .map_or(&[], |lists| lists.processes.as_slice()),
                        cx,
                    )
                });
                this.inspector.update(cx, |inspector, cx| {
                    inspector.set_target(event.serial.clone(), cx)
                });
                if this.destination == Destination::LayoutInspector {
                    this.inspector
                        .update(cx, |inspector, cx| inspector.capture_if_idle(cx));
                }
                this.trace.update(cx, |trace, cx| {
                    trace.select_capture_device(serial.clone(), cx);
                    trace.set_capture_target_package(package, cx);
                });
                if let Some(serial) = event.serial.clone() {
                    this.frame.update(cx, |frame, cx| {
                        frame.set_shared_target(Some(serial), pid, cx);
                    });
                }
                if let Some(gpu) = this.imports.get(&Destination::Gpu) {
                    gpu.update(cx, |gpu, cx| gpu.set_gpu_target(event.serial.clone(), cx));
                }
            },
        ));
        subscriptions.push(
            cx.subscribe(&targets, |this, _, event: &TargetListsChanged, cx| {
                if let Some(memory) = this.imports.get(&Destination::Memory) {
                    memory.update(cx, |memory, cx| {
                        memory.apply_memory_capture_targets(&event.devices, &event.processes, cx);
                    });
                }
                for destination in [
                    Destination::Startup,
                    Destination::Battery,
                    Destination::Network,
                ] {
                    if let Some(workspace) = this.imports.get(&destination) {
                        workspace.update(cx, |workspace, cx| match destination {
                            Destination::Startup => workspace.apply_startup_capture_targets(
                                &event.devices,
                                &event.processes,
                                cx,
                            ),
                            Destination::Battery => workspace.apply_battery_capture_targets(
                                &event.devices,
                                &event.processes,
                                cx,
                            ),
                            Destination::Network => workspace.apply_network_capture_targets(
                                &event.devices,
                                &event.processes,
                                cx,
                            ),
                            _ => unreachable!(),
                        });
                    }
                }
                let selected = this.targets.read(cx).selected_device().map(str::to_owned);
                let selected_pid = this.targets.read(cx).selected_process();
                let selected_package = shared_process_package(&event.processes, selected_pid);
                let selected = selected.filter(|serial| {
                    event
                        .devices
                        .iter()
                        .any(|device| device.serial == *serial && device.is_online())
                });
                this.benchmark.update(cx, |benchmark, cx| {
                    benchmark.set_shared_device(selected.clone(), cx)
                });
                let trace_serial = selected.clone();
                this.trace.update(cx, |trace, cx| {
                    trace.apply_shared_target_devices(&event.devices, cx);
                    if let Some(serial) = trace_serial {
                        trace.select_capture_device(Some(serial), cx);
                    }
                    trace.set_capture_target_package(selected_package, cx);
                });
                this.frame.update(cx, |frame, cx| {
                    let selection = (
                        frame.selected_shared_target().0.map(str::to_owned),
                        frame.selected_shared_target().1,
                    );
                    frame.apply_shared_target_lists(
                        &event.devices,
                        &event.processes,
                        selection.0.as_deref(),
                        selection.1,
                        cx,
                    )
                });
                this.method.update(cx, |method, cx| {
                    method.sync_shared_target(
                        selected,
                        selected_pid,
                        &event.devices,
                        &event.processes,
                        cx,
                    )
                });
            }),
        );
        if let Some(lists) = initial_target_lists {
            let selected = targets.read(cx).selected_device().map(str::to_owned);
            let selected_pid = targets.read(cx).selected_process();
            let selected_package = shared_process_package(&lists.processes, selected_pid);
            let selected = selected.filter(|serial| {
                lists
                    .devices
                    .iter()
                    .any(|device| device.serial == *serial && device.is_online())
            });
            benchmark.update(cx, |benchmark, cx| {
                benchmark.set_shared_device(selected.clone(), cx)
            });
            if let Some(memory) = imports.get(&Destination::Memory) {
                memory.update(cx, |memory, cx| {
                    memory.apply_memory_capture_targets(&lists.devices, &lists.processes, cx);
                });
            }
            for destination in [
                Destination::Startup,
                Destination::Battery,
                Destination::Network,
            ] {
                if let Some(workspace) = imports.get(&destination) {
                    workspace.update(cx, |workspace, cx| match destination {
                        Destination::Startup => workspace.apply_startup_capture_targets(
                            &lists.devices,
                            &lists.processes,
                            cx,
                        ),
                        Destination::Battery => workspace.apply_battery_capture_targets(
                            &lists.devices,
                            &lists.processes,
                            cx,
                        ),
                        Destination::Network => workspace.apply_network_capture_targets(
                            &lists.devices,
                            &lists.processes,
                            cx,
                        ),
                        _ => unreachable!(),
                    });
                }
            }
            let trace_serial = selected.clone();
            trace.update(cx, |trace, cx| {
                trace.apply_shared_target_devices(&lists.devices, cx);
                if let Some(serial) = trace_serial {
                    trace.select_capture_device(Some(serial), cx);
                }
                trace.set_capture_target_package(selected_package, cx);
            });
            frame.update(cx, |frame, cx| {
                let selection = (
                    frame.selected_shared_target().0.map(str::to_owned),
                    frame.selected_shared_target().1,
                );
                frame.apply_shared_target_lists(
                    &lists.devices,
                    &lists.processes,
                    selection.0.as_deref(),
                    selection.1,
                    cx,
                );
            });
            method.update(cx, |method, cx| {
                method.sync_shared_target(
                    selected,
                    selected_pid,
                    &lists.devices,
                    &lists.processes,
                    cx,
                )
            });
        }
        subscriptions.push(cx.observe(&ai, |_, _, cx| cx.notify()));
        subscriptions.push(cx.observe(&targets, |_, _, cx| cx.notify()));
        subscriptions.push(cx.subscribe_in(
            &inspector,
            window,
            |this, _, event: &crate::inspector::InspectorPreferencesChanged, window, cx| {
                this.settings.layout = event.0;
                this.persist_settings(window, cx);
            },
        ));
        inspector.update(cx, |inspector, cx| {
            inspector.apply_preferences(settings.layout, cx)
        });
        cpu.update(cx, |cpu, cx| {
            cpu.set_follow_tooltip(settings.simpleperf_follow_tooltip, cx);
            cpu.set_viewer_engine(settings.simpleperf_viewer_engine, cx);
        });
        window.set_rem_size(px(16. * settings.display_scale.multiplier()));
        let focus = cx.focus_handle();
        let self_handle = cx.weak_entity();
        window.focus(&focus, cx);
        let mut studio = Self {
            settings,
            settings_path,
            destination: Destination::Home,
            cpu,
            ai,
            capture,
            method,
            source,
            trace,
            frame,
            benchmark,
            inspector,
            imports,
            focus,
            notice,
            notifications,
            notice_task: None,
            save_generation: 0,
            settings_save: None,
            targets,
            ai_origin: None,
            ai_origin_identity: None,
            ai_generation: 0,
            ai_request_epoch: AiRequestEpoch::default(),
            memory_source_request_epoch: AiRequestEpoch::default(),
            captured: None,
            settings_page: SettingsPage::General,
            settings_scroll: ScrollHandle::new(),
            settings_ui,
            home_recent: home_page::HomeRecentState::Loading,
            home_recent_generation: 0,
            home_recent_task: None,
            inspector_recent: InspectorRecentHistory::default(),
            history_mutations: HistoryMutationQueue::default(),
            home_import_pending: false,
            route_menu: Vec::new(),
            route_menu_dispatch: Rc::new(Vec::new()),
            route_menu_signature: String::new(),
            self_handle,
            _subscriptions: subscriptions,
        };
        studio.refresh_route_menus(cx);
        studio.refresh_home_recent(cx);
        studio.refresh_inspector_recent(cx);
        // Page errors are transient UI state, so the shell samples each workspace
        // on a bounded cadence and turns changed messages into notification cards.
        studio.notice_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                if this
                    .update(cx, |studio, cx| studio.collect_notices(cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
        // Debug-only verification seam: lets a headless/native UI check open a
        // real HPROF on launch without driving the native file picker. Release
        // builds never read the variable.
        #[cfg(debug_assertions)]
        if let Some(path) = std::env::var_os("APS_RUST_OPEN_HPROF") {
            let memory = studio.imports.get(&Destination::Memory).cloned();
            if let Some(memory) = memory {
                let opened = memory.update(cx, |memory, cx| {
                    memory.open_home_artifact(std::path::PathBuf::from(path), cx)
                });
                if opened {
                    studio.set_destination(Destination::Memory, cx);
                }
            }
        }
        // Debug-only verification seam: starts on a route without driving the
        // native navigation, so menu/toolbar checks run headlessly.
        #[cfg(debug_assertions)]
        if std::env::var_os("APS_ALLOCATION_TRACE").is_some()
            && let Some(memory) = studio.imports.get(&Destination::Memory)
        {
            memory.update(cx, |memory, cx| memory.open_debug_allocation(cx));
            studio.set_destination(Destination::Memory, cx);
        }
        #[cfg(debug_assertions)]
        if let Some(route) = std::env::var_os("APS_RUST_OPEN_ROUTE") {
            let route = route.to_string_lossy().to_ascii_lowercase();
            if let Some(destination) = debug_route_destination(&route) {
                (studio.destination, studio.settings_page) =
                    resolve_capture_route(destination, studio.settings_page);
                if destination == Destination::Memory
                    && let Some(memory) = studio.imports.get(&Destination::Memory)
                {
                    memory.update(cx, |memory, cx| memory.memory_debug_seed(cx));
                }
            }
        }
        #[cfg(debug_assertions)]
        if let Some(path) = std::env::var_os("APS_RUST_OPEN_METHOD") {
            studio.set_destination(Destination::MethodRecording, cx);
            studio.method.update(cx, |method, cx| {
                method.open_debug_trace(std::path::PathBuf::from(path), cx);
            });
        }
        // Debug-only verification seam: opens a picked CPU source on launch
        // without driving the native file picker. Runs after the route seam so an
        // explicit CPU source always lands on the CPU workspace.
        #[cfg(debug_assertions)]
        if let Some(path) = std::env::var_os("APS_RUST_OPEN_CPU") {
            studio.set_destination(Destination::Cpu, cx);
            let cpu = studio.cpu.clone();
            cpu.update(cx, |cpu, cx| {
                cpu.open_debug_source(std::path::PathBuf::from(path), cx)
            });
        }
        // Debug-only verification seam: opens Settings on the AI page without
        // driving the native navigation.
        #[cfg(debug_assertions)]
        if std::env::var_os("APS_RUST_OPEN_SETTINGS_AI").is_some() {
            studio.set_destination(Destination::Settings, cx);
            studio.settings_page = SettingsPage::Ai;
        }
        // Debug-only verification seam: opens an exported frame-analysis.json
        // on launch without driving the native file picker.
        #[cfg(debug_assertions)]
        if let Some(path) = std::env::var_os("APS_RUST_OPEN_FRAME_JSON") {
            studio.set_destination(Destination::Frame, cx);
            studio.frame.update(cx, |frame, cx| {
                frame.import_debug_analysis_json(std::path::PathBuf::from(path), cx)
            });
        }
        // Debug-only verification seam: opens a real Inspector archive without
        // driving the platform file picker.
        #[cfg(debug_assertions)]
        if let Some(path) = std::env::var_os("APS_RUST_OPEN_INSPECTOR") {
            studio.set_destination(Destination::LayoutInspector, cx);
            studio.inspector.update(cx, |inspector, cx| {
                inspector.open_debug_archive(std::path::PathBuf::from(path), cx)
            });
        }
        #[cfg(debug_assertions)]
        if let Some(path) = std::env::var_os("APS_RUST_OPEN_TRACE") {
            studio.trace.update(cx, |trace, cx| {
                trace.open_trace_path(std::path::PathBuf::from(path), cx)
            });
        }
        // Debug-only verification seam: triggers one live Inspector capture on
        // launch so the layout rendering path can be checked without native
        // clicks. The value is the target device serial.
        // Debug-only verification seam: seeds the notification panel with one card
        // per severity so the popover can be checked without triggering failures.
        #[cfg(debug_assertions)]
        if std::env::var_os("APS_RUST_NOTIFICATIONS_DEMO").is_some() {
            studio.notifications.update(cx, |notifications, cx| {
                notifications.push_debug(
                    crate::notifications::NoticeLevel::Info,
                    "Home",
                    "App started; layout capture is ready.",
                );
                notifications.push_debug(
                    crate::notifications::NoticeLevel::Warning,
                    "Layout Inspector",
                    "Device target changed during capture; refresh again.",
                );
                notifications.push_debug(
                    crate::notifications::NoticeLevel::Error,
                    "Memory",
                    "Capture failed: adb exec-out screencap -p failed (exit Some(1))",
                );
                cx.notify();
            });
        }
        // Debug-only verification seam: opens the notification popover on launch.
        #[cfg(debug_assertions)]
        if std::env::var_os("APS_RUST_OPEN_NOTIFICATIONS").is_some() {
            studio.notifications.update(cx, |notifications, cx| {
                notifications.open();
                cx.notify();
            });
        }
        #[cfg(debug_assertions)]
        if let Some(serial) = std::env::var_os("APS_RUST_INSPECTOR_CAPTURE") {
            studio.set_destination(Destination::LayoutInspector, cx);
            let serial = serial.to_string_lossy().into_owned();
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1500))
                    .await;
                this.update(cx, |studio, cx| {
                    studio.inspector.update(cx, |inspector, cx| {
                        inspector.set_target(Some(serial), cx);
                        inspector.refresh(cx);
                    });
                })
                .ok();
            })
            .detach();
        }
        studio
    }
}
