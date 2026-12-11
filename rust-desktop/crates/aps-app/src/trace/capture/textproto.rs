use super::*;

// ---------------------------------------------------------------------------
// Config text builder (PerfettoConfigTextBuilder.kt).
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DataSource {
    pub(super) name: &'static str,
    pub(super) config: String,
    pub(super) target_buffer: Option<u32>,
}

// Full capture puts high-rate ftrace data in the primary ring buffer. Keep
// process/package descriptors in a small non-overwriting buffer so their
// one-time metadata remains available to Trace Processor.
pub(super) const PROCESS_METADATA_BUFFER: u32 = 1;
pub(super) const PROCESS_METADATA_BUFFER_SIZE_KB: u32 = 2_048;

pub(super) const MEMORY_PROFILE_RECLAIM_EVENTS: &[&str] = &[
    "vmscan/mm_vmscan_direct_reclaim_begin",
    "vmscan/mm_vmscan_direct_reclaim_end",
    "vmscan/mm_vmscan_kswapd_wake",
    "vmscan/mm_vmscan_kswapd_sleep",
];

pub(super) const SYS_STATS_PROBES: [Probe; 4] = [
    Probe::CpuUsage,
    Probe::CpuFrequency,
    Probe::KernelMeminfo,
    Probe::Vmstat,
];
pub(super) const PROCESS_STATS_PROBES: [Probe; 2] =
    [Probe::ProcessStats, Probe::ProcessThreadAssociation];

/// Builds a text-proto TraceConfig accepted by the Android perfetto --txt CLI.
pub(super) fn build_config_text(config: &CaptureConfig) -> String {
    if config.template == CaptureTemplate::Custom
        && let Some(custom) = config
            .custom_config_text
            .as_deref()
            .filter(|text| !text.trim().is_empty())
    {
        return custom.to_owned();
    }

    let probes = config
        .enabled_probes
        .clone()
        .unwrap_or_else(|| config.template.default_probes());
    let mut extra_ftrace_events = Vec::new();
    let mut extra_atrace_categories = Vec::new();
    for category in &config.additional_categories {
        if category.contains('/') {
            extra_ftrace_events.push(category.clone());
        } else {
            extra_atrace_categories.push(category.clone());
        }
    }

    let mut ftrace_events: Vec<String> = probes
        .iter()
        .flat_map(|probe| {
            ftrace_events(*probe)
                .iter()
                .map(|event| (*event).to_owned())
        })
        .collect();
    if config.template == CaptureTemplate::MemoryProfile
        && probes.contains(&Probe::HighFrequencyMemory)
    {
        ftrace_events.extend(
            MEMORY_PROFILE_RECLAIM_EVENTS
                .iter()
                .map(|event| (*event).into()),
        );
    }
    ftrace_events.extend(extra_ftrace_events);
    dedup_preserving_order(&mut ftrace_events);

    let full_capture = config.template == CaptureTemplate::FullCapture;
    let mut atrace_categories: Vec<String> = if full_capture && !probes.contains(&Probe::Atrace) {
        Vec::new()
    } else if let Some(selected) = &config.atrace_category_selection {
        selected.iter().cloned().collect()
    } else if probes.contains(&Probe::Atrace) {
        atrace_categories(config.template)
            .iter()
            .map(|category| (*category).to_owned())
            .collect()
    } else {
        Vec::new()
    };
    if !full_capture || probes.contains(&Probe::Atrace) {
        atrace_categories.extend(extra_atrace_categories);
    }
    dedup_preserving_order(&mut atrace_categories);

    let mut atrace_apps: Vec<String> = Vec::new();
    if !full_capture || probes.contains(&Probe::Atrace) {
        if let Some(target) = config
            .target_package
            .as_deref()
            .filter(|target| !target.trim().is_empty())
        {
            atrace_apps.push(target.to_owned());
        } else if full_capture {
            // Perfetto's atrace wildcard enables annotations from all apps only.
            atrace_apps.push("*".to_owned());
        }
    }
    if !full_capture
        && probes.contains(&Probe::LowMemoryKiller)
        && !atrace_apps.iter().any(|app| app == "lmkd")
    {
        atrace_apps.push("lmkd".to_owned());
    }

    let mut data_sources: Vec<DataSource> = Vec::new();
    if !ftrace_events.is_empty() || !atrace_categories.is_empty() || !atrace_apps.is_empty() {
        data_sources.push(ftrace_data_source(
            &ftrace_events,
            &atrace_categories,
            &atrace_apps,
            probes.contains(&Probe::AdvancedFtrace),
        ));
    }
    if probes.iter().any(|probe| SYS_STATS_PROBES.contains(probe)) {
        data_sources.push(system_stats_data_source(&probes));
    }
    // These presets need process UIDs for package attribution, independently
    // of the optional probes and without periodic memory polling.
    if config.template.requires_process_identity()
        || probes
            .iter()
            .any(|probe| PROCESS_STATS_PROBES.contains(probe))
    {
        let mut process_stats = process_stats_data_source(probes.contains(&Probe::ProcessStats));
        if full_capture {
            process_stats.target_buffer = Some(PROCESS_METADATA_BUFFER);
        }
        data_sources.push(process_stats);
    }
    let target = config
        .target_package
        .as_deref()
        .filter(|target| !full_capture || is_target_package(target));
    push_direct_data_sources(&mut data_sources, &probes, target);
    data_sources.push(DataSource {
        name: "android.packages_list",
        config: String::new(),
        target_buffer: (full_capture).then_some(PROCESS_METADATA_BUFFER),
    });

    compose_config(
        config.duration_seconds.saturating_mul(1_000),
        config.buffer_size_kb,
        &data_sources,
        Some(5_000),
    )
}

