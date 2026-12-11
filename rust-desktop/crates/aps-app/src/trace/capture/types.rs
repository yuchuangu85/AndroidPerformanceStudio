use super::*;

// ---------------------------------------------------------------------------
// Capture model: templates, probe groups, probes (PerfettoCaptureConfig.kt).
// ---------------------------------------------------------------------------

/// Preset trace templates, mirroring PerfettoTraceTemplate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::trace) enum CaptureTemplate {
    #[default]
    SystemOverview,
    AppPerformance,
    GfxPipeline,
    InputLatency,
    MemoryProfile,
    FullCapture,
    Custom,
}

impl CaptureTemplate {
    pub(in crate::trace) const ALL: [Self; 7] = [
        Self::SystemOverview,
        Self::AppPerformance,
        Self::GfxPipeline,
        Self::InputLatency,
        Self::MemoryProfile,
        Self::FullCapture,
        Self::Custom,
    ];

    pub(in crate::trace) fn requires_process_identity(self) -> bool {
        matches!(self, Self::GfxPipeline | Self::InputLatency)
    }

    pub(in crate::trace) fn label(self) -> TextKey {
        match self {
            Self::SystemOverview => TextKey::SystemOverview,
            Self::AppPerformance => TextKey::AppPerformance,
            Self::GfxPipeline => TextKey::GraphicsPipeline,
            Self::InputLatency => TextKey::InputLatency,
            Self::MemoryProfile => TextKey::MemoryProfile,
            Self::FullCapture => TextKey::FullCapture,
            Self::Custom => TextKey::Custom,
        }
    }

    pub(in crate::trace) fn description(self) -> TextKey {
        match self {
            Self::SystemOverview => TextKey::SystemOverviewDescription,
            Self::AppPerformance => TextKey::AppPerformanceDescription,
            Self::GfxPipeline => TextKey::GraphicsPipelineDescription,
            Self::InputLatency => TextKey::InputLatencyDescription,
            Self::MemoryProfile => TextKey::MemoryProfileDescription,
            Self::FullCapture => TextKey::FullCaptureDescription,
            Self::Custom => TextKey::CustomDescription,
        }
    }

    /// Preset probes before device/target filtering; Custom starts empty.
    pub(in crate::trace) fn default_probes(self) -> BTreeSet<Probe> {
        use Probe::*;
        match self {
            Self::SystemOverview => [
                CpuUsage,
                CpuScheduling,
                CpuFrequency,
                KernelMeminfo,
                Vmstat,
                ProcessStats,
                FilesystemIo,
                PageFaults,
                ArtRuntime,
                Thermal,
                Atrace,
                FrameTimeline,
            ]
            .into_iter()
            .collect(),
            Self::AppPerformance => [
                CpuUsage,
                CpuScheduling,
                ProcessStats,
                FilesystemIo,
                PageFaults,
                ArtRuntime,
                Atrace,
                FrameTimeline,
            ]
            .into_iter()
            .collect(),
            // Keep process/UID metadata for the system-wide scheduling tracks
            // without enabling the ProcessStats probe's periodic memory polling.
            Self::GfxPipeline => [
                CpuScheduling,
                CpuFrequency,
                GpuFrequency,
                Atrace,
                FrameTimeline,
                ProcessThreadAssociation,
            ]
            .into_iter()
            .collect(),
            Self::InputLatency => [CpuScheduling, Atrace, ProcessThreadAssociation]
                .into_iter()
                .collect(),
            Self::MemoryProfile => [
                CpuScheduling,
                FilesystemIo,
                NativeHeap,
                KernelMeminfo,
                Vmstat,
                HighFrequencyMemory,
                LowMemoryKiller,
                ProcessStats,
                PageFaults,
                ArtRuntime,
                Atrace,
            ]
            .into_iter()
            .collect(),
            Self::FullCapture => Probe::ALL.into_iter().collect(),
            Self::Custom => BTreeSet::new(),
        }
    }
}

/// Compose displays these raw group names; they are intentionally not localized.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::trace) enum ProbeGroup {
    Cpu,
    Io,
    Runtime,
    Memory,
    Power,
    Gpu,
    Android,
    Network,
    StackSampling,
    PerfettoSdk,
    Advanced,
}

impl ProbeGroup {
    pub(in crate::trace) const ALL: [Self; 11] = [
        Self::Cpu,
        Self::Io,
        Self::Runtime,
        Self::Memory,
        Self::Power,
        Self::Gpu,
        Self::Android,
        Self::Network,
        Self::StackSampling,
        Self::PerfettoSdk,
        Self::Advanced,
    ];

