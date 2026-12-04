//! Single-process capture receipts. Channels overlap and must never be summed.
//! Only disjoint mappings contribute to accounting; missing metrics stay unknown.
use crate::diagnosis::DiagnosisProcess;
use aps_contracts::SourceDigest;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_ARTIFACT_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ROWS: usize = 65_536;
const MAX_ARTIFACTS: usize = 256;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryChannel {
    Java,
    Native,
    Bitmap,
    Graphics,
    Art,
    Threads,
    DirectBuffer,
    JniCpp,
    Sqlite,
    MediaCamera,
    WebView,
    MapsSmaps,
}
impl MemoryChannel {
    pub const ALL: [Self; 12] = [
        Self::Java,
        Self::Native,
        Self::Bitmap,
        Self::Graphics,
        Self::Art,
        Self::Threads,
        Self::DirectBuffer,
        Self::JniCpp,
        Self::Sqlite,
        Self::MediaCamera,
        Self::WebView,
        Self::MapsSmaps,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Java => "Java",
            Self::Native => "Native",
            Self::Bitmap => "Bitmap",
            Self::Graphics => "Graphics",
            Self::Art => "ART",
            Self::Threads => "Threads",
            Self::DirectBuffer => "DirectBuffer",
            Self::JniCpp => "JNI / C++",
            Self::Sqlite => "SQLite",
            Self::MediaCamera => "Media / Camera",
            Self::WebView => "WebView",
            Self::MapsSmaps => "Maps / smaps",
        }
    }
}
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureState {
    Captured,
    Partial,
    PermissionDenied,
    Unsupported,
    Unavailable,
    Failed,
    Cancelled,
    NotRequested,
}
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureInterval {
    /// Milliseconds relative to this capture's start, not wall-clock time.
    pub start_ms: u64,
    pub end_ms: u64,
}
impl CaptureInterval {
    fn validate(self) -> Result<(), String> {
        if self.start_ms > self.end_ms {
            return Err("Reversed capture interval".into());
        }
        Ok(())
    }
    fn contains(self, other: Self) -> bool {
        self.start_ms <= other.start_ms && self.end_ms >= other.end_ms
    }
}
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactReceipt {
    pub relative_path: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub source: MemoryChannel,
    pub interval: CaptureInterval,
}
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelCapture {
    pub channel: MemoryChannel,
    pub state: CaptureState,
    pub detail: Option<String>,
    pub artifacts: Vec<ArtifactReceipt>,
}
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessAccounting {
    pub virtual_kib: Option<u64>,
    pub rss_kib: Option<u64>,
    pub pss_kib: Option<u64>,
    pub private_kib: Option<u64>,
    pub shared_kib: Option<u64>,
}
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadMetadata {
    pub tid: u32,
    pub tgid: u32,
    pub name: String,
    pub state: String,
    /// Populated only from task/stat; never inferred from TID.
    pub start_ticks: Option<u64>,
    /// Legacy raw VmStk reported in task/status. This belongs to the shared
    /// process address space, not an independent thread stack; retained for archives.
    pub stack_virtual_kib: Option<u64>,
}
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ComprehensiveSession {
    pub schema_version: u32,
    pub id: String,
    pub process: DiagnosisProcess,
    pub interval: CaptureInterval,
    pub channels: Vec<ChannelCapture>,
    pub accounting: Option<ProcessAccounting>,
    pub threads: Vec<ThreadMetadata>,
    pub observations: Vec<String>,
}
impl ComprehensiveSession {
    pub fn new(
        id: String,
        process: DiagnosisProcess,
        interval: CaptureInterval,
    ) -> Result<Self, String> {
        let session = Self {
            schema_version: SCHEMA_VERSION,
            id,
            process,
            interval,
            channels: MemoryChannel::ALL
                .into_iter()
                .map(|channel| ChannelCapture {
                    channel,
                    state: CaptureState::NotRequested,
                    detail: None,
                    artifacts: Vec::new(),
                })
                .collect(),
            accounting: None,
            threads: Vec::new(),
            observations: Vec::new(),
        };
        session.validate()?;
        Ok(session)
    }
    pub fn verify_process(&self, observed: &DiagnosisProcess) -> Result<(), String> {
        self.process.identity()?;
        observed.identity()?;
        if self.process != *observed {
            return Err("Process identity changed (PID reuse, restart, or target switch)".into());
        }
        Ok(())
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION {
            return Err("Unsupported comprehensive schema".into());
        }
        if self.id.is_empty()
            || self.id.len() > 96
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err("Invalid comprehensive session ID".into());
        }
        self.process.identity()?;
        self.interval.validate()?;
        if self.channels.len() != MemoryChannel::ALL.len()
            || self.threads.len() > MAX_ROWS
            || self.observations.len() > MAX_ROWS
        {
            return Err("Invalid comprehensive collection size".into());
        }
        let mut channels = BTreeSet::new();
        let mut paths = BTreeSet::new();
        for capture in &self.channels {
            if !channels.insert(capture.channel) {
                return Err("Duplicate capture channel".into());
            }
            if let Some(detail) = &capture.detail {
                checked_text(detail, 4096)?;
            }
            if capture.state == CaptureState::Captured && capture.artifacts.is_empty() {
                return Err("Captured channel requires raw evidence".into());
            }
            if !matches!(
                capture.state,
                CaptureState::Captured | CaptureState::Partial
            ) && !capture.artifacts.is_empty()
            {
                return Err("Uncaptured channel cannot own evidence".into());
            }
            for receipt in &capture.artifacts {
                checked_relative(&receipt.relative_path)?;
                receipt.interval.validate()?;
                if !paths.insert(&receipt.relative_path)
                    || paths.len() > MAX_ARTIFACTS
                    || receipt.source != capture.channel
                    || !self.interval.contains(receipt.interval)
                    || receipt.size_bytes > MAX_ARTIFACT_BYTES
                    || SourceDigest::from_hex(&receipt.sha256)?.to_hex() != receipt.sha256
                {
                    return Err("Invalid raw artifact receipt".into());
                }
            }
        }
        let mut tids = BTreeSet::new();
        for thread in &self.threads {
            checked_text(&thread.name, 256)?;
            checked_text(&thread.state, 128)?;
            if thread.tid == 0
                || thread.tgid != self.process.pid
                || !tids.insert(thread.tid)
                || thread.start_ticks == Some(0)
            {
                return Err("Thread identity does not belong to capture process".into());
            }
        }
        for observation in &self.observations {
            checked_text(observation, 4096)?;
        }
        Ok(())
    }
    /// Receipts an existing raw artifact inside this session directory.
    /// `root` must already exist and be absolute. Paths must start with
    /// `artifacts/`; traversal, symlink components, and special files are rejected.
    /// The caller must check process identity before and after collection.
    pub fn add_artifact(
        &mut self,
        root: &Path,
        channel: MemoryChannel,
        relative_path: &str,
        interval: CaptureInterval,
    ) -> Result<ArtifactReceipt, String> {
        self.validate()?;
        interval.validate()?;
        if !self.interval.contains(interval) {
            return Err("Artifact lies outside session interval".into());
        }
        if self
            .channels
            .iter()
            .flat_map(|c| &c.artifacts)
            .any(|a| a.relative_path == relative_path)
            || self
                .channels
                .iter()
                .map(|c| c.artifacts.len())
                .sum::<usize>()
                >= MAX_ARTIFACTS
        {
            return Err("Duplicate or excessive artifact".into());
        }
        let path = artifact_path(root, relative_path)?;
        let metadata = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        let receipt = ArtifactReceipt {
            relative_path: relative_path.to_owned(),
            sha256: SourceDigest::hash_file(&path, MAX_ARTIFACT_BYTES)?.to_hex(),
            size_bytes: metadata.len(),
            source: channel,
            interval,
        };
        let capture = self
            .channels
            .iter_mut()
            .find(|c| c.channel == channel)
            .ok_or("Missing channel")?;
        capture.artifacts.push(receipt.clone());
        if capture.state != CaptureState::Partial {
            capture.state = CaptureState::Captured;
        }
        Ok(receipt)
    }
    /// Atomically exports beside already-written, verified artifacts.
    pub fn export(&self, root: &Path) -> Result<(), String> {
        self.validate()?;
        check_root(root)?;
        self.verify_artifacts(root)?;
        let dest = root.join("manifest.json");
        if let Ok(metadata) = fs::symlink_metadata(&dest) {
            if !metadata.is_file() {
                return Err("Manifest must be a regular file".into());
            }
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        aps_json::parse_slice(&bytes, manifest_limits()).map_err(|e| e.to_string())?;
        aps_platform::atomic_write(&dest, &bytes).map_err(|e| e.to_string())
    }
    pub fn load(root: &Path) -> Result<Self, String> {
        check_root(root)?;
        let path = root.join("manifest.json");
        if !fs::symlink_metadata(&path)
            .map_err(|e| e.to_string())?
            .is_file()
        {
            return Err("Manifest must be a regular file".into());
        }
        let value = aps_json::read(&path, manifest_limits()).map_err(|e| e.to_string())?;
        let session: Self = serde_json::from_value(value).map_err(|e| e.to_string())?;
        session.validate()?;
        session.verify_artifacts(root)?;
        Ok(session)
    }
    fn verify_artifacts(&self, root: &Path) -> Result<(), String> {
        for receipt in self.channels.iter().flat_map(|c| &c.artifacts) {
            let path = artifact_path(root, &receipt.relative_path)?;
            if fs::symlink_metadata(&path)
                .map_err(|e| e.to_string())?
                .len()
                != receipt.size_bytes
                || SourceDigest::hash_file(&path, MAX_ARTIFACT_BYTES)?.to_hex() != receipt.sha256
            {
                return Err(format!(
                    "Artifact integrity mismatch: {}",
                    receipt.relative_path
                ));
            }
        }
        Ok(())
    }
}
fn manifest_limits() -> aps_json::Limits {
    aps_json::Limits {
        max_bytes: 8 * 1024 * 1024,
        max_depth: 12,
        max_nodes: 600_000,
        max_string_bytes: 4096,
        max_collection_items: MAX_ROWS,
    }
}
fn checked_text(value: &str, max: usize) -> Result<(), String> {
    if value.is_empty() || value.len() > max || value.contains('\0') {
        return Err("Invalid bounded text".into());
    }
    Ok(())
}
fn checked_relative(value: &str) -> Result<(), String> {
    checked_text(value, 1024)?;
    if value.contains(['\\', ':'])
        || !value.starts_with("artifacts/")
        || value
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
        || !Path::new(value)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err("Artifact requires normalized relative artifacts/ path".into());
    }
    Ok(())
}
fn check_root(root: &Path) -> Result<(), String> {
    if !root.is_absolute()
        || !fs::symlink_metadata(root)
            .map_err(|e| e.to_string())?
            .is_dir()
    {
        return Err("Session root must be an absolute non-symlink directory".into());
    }
    Ok(())
}
fn artifact_path(root: &Path, relative: &str) -> Result<PathBuf, String> {
    check_root(root)?;
    checked_relative(relative)?;
    let mut path = root.to_path_buf();
    let parts: Vec<_> = Path::new(relative).components().collect();
    for (index, part) in parts.iter().enumerate() {
        path.push(part.as_os_str());
        let metadata = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if metadata.file_type().is_symlink()
            || (index + 1 == parts.len() && !metadata.is_file())
            || (index + 1 < parts.len() && !metadata.is_dir())
        {
            return Err("Artifact path contains symlink or non-regular entry".into());
        }
    }
    Ok(path)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryMapping {
    pub start: u64,
    pub end: u64,
    pub permissions: String,
    pub offset: u64,
    pub device: String,
    pub inode: u64,
    pub name: Option<String>,
    pub accounting: ProcessAccounting,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MappingParse {
    pub mappings: Vec<MemoryMapping>,
    pub accounting: ProcessAccounting,
    pub observations: Vec<String>,
}
pub fn parse_maps(text: &str) -> Result<MappingParse, String> {
    parse_mappings(text, false)
}
pub fn parse_smaps(text: &str) -> Result<MappingParse, String> {
    parse_mappings(text, true)
}
fn parse_mappings(text: &str, smaps: bool) -> Result<MappingParse, String> {
    if text.is_empty() || text.len() > 32 * 1024 * 1024 {
        return Err("Empty or oversized mapping input".into());
    }
    let mut mappings = Vec::new();
    let mut fields = BTreeMap::<String, u64>::new();
    let mut observations = Vec::new();
    for line in text.lines() {
        if line.len() > 4096 {
            return Err("Oversized mapping line".into());
        }
        if line.is_empty() {
            continue;
        }
        let first = line.split_whitespace().next().ok_or("Empty mapping line")?;
        if first.contains('-') {
            if smaps {
                finish_smaps(&mut mappings, &mut fields, &mut observations)?;
            }
            let mapping = parse_mapping_header(line)?;
            if mappings
                .last()
                .is_some_and(|prev: &MemoryMapping| prev.end > mapping.start)
            {
                return Err("Overlapping or unsorted mappings cannot be summed".into());
            }
            if mappings.len() >= MAX_ROWS {
                return Err("Too many mappings".into());
            }
            mappings.push(mapping);
        } else if smaps {
            if mappings.is_empty() {
                return Err("smaps metric without mapping header".into());
            }
            let (key, value) = line.split_once(':').ok_or("Malformed smaps field")?;
            if matches!(
                key,
                "Size"
                    | "Rss"
                    | "Pss"
                    | "Private_Clean"
                    | "Private_Dirty"
                    | "Shared_Clean"
                    | "Shared_Dirty"
            ) {
                let value = parse_kib(value)?;
                if fields.insert(key.to_owned(), value).is_some() {
                    return Err("Duplicate smaps metric".into());
                }
            }
        } else {
            return Err("Malformed maps header".into());
        }
    }
    if smaps {
        finish_smaps(&mut mappings, &mut fields, &mut observations)?;
    }
    if mappings.is_empty() {
        return Err("No mapping evidence".into());
    }
    let accounting = ProcessAccounting {
        virtual_kib: sum_metric(&mappings, |m| m.virtual_kib)?,
        rss_kib: sum_metric(&mappings, |m| m.rss_kib)?,
        pss_kib: sum_metric(&mappings, |m| m.pss_kib)?,
        private_kib: sum_metric(&mappings, |m| m.private_kib)?,
        shared_kib: sum_metric(&mappings, |m| m.shared_kib)?,
    };
    Ok(MappingParse {
        mappings,
        accounting,
        observations,
    })
}
fn parse_mapping_header(line: &str) -> Result<MemoryMapping, String> {
    let mut rest = line;
    let mut tokens = Vec::new();
    for _ in 0..5 {
        rest = rest.trim_start();
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        if end == 0 {
            return Err("Truncated maps header".into());
        }
        tokens.push(&rest[..end]);
        rest = &rest[end..];
    }
    let (start, end) = tokens[0].split_once('-').ok_or("Invalid map range")?;
    let start = u64::from_str_radix(start, 16).map_err(|_| "Invalid map start")?;
    let end = u64::from_str_radix(end, 16).map_err(|_| "Invalid map end")?;
    if end <= start || (end - start) % 1024 != 0 {
        return Err("Invalid or non-KiB map range".into());
    }
    let permissions = tokens[1].as_bytes();
    if permissions.len() != 4
        || !matches!(permissions[0], b'r' | b'-')
        || !matches!(permissions[1], b'w' | b'-')
        || !matches!(permissions[2], b'x' | b'-')
        || !matches!(permissions[3], b'p' | b's')
    {
        return Err("Invalid map permissions".into());
    }
    let (major, minor) = tokens[3].split_once(':').ok_or("Invalid map device")?;
    u64::from_str_radix(major, 16).map_err(|_| "Invalid map device")?;
    u64::from_str_radix(minor, 16).map_err(|_| "Invalid map device")?;
    Ok(MemoryMapping {
        start,
        end,
        permissions: tokens[1].to_owned(),
        offset: u64::from_str_radix(tokens[2], 16).map_err(|_| "Invalid map offset")?,
        device: tokens[3].to_owned(),
        inode: tokens[4].parse().map_err(|_| "Invalid map inode")?,
        name: if rest.trim().is_empty() {
            None
        } else {
            Some(rest.trim_start().to_owned())
        },
        accounting: ProcessAccounting {
            virtual_kib: Some((end - start) / 1024),
            ..Default::default()
        },
    })
}
fn parse_kib(value: &str) -> Result<u64, String> {
    let mut parts = value.split_whitespace();
    let number = parts.next().ok_or("Missing KiB value")?;
    if !number.bytes().all(|b| b.is_ascii_digit())
        || parts.next() != Some("kB")
        || parts.next().is_some()
    {
        return Err("Expected unsigned KiB metric with kB unit".into());
    }
    number.parse().map_err(|_| "KiB metric overflow".into())
}
fn finish_smaps(
    mappings: &mut [MemoryMapping],
    fields: &mut BTreeMap<String, u64>,
    observations: &mut Vec<String>,
) -> Result<(), String> {
    let Some(mapping) = mappings.last_mut() else {
        return Ok(());
    };
    if let Some(size) = fields.get("Size") {
        if Some(*size) != mapping.accounting.virtual_kib {
            return Err("smaps Size contradicts map range".into());
        }
    }
    let pair = |a: &str, b: &str| -> Result<Option<u64>, String> {
        match (fields.get(a), fields.get(b)) {
            (Some(a), Some(b)) => a
                .checked_add(*b)
                .map(Some)
                .ok_or_else(|| "smaps metric overflow".into()),
            _ => Ok(None),
        }
    };
    mapping.accounting.rss_kib = fields.get("Rss").copied();
    mapping.accounting.pss_kib = fields.get("Pss").copied();
    mapping.accounting.private_kib = pair("Private_Clean", "Private_Dirty")?;
    mapping.accounting.shared_kib = pair("Shared_Clean", "Shared_Dirty")?;
    if [
        "Size",
        "Rss",
        "Pss",
        "Private_Clean",
        "Private_Dirty",
        "Shared_Clean",
        "Shared_Dirty",
    ]
    .iter()
    .any(|key| !fields.contains_key(*key))
    {
        observations.push(format!(
            "Mapping {:x}-{:x} has incomplete smaps fields; missing metrics remain unknown",
            mapping.start, mapping.end
        ));
    }
    fields.clear();
    Ok(())
}
fn sum_metric(
    mappings: &[MemoryMapping],
    field: impl Fn(&ProcessAccounting) -> Option<u64>,
) -> Result<Option<u64>, String> {
    let mut sum = 0u64;
    let mut complete = true;
    for mapping in mappings {
        if let Some(value) = field(&mapping.accounting) {
            sum = sum
                .checked_add(value)
                .ok_or("Process accounting overflow")?;
        } else {
            complete = false;
        }
    }
    Ok(complete.then_some(sum))
}
pub fn parse_thread_status(text: &str) -> Result<ThreadMetadata, String> {
    if text.is_empty() || text.len() > 64 * 1024 {
        return Err("Empty or oversized thread status".into());
    }
    let mut fields = BTreeMap::new();
    for line in text.lines() {
        let (key, value) = line
            .split_once(':')
            .ok_or("Malformed thread status field")?;
        if matches!(key, "Name" | "State" | "Pid" | "Tgid" | "VmStk")
            && fields.insert(key, value.trim()).is_some()
        {
            return Err("Duplicate thread status field".into());
        }
    }
    let required = |key| {
        fields
            .get(key)
            .copied()
            .ok_or_else(|| format!("Missing thread field {key}"))
    };
    let tid = required("Pid")?
        .parse::<u32>()
        .map_err(|_| "Invalid thread ID")?;
    let tgid = required("Tgid")?
        .parse::<u32>()
        .map_err(|_| "Invalid thread group ID")?;
    let name = required("Name")?.to_owned();
    let state = required("State")?.to_owned();
    checked_text(&name, 256)?;
    checked_text(&state, 128)?;
    if tid == 0 || tgid == 0 {
        return Err("Invalid zero thread identity".into());
    }
    Ok(ThreadMetadata {
        tid,
        tgid,
        name,
        state,
        start_ticks: None,
        stack_virtual_kib: fields.get("VmStk").map(|v| parse_kib(v)).transpose()?,
    })
}
/// Attaches field 22 of task/stat, checking that it belongs to the same TID.
pub fn attach_thread_stat(thread: &mut ThreadMetadata, text: &str) -> Result<(), String> {
    if text.len() > 64 * 1024 {
        return Err("Oversized thread stat".into());
    }
    let open = text.find('(').ok_or("Missing thread stat comm")?;
    let close = text.rfind(')').ok_or("Truncated thread stat comm")?;
    if close <= open
        || text[..open]
            .trim()
            .parse::<u32>()
            .map_err(|_| "Invalid stat TID")?
            != thread.tid
    {
        return Err("Thread stat identity mismatch".into());
    }
    let fields: Vec<_> = text[close + 1..].split_whitespace().collect();
    let ticks = fields
        .get(19)
        .ok_or("Truncated thread stat start time")?
        .parse::<u64>()
        .map_err(|_| "Invalid thread start time")?;
    if ticks == 0 {
        return Err("Missing observed thread start time".into());
    }
    if thread.start_ticks.is_some_and(|old| old != ticks) {
        return Err("Thread ID reused during capture".into());
    }
    thread.start_ticks = Some(ticks);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    const MAP: &str = "1000-3000 rw-p 00000000 00:00 0 [anon:space in name]\n";
    const METRICS: &str = "Size: 8 kB\nRss: 6 kB\nPss: 4 kB\nPrivate_Clean: 1 kB\nPrivate_Dirty: 2 kB\nShared_Clean: 2 kB\nShared_Dirty: 1 kB\n";
    const STATUS: &str =
        "Name:\tworker\nState:\tS (sleeping)\nTgid:\t42\nPid:\t43\nVmStk:\t132 kB\n";
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "aps-comprehensive-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            fs::create_dir(path.join("artifacts")).unwrap();
            Self(path)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn session() -> ComprehensiveSession {
        ComprehensiveSession::new(
            "capture-1".into(),
            DiagnosisProcess {
                serial: "device-1".into(),
                pid: 42,
                process_name: "com.example.app".into(),
                package_name: "com.example.app".into(),
                boot_id: "boot-1".into(),
                start_ticks: 100,
            },
            CaptureInterval {
                start_ms: 0,
                end_ms: 100,
            },
        )
        .unwrap()
    }
    #[test]
    fn all_channels_are_explicit_and_unknown_is_not_zero() {
        let session = session();
        assert_eq!(session.channels.len(), 12);
        assert!(
            session
                .channels
                .iter()
                .all(|c| c.state == CaptureState::NotRequested)
        );
        assert_eq!(session.accounting, None);
        let parsed = parse_maps(MAP).unwrap();
        assert_eq!(parsed.accounting.virtual_kib, Some(8));
        assert_eq!(parsed.accounting.rss_kib, None);
        assert_eq!(
            parsed.mappings[0].name.as_deref(),
            Some("[anon:space in name]")
        );
    }
    #[test]
    fn smaps_accounts_disjoint_regions_without_cross_channel_sums() {
        let text = format!("{MAP}{METRICS}3000-5000 r--s 00000000 00:00 0\n{METRICS}");
        let parsed = parse_smaps(&text).unwrap();
        assert_eq!(
            parsed.accounting,
            ProcessAccounting {
                virtual_kib: Some(16),
                rss_kib: Some(12),
                pss_kib: Some(8),
                private_kib: Some(6),
                shared_kib: Some(6),
            }
        );
        assert!(parsed.observations.is_empty());
        assert!(parse_maps(&format!("{MAP}{MAP}")).is_err());
    }
    #[test]
    fn truncated_smaps_retains_unknown_fields_and_observation() {
        let parsed = parse_smaps(&format!("{MAP}Rss: 0 kB\n")).unwrap();
        assert_eq!(parsed.accounting.rss_kib, Some(0));
        assert_eq!(parsed.accounting.pss_kib, None);
        assert_eq!(parsed.accounting.private_kib, None);
        assert_eq!(parsed.observations.len(), 1);
        assert!(parse_smaps(&format!("{MAP}Rss: 1")).is_err());
    }
    #[test]
    fn malformed_and_overflow_mapping_fields_are_rejected() {
        for text in [
            "",
            "1000-2000 rw-p",
            "2000-1000 rw-p 0 00:00 0",
            "1000-2000 rw-q 0 00:00 0",
            "1000-2000 rw-p 0 00:00 18446744073709551616",
            "10000000000000000-2000 rw-p 0 00:00 0",
        ] {
            assert!(parse_maps(text).is_err(), "{text}");
        }
        for metric in [
            "Rss: -1 kB",
            "Rss: 18446744073709551616 kB",
            "Pss: 2 MB",
            "Size: 9 kB",
            "Rss: 1 kB\nRss: 1 kB",
            "Private_Clean: 18446744073709551615 kB\nPrivate_Dirty: 1 kB",
        ] {
            assert!(parse_smaps(&format!("{MAP}{metric}")).is_err(), "{metric}");
        }
    }
    #[test]
    fn thread_status_and_stat_preserve_strong_identity() {
        let mut thread = parse_thread_status(STATUS).unwrap();
        assert_eq!(thread.tid, 43);
        assert_eq!(thread.stack_virtual_kib, Some(132));
        assert_eq!(thread.start_ticks, None);
        let stat = format!("43 (name with ) parens) S {} 900", vec!["0"; 18].join(" "));
        attach_thread_stat(&mut thread, &stat).unwrap();
        assert_eq!(thread.start_ticks, Some(900));
        assert!(attach_thread_stat(&mut thread, &stat.replace("900", "901")).is_err());
        assert!(attach_thread_stat(&mut thread, "43 (worker) S 1").is_err());
        assert!(attach_thread_stat(&mut thread, &stat.replacen("43", "44", 1)).is_err());
        let mut session = session();
        session.threads.push(thread);
        session.validate().unwrap();
        session.threads[0].tgid = 99;
        assert!(session.validate().is_err());
    }
    #[test]
    fn malformed_thread_status_is_rejected_without_synthesizing_values() {
        for text in [
            "",
            "Name: worker\n",
            "Pid: 0\nTgid: 42\nName: n\nState: S",
            "Pid: 4294967296\nTgid: 42\nName: n\nState: S",
        ] {
            assert!(parse_thread_status(text).is_err());
        }
        assert!(parse_thread_status(&format!("{STATUS}Pid: 44\n")).is_err());
        assert!(parse_thread_status(&STATUS.replace("132 kB", "132")).is_err());
        assert!(parse_thread_status(&format!("{STATUS}truncated")).is_err());
        let no_stack = STATUS
            .lines()
            .filter(|line| !line.starts_with("VmStk:"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            parse_thread_status(&no_stack).unwrap().stack_virtual_kib,
            None
        );
    }
    #[test]
    fn process_restart_boot_and_target_changes_are_rejected() {
        let session = session();
        session.verify_process(&session.process).unwrap();
        let mut process = session.process.clone();
        process.start_ticks += 1;
        assert!(session.verify_process(&process).is_err());
        process = session.process.clone();
        process.boot_id = "boot-2".into();
        assert!(session.verify_process(&process).is_err());
        process = session.process.clone();
        process.serial = "other".into();
        assert!(session.verify_process(&process).is_err());
        process = session.process.clone();
        process.start_ticks = 0;
        assert!(session.verify_process(&process).is_err());
    }
    #[test]
    fn successful_artifact_does_not_erase_partial_coverage() {
        let temp = Temp::new();
        let mut session = session();
        session
            .channels
            .iter_mut()
            .find(|row| row.channel == MemoryChannel::MapsSmaps)
            .unwrap()
            .state = CaptureState::Partial;
        fs::write(temp.0.join("artifacts/maps.txt"), MAP).unwrap();
        session
            .add_artifact(
                &temp.0,
                MemoryChannel::MapsSmaps,
                "artifacts/maps.txt",
                session.interval,
            )
            .unwrap();
        assert_eq!(
            session
                .channels
                .iter()
                .find(|row| row.channel == MemoryChannel::MapsSmaps)
                .unwrap()
                .state,
            CaptureState::Partial
        );
    }

    #[test]
    fn export_load_verifies_raw_artifact_hash_and_length() {
        let temp = Temp::new();
        fs::write(temp.0.join("artifacts/maps.txt"), MAP).unwrap();
        let mut session = session();
        session
            .add_artifact(
                &temp.0,
                MemoryChannel::MapsSmaps,
                "artifacts/maps.txt",
                session.interval,
            )
            .unwrap();
        session.export(&temp.0).unwrap();
        assert_eq!(ComprehensiveSession::load(&temp.0).unwrap(), session);
        fs::write(
            temp.0.join("artifacts/maps.txt"),
            MAP.replace("1000", "2000"),
        )
        .unwrap();
        assert!(ComprehensiveSession::load(&temp.0).is_err());
        fs::write(temp.0.join("artifacts/maps.txt"), "short").unwrap();
        assert!(ComprehensiveSession::load(&temp.0).is_err());
    }
    #[test]
    fn paths_schema_and_channel_evidence_are_validated() {
        for path in [
            "../escape",
            "/tmp/escape",
            "artifacts/../escape",
            "artifacts/./maps",
            "artifacts//maps",
            "artifacts/",
            "artifacts\\maps",
            "artifacts/c:maps",
            "manifest.json",
        ] {
            assert!(checked_relative(path).is_err(), "{path}");
        }
        let temp = Temp::new();
        let mut session = session();
        session.schema_version += 1;
        assert!(session.export(&temp.0).is_err());
        session.schema_version = SCHEMA_VERSION;
        session.channels[0].state = CaptureState::Captured;
        assert!(session.validate().is_err());
        session.channels[0].state = CaptureState::NotRequested;
        fs::write(temp.0.join("artifacts/raw"), "raw").unwrap();
        session
            .add_artifact(
                &temp.0,
                MemoryChannel::Java,
                "artifacts/raw",
                session.interval,
            )
            .unwrap();
        session.export(&temp.0).unwrap();
        let path = temp.0.join("manifest.json");
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replace("artifacts/raw", "artifacts/../raw")).unwrap();
        assert!(ComprehensiveSession::load(&temp.0).is_err());
    }
    #[cfg(unix)]
    #[test]
    fn symlink_artifacts_directories_and_manifest_are_rejected() {
        use std::os::unix::fs::symlink;
        let temp = Temp::new();
        fs::write(temp.0.join("raw"), "raw").unwrap();
        symlink(temp.0.join("raw"), temp.0.join("artifacts/link")).unwrap();
        let mut session = session();
        assert!(
            session
                .add_artifact(
                    &temp.0,
                    MemoryChannel::Java,
                    "artifacts/link",
                    session.interval
                )
                .is_err()
        );
        symlink(&temp.0, temp.0.join("artifacts/dir")).unwrap();
        assert!(
            session
                .add_artifact(
                    &temp.0,
                    MemoryChannel::Java,
                    "artifacts/dir/raw",
                    session.interval
                )
                .is_err()
        );
        symlink(temp.0.join("raw"), temp.0.join("manifest.json")).unwrap();
        assert!(session.export(&temp.0).is_err());
        assert!(ComprehensiveSession::load(&temp.0).is_err());
    }
}