/// PerfettoConfigComposer.compose.
pub(super) fn compose_config(
    duration_ms: u32,
    buffer_size_kb: u32,
    data_sources: &[DataSource],
    flush_period_ms: Option<u32>,
) -> String {
    let mut text = String::new();
    text.push_str("buffers: {\n");
    text.push_str(&format!("  size_kb: {buffer_size_kb}\n"));
    text.push_str("  fill_policy: RING_BUFFER\n");
    text.push_str("}\n");
    if data_sources
        .iter()
        .any(|source| source.target_buffer == Some(PROCESS_METADATA_BUFFER))
    {
        text.push_str("buffers: {\n");
        text.push_str(&format!("  size_kb: {PROCESS_METADATA_BUFFER_SIZE_KB}\n"));
        text.push_str("  fill_policy: DISCARD\n");
        text.push_str("}\n");
    }
    text.push_str(&format!("duration_ms: {duration_ms}\n"));
    if let Some(flush) = flush_period_ms {
        text.push_str(&format!("flush_period_ms: {flush}\n"));
    }
    for source in data_sources {
        text.push_str("data_sources: {\n  config {\n");
        text.push_str(&format!("    name: \"{}\"\n", source.name));
        if let Some(target_buffer) = source.target_buffer {
            text.push_str(&format!("    target_buffer: {target_buffer}\n"));
        }
        for line in source.config.lines() {
            text.push_str("    ");
            text.push_str(line);
            text.push('\n');
        }
        text.push_str("  }\n}\n");
    }
    text
}

pub(super) fn push_direct_data_sources(
    data_sources: &mut Vec<DataSource>,
    probes: &BTreeSet<Probe>,
    target_package: Option<&str>,
) {
    let target = target_package.filter(|target| !target.trim().is_empty());
    if let Some(target) = target {
        if probes.contains(&Probe::NativeHeap) {
            data_sources.push(heap_profile_data_source(target));
        }
        if probes.contains(&Probe::JavaHeapDump) {
            data_sources.push(java_heap_dump_data_source(target));
        }
    }
    fn add_if(
        data_sources: &mut Vec<DataSource>,
        probes: &BTreeSet<Probe>,
        probe: Probe,
        name: &'static str,
        config: String,
    ) {
        if probes.contains(&probe) {
            data_sources.push(DataSource {
                name,
                config,
                target_buffer: None,
            });
        }
    }
    add_if(
        data_sources,
        probes,
        Probe::PowerRails,
        "android.power",
        "android_power_config {\n  battery_poll_ms: 1000\n  collect_power_rails: true\n  battery_counters: BATTERY_COUNTER_CAPACITY_PERCENT\n  battery_counters: BATTERY_COUNTER_CHARGE\n  battery_counters: BATTERY_COUNTER_CURRENT\n}".to_owned(),
    );
    add_if(
        data_sources,
        probes,
        Probe::GpuMemory,
        "android.gpu.memory",
        String::new(),
    );
    add_if(
        data_sources,
        probes,
        Probe::GpuRenderStages,
        "gpu.renderstages",
        String::new(),
    );
    add_if(
        data_sources,
        probes,
        Probe::AndroidLog,
        "android.log",
        String::new(),
    );
    add_if(
        data_sources,
        probes,
        Probe::FrameTimeline,
        "android.surfaceflinger.frametimeline",
        String::new(),
    );
    add_if(
        data_sources,
        probes,
        Probe::GameInterventions,
        "android.game_interventions",
        String::new(),
    );
    add_if(
        data_sources,
        probes,
        Probe::NetworkPackets,
        "android.network_packets",
        "network_packet_trace_config { poll_ms: 1000 }".to_owned(),
    );
    if probes.contains(&Probe::CallstackSampling) {
        data_sources.push(perf_sampling_data_source(target_package));
    }
    add_if(
        data_sources,
        probes,
        Probe::TrackEvents,
        "track_event",
        String::new(),
    );
}