    pub(in crate::trace) fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Io => "I/O",
            Self::Runtime => "ART Runtime",
            Self::Memory => "Memory",
            Self::Power => "Power",
            Self::Gpu => "GPU",
            Self::Android => "Android apps & services",
            Self::Network => "Network",
            Self::StackSampling => "Stack sampling",
            Self::PerfettoSdk => "Perfetto SDK",
            Self::Advanced => "Advanced",
        }
    }
}

/// Android-relevant probes exposed by Perfetto's record page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::trace) enum Probe {
    CpuUsage,
    CpuScheduling,
    CpuFrequency,
    Syscalls,
    FilesystemIo,
    PageFaults,
    ArtRuntime,
    NativeHeap,
    JavaHeapDump,
    KernelMeminfo,
    Vmstat,
    HighFrequencyMemory,
    LowMemoryKiller,
    ProcessStats,
    PowerRails,
    BoardVoltages,
    Thermal,
    GpuFrequency,
    GpuMemory,
    GpuWorkPeriod,
    GpuRenderStages,
    MaliFenceEvents,
    Atrace,
    AndroidLog,
    FrameTimeline,
    GameInterventions,
    NetworkPackets,
    WifiNetwork,
    CallstackSampling,
    TrackEvents,
    AdvancedFtrace,
    ProcessThreadAssociation,
}

impl Probe {
    pub(in crate::trace) const ALL: [Self; 32] = [
        Self::CpuUsage,
        Self::CpuScheduling,
        Self::CpuFrequency,
        Self::Syscalls,
        Self::FilesystemIo,
        Self::PageFaults,
        Self::ArtRuntime,
        Self::NativeHeap,
        Self::JavaHeapDump,
        Self::KernelMeminfo,
        Self::Vmstat,
        Self::HighFrequencyMemory,
        Self::LowMemoryKiller,
        Self::ProcessStats,
        Self::PowerRails,
        Self::BoardVoltages,
        Self::Thermal,
        Self::GpuFrequency,
        Self::GpuMemory,
        Self::GpuWorkPeriod,
        Self::GpuRenderStages,
        Self::MaliFenceEvents,
        Self::Atrace,
        Self::AndroidLog,
        Self::FrameTimeline,
        Self::GameInterventions,
        Self::NetworkPackets,
        Self::WifiNetwork,
        Self::CallstackSampling,
        Self::TrackEvents,
        Self::AdvancedFtrace,
        Self::ProcessThreadAssociation,
    ];

    pub(in crate::trace) fn group(self) -> ProbeGroup {
        use Probe::*;
        match self {
            CpuUsage | CpuScheduling | CpuFrequency | Syscalls => ProbeGroup::Cpu,
            FilesystemIo | PageFaults => ProbeGroup::Io,
            ArtRuntime => ProbeGroup::Runtime,
            NativeHeap | JavaHeapDump | KernelMeminfo | Vmstat | HighFrequencyMemory
            | LowMemoryKiller | ProcessStats => ProbeGroup::Memory,
            PowerRails | BoardVoltages | Thermal => ProbeGroup::Power,
            GpuFrequency | GpuMemory | GpuWorkPeriod | GpuRenderStages | MaliFenceEvents => {
                ProbeGroup::Gpu
            }
            Atrace | AndroidLog | FrameTimeline | GameInterventions | NetworkPackets => {
                ProbeGroup::Android
            }
            WifiNetwork => ProbeGroup::Network,
            CallstackSampling => ProbeGroup::StackSampling,
            TrackEvents => ProbeGroup::PerfettoSdk,
            AdvancedFtrace | ProcessThreadAssociation => ProbeGroup::Advanced,
        }
    }

    /// Raw Compose display names (PerfettoProbe.displayName), not localized.
    pub(in crate::trace) fn label(self) -> &'static str {
        use Probe::*;
        match self {
            CpuUsage => "Coarse CPU usage",
            CpuScheduling => "Scheduling details",
            CpuFrequency => "CPU frequency and idle states",
            Syscalls => "Syscalls",
            FilesystemIo => "Filesystem and block I/O",
            PageFaults => "Page faults",
            ArtRuntime => "ART GC, JIT and class loading",
            NativeHeap => "Native heap profiling",
            JavaHeapDump => "Java heap dumps",
            KernelMeminfo => "Kernel meminfo",
            Vmstat => "Virtual memory stats",
            HighFrequencyMemory => "High-frequency memory events",
            LowMemoryKiller => "Low memory killer",
            ProcessStats => "Process stats",
            PowerRails => "Battery drain & power rails",
            BoardVoltages => "Board voltages & frequencies",
            Thermal => "Thermal and throttling signals",
            GpuFrequency => "GPU frequency",
            GpuMemory => "GPU memory",
            GpuWorkPeriod => "GPU work period",
            GpuRenderStages => "GPU render stages",
            MaliFenceEvents => "Mali fence events",
            Atrace => "Atrace userspace annotations",
            AndroidLog => "Event log (logcat)",
            FrameTimeline => "Frame timeline",
            GameInterventions => "Game intervention list",
            NetworkPackets => "Network packet tracing",
            WifiNetwork => "Wi-Fi and network events",
            CallstackSampling => "Callstack sampling",
            TrackEvents => "Track events",
            AdvancedFtrace => "Kernel tracing (ftrace)",
            ProcessThreadAssociation => "Process and thread association",
        }
    }

    pub(in crate::trace) fn minimum_android_sdk(self) -> u32 {
        use Probe::*;
        match self {
            NativeHeap => 29,
            JavaHeapDump => 30,
            GpuMemory => 31,
            FrameTimeline => 31,
            GpuWorkPeriod => 34,
            GameInterventions => 33,
            NetworkPackets => 34,
            _ => 0,
        }
    }

    pub(in crate::trace) fn required_data_source(self) -> Option<&'static str> {
        use Probe::*;
        match self {
            CpuUsage | CpuFrequency | KernelMeminfo | Vmstat => Some("linux.sys_stats"),
            CpuScheduling | Syscalls | FilesystemIo | PageFaults | ArtRuntime
            | HighFrequencyMemory | LowMemoryKiller | BoardVoltages | Thermal | GpuFrequency
            | GpuWorkPeriod | MaliFenceEvents | Atrace | WifiNetwork | AdvancedFtrace => {
                Some("linux.ftrace")
            }
            NativeHeap => Some("android.heapprofd"),
            JavaHeapDump => Some("android.java_hprof"),
            ProcessStats | ProcessThreadAssociation => Some("linux.process_stats"),
            PowerRails => Some("android.power"),
            GpuMemory => Some("android.gpu.memory"),
            GpuRenderStages => Some("gpu.renderstages"),
            AndroidLog => Some("android.log"),
            FrameTimeline => Some("android.surfaceflinger.frametimeline"),
            GameInterventions => Some("android.game_interventions"),
            NetworkPackets => Some("android.network_packets"),
            CallstackSampling => Some("linux.perf"),
            TrackEvents => Some("track_event"),
        }
    }

    pub(in crate::trace) fn requires_target_package(self) -> bool {
        matches!(self, Self::NativeHeap | Self::JavaHeapDump)
    }
}

/// PerfettoDeviceCapabilities: one observed device, not a durable claim.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::trace) struct DeviceCapabilities {
    pub(in crate::trace) android_sdk: u32,
    pub(in crate::trace) build_type: String,
    pub(in crate::trace) data_source_names: BTreeSet<String>,
    pub(in crate::trace) query_error: Option<String>,
    pub(in crate::trace) atrace_categories: BTreeMap<String, String>,
    pub(in crate::trace) category_query_error: Option<String>,
}

/// Why a probe cannot be enabled for the observed device or config.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::trace) enum ProbeBlocker {
    AndroidSdk(u32),
    DebugBuild,
    DataSource(&'static str),
    TargetPackage,
}

impl ProbeBlocker {
    pub(in crate::trace) fn message(self, language: Language) -> String {
        match self {
            Self::AndroidSdk(sdk) => {
                language.format(TextKey::ProbeRequiresAndroid, &[("value1", &sdk)])
            }
            Self::DebugBuild => language.text(TextKey::ProbeRequiresDebugBuild).to_owned(),
            Self::DataSource(name) => {
                language.format(TextKey::ProbeDataSourceUnavailable, &[("value1", &name)])
            }
            Self::TargetPackage => language
                .text(TextKey::ProbeRequiresTargetPackage)
                .to_owned(),
        }
    }
}

impl DeviceCapabilities {
    /// Mirrors PerfettoDeviceCapabilities.unsupportedReason.
    pub(in crate::trace) fn probe_blocker(&self, probe: Probe) -> Option<ProbeBlocker> {
        let source = probe.required_data_source();
        let source_unavailable = self.query_error.is_none()
            && !self.data_source_names.is_empty()
            && source.is_some_and(|source| !self.data_source_names.contains(source));
        let unsupported_build = probe == Probe::Syscalls
            && !self.build_type.is_empty()
            && self.build_type != "unknown"
            && self.build_type != "userdebug"
            && self.build_type != "eng";
        if self.android_sdk > 0 && self.android_sdk < probe.minimum_android_sdk() {
            Some(ProbeBlocker::AndroidSdk(probe.minimum_android_sdk()))
        } else if unsupported_build {
            Some(ProbeBlocker::DebugBuild)
        } else if source_unavailable {
            Some(ProbeBlocker::DataSource(source.unwrap_or_default()))
        } else {
            None
        }
    }
}