pub(super) fn ftrace_data_source(
    events: &[String],
    atrace_categories: &[String],
    atrace_apps: &[String],
    advanced: bool,
) -> DataSource {
    let mut config = String::from("ftrace_config {\n");
    for event in events {
        config.push_str(&format!(
            "  ftrace_events: \"{}\"\n",
            escape_proto_string(event)
        ));
    }
    for category in atrace_categories {
        config.push_str(&format!(
            "  atrace_categories: \"{}\"\n",
            escape_proto_string(category)
        ));
    }
    for app in atrace_apps {
        config.push_str(&format!(
            "  atrace_apps: \"{}\"\n",
            escape_proto_string(app)
        ));
    }
    if advanced {
        config.push_str("  symbolize_ksyms: true\n  disable_generic_events: false\n");
    }
    config.push_str("}\n");
    DataSource {
        name: "linux.ftrace",
        config,
        target_buffer: None,
    }
}

pub(super) fn process_stats_data_source(poll_memory: bool) -> DataSource {
    let mut config = String::from("process_stats_config {\n");
    config.push_str("  scan_all_processes_on_start: true\n");
    config.push_str("  record_thread_names: true\n");
    if poll_memory {
        config.push_str("  proc_stats_poll_ms: 1000\n");
    }
    config.push_str("}\n");
    DataSource {
        name: "linux.process_stats",
        config,
        target_buffer: None,
    }
}

pub(super) fn system_stats_data_source(probes: &BTreeSet<Probe>) -> DataSource {
    let mut config = String::from("sys_stats_config {\n");
    if probes.contains(&Probe::CpuUsage) {
        config.push_str("  stat_period_ms: 1000\n");
    }
    if probes.contains(&Probe::CpuFrequency) {
        config.push_str("  cpufreq_period_ms: 250\n");
    }
    if probes.contains(&Probe::KernelMeminfo) {
        config.push_str("  meminfo_period_ms: 1000\n");
    }
    if probes.contains(&Probe::Vmstat) {
        config.push_str("  vmstat_period_ms: 1000\n");
    }
    config.push_str("}\n");
    DataSource {
        name: "linux.sys_stats",
        config,
        target_buffer: None,
    }
}

pub(super) fn heap_profile_data_source(target_package: &str) -> DataSource {
    DataSource {
        name: "android.heapprofd",
        config: format!(
            "heapprofd_config {{\n  sampling_interval_bytes: 4096\n  process_cmdline: \"{}\"\n}}\n",
            escape_proto_string(target_package)
        ),
        target_buffer: None,
    }
}

pub(super) fn java_heap_dump_data_source(target_package: &str) -> DataSource {
    DataSource {
        name: "android.java_hprof",
        config: format!(
            "java_hprof_config {{\n  process_cmdline: \"{}\"\n}}\n",
            escape_proto_string(target_package)
        ),
        target_buffer: None,
    }
}

pub(super) fn perf_sampling_data_source(target_package: Option<&str>) -> DataSource {
    let mut config = String::from("perf_event_config {\n");
    config.push_str("  timebase { frequency: 100 timestamp_clock: PERF_CLOCK_MONOTONIC }\n");
    config.push_str("  callstack_sampling {\n");
    if let Some(target) = target_package.filter(|target| !target.trim().is_empty()) {
        config.push_str(&format!(
            "    scope {{ target_cmdline: \"{}\" }}\n",
            escape_proto_string(target)
        ));
    }
    config.push_str("  }\n}\n");
    DataSource {
        name: "linux.perf",
        config,
        target_buffer: None,
    }
}

/// PerfettoConfigTextBuilder.ftraceEvents.
pub(super) fn ftrace_events(probe: Probe) -> &'static [&'static str] {
    use Probe::*;
    match probe {
        CpuScheduling => &[
            "sched/sched_switch",
            "power/suspend_resume",
            "sched/sched_blocked_reason",
            "sched/sched_wakeup",
            "sched/sched_wakeup_new",
            "sched/sched_waking",
            "sched/sched_process_exit",
            "sched/sched_process_free",
            "task/task_newtask",
            "task/task_rename",
        ],
        CpuFrequency => &[
            "power/cpu_frequency",
            "power/cpu_idle",
            "power/suspend_resume",
        ],
        Syscalls => &["raw_syscalls/sys_enter", "raw_syscalls/sys_exit"],
        FilesystemIo => &[
            "block/block_rq_issue",
            "block/block_rq_complete",
            "f2fs/f2fs_write_begin",
            "f2fs/f2fs_write_end",
            "ext4/ext4_sync_file_enter",
            "ext4/ext4_sync_file_exit",
        ],
        PageFaults => &[
            "exceptions/page_fault_user",
            "exceptions/page_fault_kernel",
            "filemap/mm_filemap_fault",
        ],
        ArtRuntime => &["ftrace/print"],
        HighFrequencyMemory => &[
            "mm_event/mm_event_record",
            "kmem/rss_stat",
            "ion/ion_stat",
            "dmabuf_heap/dma_heap_stat",
            "kmem/ion_heap_grow",
            "kmem/ion_heap_shrink",
        ],
        LowMemoryKiller => &["lowmemorykiller/lowmemory_kill", "oom/oom_score_adj_update"],
        Thermal => &[
            "thermal/thermal_temperature",
            "thermal/cdev_update",
            "thermal/thermal_power_cpu_limit",
            "power/cpu_frequency_limits",
        ],
        BoardVoltages => &[
            "regulator/regulator_set_voltage",
            "regulator/regulator_set_voltage_complete",
            "power/clock_enable",
            "power/clock_disable",
            "power/clock_set_rate",
            "power/suspend_resume",
        ],
        GpuFrequency => &["power/gpu_frequency"],
        GpuMemory => &["gpu_mem/gpu_mem_total"],
        GpuWorkPeriod => &["power/gpu_work_period"],
        MaliFenceEvents => &[
            "mali/mali_KCPU_FENCE_SIGNAL",
            "mali/mali_KCPU_FENCE_WAIT_END",
            "mali/mali_KCPU_FENCE_WAIT_START",
        ],
        Atrace => &["ftrace/print"],
        WifiNetwork => &[
            "cfg80211/*",
            "mac80211/*",
            "net/netif_receive_skb",
            "net/net_dev_xmit",
        ],
        ProcessThreadAssociation => &[
            "sched/sched_process_exit",
            "sched/sched_process_free",
            "task/task_newtask",
            "task/task_rename",
        ],
        _ => &[],
    }
}

/// PerfettoConfigTextBuilder.atraceCategories.
pub(super) fn atrace_categories(template: CaptureTemplate) -> &'static [&'static str] {
    match template {
        CaptureTemplate::SystemOverview => &[
            "am",
            "binder_driver",
            "dalvik",
            "database",
            "gfx",
            "view",
            "wm",
            "power",
        ],
        CaptureTemplate::AppPerformance => &[
            "am",
            "binder_driver",
            "dalvik",
            "database",
            "gfx",
            "view",
            "wm",
        ],
        CaptureTemplate::GfxPipeline => &["gfx", "view", "wm"],
        CaptureTemplate::InputLatency => &["input", "view", "wm"],
        CaptureTemplate::MemoryProfile => &["am", "dalvik"],
        CaptureTemplate::FullCapture | CaptureTemplate::Custom => &[],
    }
}