/// PerfettoCaptureConfig: exactly one explicit capture request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::trace) struct CaptureConfig {
    pub(in crate::trace) template: CaptureTemplate,
    pub(in crate::trace) target_package: Option<String>,
    pub(in crate::trace) duration_seconds: u32,
    pub(in crate::trace) buffer_size_kb: u32,
    pub(in crate::trace) additional_categories: Vec<String>,
    pub(in crate::trace) custom_config_text: Option<String>,
    pub(in crate::trace) enabled_probes: Option<BTreeSet<Probe>>,
    pub(in crate::trace) atrace_category_selection: Option<BTreeSet<String>>,
}

impl CaptureConfig {
    pub(in crate::trace) fn new(template: CaptureTemplate) -> Self {
        Self {
            template,
            target_package: None,
            duration_seconds: 10,
            buffer_size_kb: 32_768,
            additional_categories: Vec::new(),
            custom_config_text: None,
            // FullCapture needs an observed capability snapshot before opting in.
            enabled_probes: (template == CaptureTemplate::FullCapture).then(BTreeSet::new),
            atrace_category_selection: (template == CaptureTemplate::FullCapture)
                .then(BTreeSet::new),
        }
    }

    /// Compose's require guards, surfaced as a recoverable error.
    pub(in crate::trace) fn validate(&self) -> Result<(), String> {
        if !(1..=600).contains(&self.duration_seconds) {
            return Err("Capture duration must be between 1 and 600 seconds".to_owned());
        }
        if !(1_024..=1_048_576).contains(&self.buffer_size_kb) {
            return Err("Capture buffer must be between 1 and 1024 MB".to_owned());
        }
        if self.template == CaptureTemplate::FullCapture
            && self
                .target_package
                .as_deref()
                .is_some_and(|target| !is_target_package(target))
        {
            return Err("Full capture requires a real target package or no target".to_owned());
        }
        if self.template == CaptureTemplate::Custom
            && self
                .custom_config_text
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
        {
            return Err("Custom capture requires a TraceConfig text protobuf".to_owned());
        }
        Ok(())
    }
}

/// One capture session's observable state (PerfettoCaptureState).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::trace) enum CaptureState {
    Idle,
    Preparing {
        stop_requested: bool,
    },
    Recording {
        started_unix_ms: u64,
    },
    Pulling,
    Completed {
        trace_path: PathBuf,
        size_bytes: u64,
    },
    Failed(String),
}

impl CaptureState {
    pub(in crate::trace) fn shows_stop_button(&self) -> bool {
        matches!(self, Self::Preparing { .. } | Self::Recording { .. })
    }

    pub(in crate::trace) fn stop_requested(&self) -> bool {
        matches!(
            self,
            Self::Preparing {
                stop_requested: true
            }
        )
    }

    /// Keep the launch alive until it returns its owned handle, then stop/save.
    pub(super) fn request_startup_stop(&mut self) -> bool {
        if let Self::Preparing { stop_requested } = self {
            *stop_requested = true;
            true
        } else {
            false
        }
    }

    pub(in crate::trace) fn in_progress(&self) -> bool {
        matches!(
            self,
            Self::Preparing { .. } | Self::Recording { .. } | Self::Pulling
        )
    }
}

/// The bounded evidence published after one successful capture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::trace) struct CaptureOutput {
    pub(in crate::trace) session_id: String,
    pub(in crate::trace) artifact_id: String,
    pub(in crate::trace) display_name: String,
    pub(in crate::trace) trace_path: PathBuf,
    pub(in crate::trace) duration_nanos: u64,
    pub(in crate::trace) captured_unix_ms: u64,
    pub(in crate::trace) device_model: String,
    pub(in crate::trace) android_sdk: u32,
    pub(in crate::trace) trace_size_bytes: u64,
    pub(in crate::trace) completeness_label: String,
    pub(in crate::trace) limitations: Vec<String>,
    pub(in crate::trace) warnings: Vec<String>,
    pub(in crate::trace) config_summary: Option<String>,
    pub(in crate::trace) integrity: CaptureIntegritySummary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::trace) struct CaptureIntegritySummary {
    pub(in crate::trace) status: String,
    pub(in crate::trace) messages: Vec<String>,
    pub(in crate::trace) report_path: Option<PathBuf>,
}

/// One target row from adb devices -l; offline rows stay visible but not selectable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::trace) struct CaptureDevice {
    pub serial: String,
    pub display_name: String,
    pub online: bool,
}