pub(super) fn is_target_package(target: &str) -> bool {
    target.split('.').all(|part| {
        part.as_bytes()
            .first()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    })
}

pub(super) fn custom_category_selection(
    live_editor: Option<&str>,
    saved_draft: &str,
) -> BTreeSet<String> {
    super::capture_config::preflight(live_editor.unwrap_or(saved_draft), None, None)
        .atrace_categories
        .into_iter()
        .collect()
}

pub(super) fn escape_proto_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

pub(super) fn dedup_preserving_order(values: &mut Vec<String>) {
    let mut seen = BTreeSet::new();
    values.retain(|value| seen.insert(value.clone()));
}

/// automaticCompletionDelayMillis: custom configs follow their own duration.
pub(super) fn automatic_completion_delay(config: &CaptureConfig) -> Option<Duration> {
    if config.template == CaptureTemplate::Custom {
        let text = config.custom_config_text.as_deref()?;
        super::capture_config::preflight(text, None, None)
            .duration_ms
            .map(Duration::from_millis)
    } else {
        Some(Duration::from_secs(u64::from(config.duration_seconds)))
    }
}

pub(super) fn parse_perfetto_data_source_names(output: &str) -> BTreeSet<String> {
    let Some(section) = output.split("DATA SOURCES REGISTERED:").nth(1) else {
        return BTreeSet::new();
    };
    let section = section.split("TRACING SESSIONS:").next().unwrap_or(section);
    section
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("NAME") && !line.starts_with("==="))
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect()
}

pub(super) fn parse_atrace_categories(output: &str) -> BTreeMap<String, String> {
    output
        .lines()
        .filter_map(|line| {
            let (name, description) = line.trim().split_once(" - ")?;
            let name = name.trim();
            if name.is_empty()
                || name.len() > 128
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
            {
                return None;
            }
            Some((name.to_owned(), description.chars().take(256).collect()))
        })
        .take(512)
        .collect()
}

/// First all-digit line of the supervisor launch receipt.
pub(super) fn parse_perfetto_pid(output: &str) -> Option<u32> {
    for line in output.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty()
            && trimmed.len() <= 10
            && trimmed.bytes().all(|byte| byte.is_ascii_digit())
            && let Ok(pid) = trimmed.parse::<u32>()
            && pid > 0
        {
            return Some(pid);
        }
    }
    None
}

pub(super) fn parse_shell_values(output: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(output)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(super) fn parse_build_properties(output: &[u8]) -> (u32, String) {
    let values = parse_shell_values(output);
    (
        values
            .first()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0),
        values
            .get(1)
            .cloned()
            .unwrap_or_else(|| "unknown".to_owned()),
    )
}

pub(super) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

pub(super) fn unique_id(prefix: &str) -> String {
    let sequence = CAPTURE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!(
        "{prefix}-{:x}-{:x}-{sequence:x}",
        unix_ms(),
        std::process::id()
    )
}

/// UTC timestamp for recording_since; no locale package service is added.
pub(in crate::trace) fn format_unix_ms(millis: u64) -> String {
    let seconds = millis / 1_000;
    let days = (seconds / 86_400) as i64;
    let seconds_of_day = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
}

/// Howard Hinnant's civil-from-days conversion.
pub(super) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

/// The shared title-bar target may fill the package field only while it is
/// untouched; an operator-entered value always wins.
pub(super) fn should_apply_shared_target(current: &str, applied: Option<&str>) -> bool {
    current.trim().is_empty() || applied == Some(current)
}

pub(super) fn preferred_device_serial(
    current: Option<&str>,
    devices: &[CaptureDevice],
) -> Option<String> {
    if let Some(current) = current
        && devices
            .iter()
            .any(|device| device.serial == current && device.online)
    {
        return Some(current.to_owned());
    }
    let online: Vec<&CaptureDevice> = devices.iter().filter(|device| device.online).collect();
    if online.len() == 1 {
        Some(online[0].serial.clone())
    } else {
        None
    }
}

pub(super) fn clamp_parse_u32(value: &str, fallback: u32, minimum: u32, maximum: u32) -> u32 {
    value
        .trim()
        .parse::<u32>()
        .map(|value| value.clamp(minimum, maximum))
        .unwrap_or(fallback)
}
