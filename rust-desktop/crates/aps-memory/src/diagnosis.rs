//! Persistent receipts for one strongly identified process instance. A receipt
//! records observations; it does not prove a leak or authorize source access.

use aps_contracts::{
    DeviceTargetId, ProcessIdentity, ProcessStartIdentity, SourceDigest, SourceDigestBuilder,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const SCHEMA_VERSION: u32 = 1;
pub const MAX_SESSION_MS: u64 = 10 * 60 * 1_000;
const MAX_RAW_BYTES: usize = 64 * 1024 * 1024;
const MAX_SAMPLE_BYTES: usize = 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 160 * 1024 * 1024;
const MAX_SAMPLES: usize = 1_200;
const MAX_HEAPS: usize = 12;
pub const MAX_HOLDING_FIELDS: usize = 200;
const MAX_HOLDING_COMPARISON_ROWS: usize = 100;
const MAX_SESSIONS: usize = 500;
const MAX_ROUNDS: usize = 32;
static SAVE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosisStage {
    Baseline,
    Reproduce,
    Cooldown,
}
impl DiagnosisStage {
    fn next(self) -> Option<Self> {
        match self {
            Self::Baseline => Some(Self::Reproduce),
            Self::Reproduce => Some(Self::Cooldown),
            Self::Cooldown => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosisState {
    Recording,
    Completed,
    Partial,
    Cancelled,
    Interrupted,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosisProcess {
    pub serial: String,
    pub pid: u32,
    pub process_name: String,
    pub package_name: String,
    pub boot_id: String,
    pub start_ticks: u64,
}

/// A link to a frozen live recording, not samples in this diagnosis clock.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosisOrigin {
    pub recording_id: String,
    pub recording_digest: String,
    pub target_index: usize,
    pub source_start_ms: u64,
    pub source_end_ms: u64,
    pub metric: Option<crate::live_recording::MetricKey>,
}

impl DiagnosisOrigin {
    pub fn validate(&self) -> Result<(), String> {
        checked_id(&self.recording_id)?;
        checked_digest(&self.recording_digest)?;
        if self.target_index >= 16
            || self.source_start_ms > self.source_end_ms
            || self.source_end_ms > 24 * 60 * 60 * 1_000
        {
            return Err("Invalid live recording origin interval or target".into());
        }
        if let Some(metric) = &self.metric {
            checked_text(&metric.category, 256)?;
            checked_text(&metric.measure, 256)?;
        }
        Ok(())
    }
}
impl DiagnosisProcess {
    pub fn identity(&self) -> Result<ProcessIdentity, String> {
        checked_text(&self.serial, 256)?;
        if self.serial.chars().any(char::is_whitespace) || self.start_ticks == 0 {
            return Err("Diagnosis requires an observed device and process start".into());
        }
        let serial = SourceDigest::hash_reader(self.serial.as_bytes(), 256)?.to_hex();
        let mut identity = ProcessIdentity::new(
            DeviceTargetId::new(format!("adb:{serial}"))?,
            self.pid,
            &self.process_name,
        )?;
        checked_text(&self.package_name, 256)?;
        checked_text(&self.boot_id, 256)?;
        identity.package_name = Some(self.package_name.clone());
        identity.start = Some(ProcessStartIdentity::new(&self.boot_id, self.start_ticks)?);
        identity.validate()?;
        Ok(identity)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosisBuild {
    /// Hashes of the observed installed APK set, including splits.
    pub apk_sha256: Vec<String>,
    pub version_code: Option<u64>,
    /// Reference only, not proof of a relationship with the application build.
    pub source_snapshot_sha256: Option<String>,
    pub mapping_sha256: Option<String>,
}
impl DiagnosisBuild {
    fn validate(&self) -> Result<(), String> {
        if self.apk_sha256.is_empty()
            || self.apk_sha256.len() > 64
            || self.apk_sha256.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err("APK identity requires a sorted unique digest set".into());
        }
        for digest in self
            .apk_sha256
            .iter()
            .chain(self.source_snapshot_sha256.iter())
            .chain(self.mapping_sha256.iter())
        {
            checked_digest(digest)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosisMarker {
    pub stage: DiagnosisStage,
    pub at_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosisSample {
    pub start_ms: u64,
    pub end_ms: u64,
    pub raw: Option<String>,
    pub pss_kib: Option<u64>,
    pub rss_kib: Option<u64>,
    pub swap_pss_kib: Option<u64>,
    /// Android's named App Summary PSS rows, not the similarly named detail
    /// rows, RSS, heap allocation bytes or a recomputed PSS total.
    #[serde(default, skip_serializing_if = "usage::MemoryBreakdown::is_empty")]
    pub breakdown: usage::MemoryBreakdown,
    pub error: Option<String>,
}
impl DiagnosisSample {
    fn validate(&self) -> Result<(), String> {
        if self.start_ms > self.end_ms {
            return Err("Meminfo interval is reversed".into());
        }
        match (&self.raw, &self.error) {
            (Some(raw), None)
                if !raw.is_empty()
                    && raw.len() <= MAX_SAMPLE_BYTES
                    && !raw.bytes().any(|byte| {
                        byte.is_ascii_control() && !matches!(byte, b'\n' | b'\r' | b'\t')
                    }) =>
            {
                Ok(())
            }
            (None, Some(error))
                if self.pss_kib.is_none()
                    && self.rss_kib.is_none()
                    && self.swap_pss_kib.is_none()
                    && self.breakdown.is_empty() =>
            {
                checked_text(error, 1024)
            }
            _ => Err("Meminfo must have a bounded raw observation or an explicit gap".into()),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HeapObservation {
    pub object_count: Option<u64>,
    pub shallow_bytes: Option<u64>,
    /// Only an authoritative same-scope total; not a sum of retained objects.
    pub retained_bytes: Option<u64>,
    pub leak_suspects: Option<u64>,
    pub destroyed_activity_count: Option<u64>,
    #[serde(default)]
    pub holding_fields: Vec<HoldingFieldObservation>,
    /// Complete for the defined representative-candidate projection only,
    /// never an exhaustive assertion about all live references.
    #[serde(default)]
    pub holding_fields_complete: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HoldingFieldObservation {
    pub declaring_class: String,
    pub field_name: String,
    pub candidate_count: u64,
}

impl HeapObservation {
    fn validate(&self) -> Result<(), String> {
        if self.holding_fields.len() > MAX_HOLDING_FIELDS {
            return Err("Too many representative holding fields".into());
        }
        let mut keys = BTreeSet::new();
        for field in &self.holding_fields {
            checked_text(&field.declaring_class, 1_024)?;
            checked_text(&field.field_name, 1_024)?;
            if field.candidate_count == 0
                || !keys.insert((&field.declaring_class, &field.field_name))
            {
                return Err("Invalid or duplicate representative holding field".into());
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosisHeap {
    pub sha256: String,
    pub size_bytes: u64,
    pub start_ms: u64,
    pub end_ms: u64,
    pub stage: DiagnosisStage,
    pub observation: Option<HeapObservation>,
    /// The owner rechecked the observed APK set across this capture.
    /// This flag by itself is not source/mapping proof or authorization.
    #[serde(default)]
    pub build_verified: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosisSession {
    schema_version: u32,
    revision: u64,
    pub id: String,
    pub scenario: String,
    pub process: DiagnosisProcess,
    pub sample_interval_ms: u64,
    pub created_unix_ms: u64,
    pub state: DiagnosisState,
    pub ended_ms: Option<u64>,
    pub markers: Vec<DiagnosisMarker>,
    pub samples: Vec<DiagnosisSample>,
    pub heaps: Vec<DiagnosisHeap>,
    pub build: Option<DiagnosisBuild>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<DiagnosisOrigin>,
}
impl DiagnosisSession {
    pub fn new(
        id: String,
        scenario: String,
        process: DiagnosisProcess,
        sample_interval_ms: u64,
        created_unix_ms: u64,
    ) -> Result<Self, String> {
        let result = Self {
            schema_version: SCHEMA_VERSION,
            revision: 0,
            id,
            scenario,
            process,
            sample_interval_ms,
            created_unix_ms,
            state: DiagnosisState::Recording,
            ended_ms: None,
            markers: vec![DiagnosisMarker {
                stage: DiagnosisStage::Baseline,
                at_ms: 0,
            }],
            samples: Vec::new(),
            heaps: Vec::new(),
            build: None,
            origin: None,
        };
        result.validate()?;
        Ok(result)
    }

    pub fn stage(&self) -> DiagnosisStage {
        self.markers
            .last()
            .map_or(DiagnosisStage::Baseline, |marker| marker.stage)
    }

    /// Set provenance before acquiring this run's first observation. Baseline
    /// markers and samples always start afresh in the diagnosis clock.
    pub fn set_origin(&mut self, origin: DiagnosisOrigin) -> Result<(), String> {
        origin.validate()?;
        if self.origin.is_some()
            || !self.samples.is_empty()
            || !self.heaps.is_empty()
            || self.markers.len() != 1
        {
            return Err("Diagnosis origin can only be set once before observations".into());
        }
        self.mutate()?;
        self.origin = Some(origin);
        Ok(())
    }

    pub fn last_ms(&self) -> u64 {
        self.last_observation_ms().max(self.ended_ms.unwrap_or(0))
    }

    fn last_observation_ms(&self) -> u64 {
        self.markers
            .last()
            .map_or(0, |marker| marker.at_ms)
            .max(self.samples.last().map_or(0, |sample| sample.end_ms))
            .max(self.heaps.last().map_or(0, |heap| heap.end_ms))
    }

    /// Only observations fully inside a stage count in stage-level summaries.
    pub fn stage_for_interval(&self, start_ms: u64, end_ms: u64) -> Option<DiagnosisStage> {
        if start_ms > end_ms {
            return None;
        }
        let index = self
            .markers
            .partition_point(|marker| marker.at_ms <= start_ms)
            .checked_sub(1)?;
        if self
            .markers
            .get(index + 1)
            .is_some_and(|next| end_ms >= next.at_ms)
        {
            return None;
        }
        Some(self.markers[index].stage)
    }

    pub fn mark_stage(&mut self, stage: DiagnosisStage, at_ms: u64) -> Result<(), String> {
        if self.stage().next() != Some(stage) || at_ms <= self.last_ms() || at_ms > MAX_SESSION_MS {
            return Err("Advance diagnosis stages in order after the last observation".into());
        }
        self.mutate()?;
        self.markers.push(DiagnosisMarker { stage, at_ms });
        Ok(())
    }

    pub fn record_sample(&mut self, sample: DiagnosisSample) -> Result<(), String> {
        sample.validate()?;
        if self.samples.len() >= MAX_SAMPLES
            || self
                .raw_bytes()
                .saturating_add(sample.raw.as_ref().map_or(0, String::len))
                > MAX_RAW_BYTES
            || sample.end_ms > MAX_SESSION_MS
            || self
                .samples
                .last()
                .is_some_and(|prev| sample.start_ms < prev.end_ms || sample.end_ms <= prev.end_ms)
        {
            return Err("Meminfo sample exceeds the session budget or is out of order".into());
        }
        self.mutate()?;
        self.samples.push(sample);
        Ok(())
    }

    pub fn set_build(&mut self, build: DiagnosisBuild) -> Result<(), String> {
        build.validate()?;
        if let Some(existing) = &self.build {
            if existing == &build {
                return Ok(());
            }
            if !build.extends(existing) {
                return Err("Diagnosis build identity changed".into());
            }
        }
        self.mutate()?;
        self.build = Some(build);
        Ok(())
    }

    pub fn finish(&mut self, state: DiagnosisState, at_ms: u64) -> Result<(), String> {
        if state == DiagnosisState::Recording || at_ms < self.last_ms() || at_ms > MAX_SESSION_MS {
            return Err("Invalid diagnosis end state or time".into());
        }
        if state == DiagnosisState::Completed && self.stage() != DiagnosisStage::Cooldown {
            return Err("Complete all three stages before completing a run".into());
        }
        self.mutate()?;
        self.state = state;
        self.ended_ms = Some(at_ms);
        Ok(())
    }

    fn mutate(&mut self) -> Result<(), String> {
        if self.state != DiagnosisState::Recording {
            return Err("Diagnosis has already ended".into());
        }
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or("Diagnosis revision exhausted")?;
        Ok(())
    }

    fn raw_bytes(&self) -> usize {
        self.samples
            .iter()
            .map(|sample| sample.raw.as_ref().map_or(0, String::len))
            .fold(0, usize::saturating_add)
    }

    fn validate(&self) -> Result<(), String> {
        checked_id(&self.id)?;
        checked_text(&self.scenario, 256)?;
        self.process.identity()?;
        if let Some(origin) = &self.origin {
            origin.validate()?;
        }
        if self.schema_version != SCHEMA_VERSION
            || !matches!(self.sample_interval_ms, 1_000 | 2_000 | 5_000)
            || self.created_unix_ms == 0
            || self.markers.is_empty()
            || self.markers.len() > 3
            || self.markers[0]
                != (DiagnosisMarker {
                    stage: DiagnosisStage::Baseline,
                    at_ms: 0,
                })
            || self.markers.windows(2).any(|pair| {
                pair[0].at_ms >= pair[1].at_ms || pair[0].stage.next() != Some(pair[1].stage)
            })
            || self.last_ms() > MAX_SESSION_MS
        {
            return Err("Invalid diagnosis schema, plan or stage sequence".into());
        }
        if let Some(build) = &self.build {
            build.validate()?;
        }
        if self.samples.len() > MAX_SAMPLES
            || self.raw_bytes() > MAX_RAW_BYTES
            || self
                .samples
                .windows(2)
                .any(|pair| pair[1].start_ms < pair[0].end_ms || pair[1].end_ms <= pair[0].end_ms)
        {
            return Err("Invalid diagnosis sample budget or order".into());
        }
        for sample in &self.samples {
            sample.validate()?;
        }
        if self.heaps.len() > MAX_HEAPS
            || self
                .heaps
                .windows(2)
                .any(|pair| pair[0].end_ms > pair[1].start_ms)
        {
            return Err("Invalid diagnosis heap budget or order".into());
        }
        let mut heaps = BTreeSet::new();
        for heap in &self.heaps {
            checked_digest(&heap.sha256)?;
            if let Some(observation) = &heap.observation {
                observation.validate()?;
            }
            if heap.size_bytes == 0
                || heap.size_bytes > crate::MAX_INPUT_BYTES
                || heap.build_verified && self.build.is_none()
                || self.stage_for_interval(heap.start_ms, heap.end_ms) != Some(heap.stage)
                || !heaps.insert(&heap.sha256)
            {
                return Err("Invalid, duplicate or cross-stage heap capture".into());
            }
        }
        if (self.state == DiagnosisState::Recording) != self.ended_ms.is_none()
            || self
                .ended_ms
                .is_some_and(|end| end < self.last_observation_ms())
            || self.state == DiagnosisState::Completed && self.stage() != DiagnosisStage::Cooldown
        {
            return Err("Inconsistent diagnosis lifecycle".into());
        }
        Ok(())
    }
}

impl DiagnosisSession {
    /// Atomically publish a complete manifest. Background users should order
    /// writes under a single acquisition owner; old revisions cannot replace new.
    pub fn save(&self, root: &Path) -> Result<(), String> {
        self.validate()?;
        let _guard = SAVE_LOCK
            .lock()
            .map_err(|_| "Diagnosis store unavailable")?;
        ensure_dir(root)?;
        let dest = manifest_path(root, &self.id)?;
        if let Some(previous) = optional_manifest(&dest)? {
            let unchanged = previous == *self;
            if unchanged {
                return Ok(());
            }
            if previous.revision >= self.revision
                || previous.state != DiagnosisState::Recording
                || previous.id != self.id
                || previous.created_unix_ms != self.created_unix_ms
                || previous.scenario != self.scenario
                || previous.process != self.process
                || previous.sample_interval_ms != self.sample_interval_ms
                || previous.origin != self.origin
                || !self.markers.starts_with(&previous.markers)
                || !self.samples.starts_with(&previous.samples)
                || !self.heaps.starts_with(&previous.heaps)
                || previous
                    .build
                    .as_ref()
                    .is_some_and(|old| !self.build.as_ref().is_some_and(|build| build.extends(old)))
            {
                return Err("Diagnosis manifest changed or cannot be replaced".into());
            }
        } else if Self::list(root)?.len() >= MAX_SESSIONS {
            return Err("Diagnosis archive limit reached".into());
        }
        let bytes = serde_json::to_vec(self).map_err(|_| "Cannot encode diagnosis manifest")?;
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err("Diagnosis manifest exceeds its byte budget".into());
        }
        aps_platform::atomic_write(&dest, &bytes).map_err(|error| error.to_string())
    }

    /// Reading an unclosed acquisition only recovers its durable prefix. It
    /// never restores a device owner or converts the session to a measured run.
    pub fn load(root: &Path, id: &str) -> Result<Self, String> {
        check_directory(root)?;
        let mut session = read_manifest(&manifest_path(root, id)?)?;
        if session.id != id {
            return Err("Diagnosis filename and receipt identity differ".into());
        }
        if session.state == DiagnosisState::Recording {
            session.finish(DiagnosisState::Interrupted, session.last_ms())?;
        }
        Ok(session)
    }

    /// List bounded metadata filenames without opening every raw sample stream.
    pub fn list(root: &Path) -> Result<Vec<String>, String> {
        match fs::symlink_metadata(root) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Ok(_) => check_directory(root)?,
            Err(error) => return Err(error.to_string()),
        }
        let mut ids = Vec::new();
        for (_, entry) in
            (0..=MAX_SESSIONS * 4).zip(fs::read_dir(root).map_err(|error| error.to_string())?)
        {
            let entry = entry.map_err(|error| error.to_string())?;
            if !entry
                .file_type()
                .map_err(|error| error.to_string())?
                .is_file()
            {
                continue;
            }
            let name = entry.file_name();
            if let Some(id) = name
                .to_str()
                .and_then(|name| name.strip_prefix("run-")?.strip_suffix(".json"))
                && checked_id(id).is_ok()
            {
                ids.push(id.to_owned());
                if ids.len() >= MAX_SESSIONS {
                    break;
                }
            }
        }
        ids.sort_unstable_by(|a, b| b.cmp(a));
        Ok(ids)
    }

    /// Convert a successful worker result into an owned, content-addressed
    /// archive file before publishing its receipt. Input remains untouched.
    #[allow(
        clippy::too_many_arguments,
        reason = "Keep the existing capture bounds and producer evidence explicit at the archive call"
    )]
    pub fn retain_heap(
        &mut self,
        root: &Path,
        source: &Path,
        expected_sha256: &str,
        start_ms: u64,
        end_ms: u64,
        observation: Option<HeapObservation>,
        build_verified: bool,
    ) -> Result<PathBuf, String> {
        let digest = SourceDigest::from_hex(expected_sha256)?.to_hex();
        if let Some(observation) = &observation {
            observation.validate()?;
        }
        let stage = self
            .stage_for_interval(start_ms, end_ms)
            .ok_or("Heap capture crosses a stage boundary")?;
        if self.state != DiagnosisState::Recording
            || build_verified && self.build.is_none()
            || self.heaps.len() >= MAX_HEAPS
            || end_ms > MAX_SESSION_MS
            || self.heaps.last().is_some_and(|heap| heap.end_ms > start_ms)
            || self.heaps.iter().any(|heap| heap.sha256 == digest)
        {
            return Err("Heap capture is stale, duplicate or exceeds the archive budget".into());
        }
        ensure_dir(root)?;
        let heap_root = root.join("heaps");
        ensure_dir(&heap_root)?;
        let dest = heap_root.join(format!("{digest}.hprof"));
        let size_bytes = retain_artifact(&heap_root, source, &dest, &digest)?;
        let revision = self.revision;
        self.mutate()?;
        self.heaps.push(DiagnosisHeap {
            sha256: digest,
            size_bytes,
            start_ms,
            end_ms,
            stage,
            observation,
            build_verified,
        });
        if let Err(error) = self.save(root) {
            // A complete digest-addressed file may be shared by another
            // receipt, so rollback removes the reference, not that blob.
            self.heaps.pop();
            self.revision = revision;
            return Err(error);
        }
        Ok(dest)
    }

    pub fn open_heap(&self, root: &Path, heap: &DiagnosisHeap) -> Result<PathBuf, String> {
        if !self.heaps.contains(heap) {
            return Err("Heap receipt is not in this diagnosis".into());
        }
        checked_digest(&heap.sha256)?;
        check_directory(root)?;
        let heap_root = root.join("heaps");
        check_directory(&heap_root)?;
        let path = heap_root.join(format!("{}.hprof", heap.sha256));
        let size = verify_artifact(&path, &heap.sha256)?;
        if size != heap.size_bytes {
            return Err("Heap receipt size does not match its archive".into());
        }
        Ok(path)
    }
}

impl DiagnosisBuild {
    fn extends(&self, old: &Self) -> bool {
        self.apk_sha256 == old.apk_sha256
            && old
                .version_code
                .is_none_or(|value| Some(value) == self.version_code)
            && old
                .source_snapshot_sha256
                .as_ref()
                .is_none_or(|value| Some(value) == self.source_snapshot_sha256.as_ref())
            && old
                .mapping_sha256
                .as_ref()
                .is_none_or(|value| Some(value) == self.mapping_sha256.as_ref())
    }
}

fn checked_text(value: &str, max_bytes: usize) -> Result<(), String> {
    aps_contracts::validate_text(value, "Diagnosis metadata", max_bytes)?;
    if value.trim().is_empty() {
        return Err("Diagnosis metadata is blank".into());
    }
    Ok(())
}

fn checked_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 100
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("Invalid diagnosis session ID".into());
    }
    Ok(())
}

fn checked_digest(digest: &str) -> Result<(), String> {
    if SourceDigest::from_hex(digest)?.to_hex() != digest {
        return Err("Diagnosis digest is not normalized lowercase SHA-256".into());
    }
    Ok(())
}

fn check_directory(root: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(root).map_err(|error| error.to_string())?;
    if !root.is_absolute() || !metadata.is_dir() || !private_mode(&metadata) {
        return Err("Diagnosis store must be an absolute application-owned directory".into());
    }
    Ok(())
}

fn ensure_dir(root: &Path) -> Result<(), String> {
    if !root.is_absolute() {
        return Err("Diagnosis store must be an absolute application-owned directory".into());
    }
    aps_platform::create_private_directory(root).map_err(|error| error.to_string())?;
    check_directory(root)
}

fn manifest_path(root: &Path, id: &str) -> Result<PathBuf, String> {
    checked_id(id)?;
    // Prefix avoids platform reserved basenames (e.g. AUX, CON).
    Ok(root.join(format!("run-{id}.json")))
}

fn optional_manifest(path: &Path) -> Result<Option<DiagnosisSession>, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => read_manifest(path).map(Some),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn read_manifest(path: &Path) -> Result<DiagnosisSession, String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if !metadata.is_file() || !private_mode(&metadata) {
        return Err("Diagnosis manifest must be a private regular file".into());
    }
    // The typed JSON deserializer rejects duplicated fields; the common JSON
    // boundary also enforces input depth, byte and collection budgets.
    let limits = aps_json::Limits {
        max_bytes: MAX_MANIFEST_BYTES as u64,
        max_depth: 16,
        // Up to 1,200 classified samples plus 12 heaps with 200 fields each.
        max_nodes: 36_000,
        max_string_bytes: MAX_SAMPLE_BYTES,
        max_collection_items: MAX_SAMPLES,
    };
    let value = aps_json::read(path, limits).map_err(|error| error.to_string())?;
    let session: DiagnosisSession =
        serde_json::from_value(value).map_err(|_| "Invalid diagnosis manifest")?;
    session.validate()?;
    Ok(session)
}

fn verify_artifact(path: &Path, digest: &str) -> Result<u64, String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if !metadata.is_file()
        || !private_mode(&metadata)
        || metadata.len() == 0
        || metadata.len() > crate::MAX_INPUT_BYTES
        || SourceDigest::hash_file(path, crate::MAX_INPUT_BYTES)?.to_hex() != digest
    {
        return Err("Retained HPROF does not match its receipt".into());
    }
    Ok(metadata.len())
}

fn private_mode(_metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        _metadata.permissions().mode() & 0o077 == 0
    }
    #[cfg(not(unix))]
    {
        // The caller supplies the application's per-user directory and ACL.
        true
    }
}

fn retain_artifact(root: &Path, source: &Path, dest: &Path, digest: &str) -> Result<u64, String> {
    match fs::symlink_metadata(dest) {
        Ok(_) => return verify_artifact(dest, digest),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    let mut input = File::open(source).map_err(|error| error.to_string())?;
    let metadata = input.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > crate::MAX_INPUT_BYTES {
        return Err("HPROF is not a regular file within the input budget".into());
    }
    let temp = aps_platform::TempWorkspace::create(root).map_err(|error| error.to_string())?;
    let temp_path = temp.path().join("verified.hprof");
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut output = options
        .open(&temp_path)
        .map_err(|error| error.to_string())?;
    let mut hash = SourceDigestBuilder::default();
    let mut length = 0u64;
    let mut buffer = vec![0; 128 * 1024];
    loop {
        let count = input.read(&mut buffer).map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        length += count as u64;
        if length > metadata.len() {
            return Err("HPROF grew while being retained".into());
        }
        hash.update(&buffer[..count]);
        output
            .write_all(&buffer[..count])
            .map_err(|error| error.to_string())?;
    }
    if length != metadata.len() || hash.finish().to_hex() != digest {
        return Err("HPROF changed or was not the analyzed input".into());
    }
    output.sync_all().map_err(|error| error.to_string())?;
    drop(output);
    match fs::hard_link(&temp_path, dest) {
        Ok(()) => Ok(length),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => verify_artifact(dest, digest),
        Err(error) => Err(error.to_string()),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MetricComparison {
    /// Distribution of signed within-run deltas for valid independent rounds.
    pub before_median: i128,
    pub after_median: i128,
    pub before_min: i128,
    pub before_max: i128,
    pub after_min: i128,
    pub after_max: i128,
    pub before_samples: usize,
    pub after_samples: usize,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DiagnosisComparison {
    pub before_rounds: usize,
    pub after_rounds: usize,
    /// False if any run lacks an observed installed APK identity.
    pub builds_observed: bool,
    pub pss_kib: Option<MetricComparison>,
    pub rss_kib: Option<MetricComparison>,
    pub object_count: Option<MetricComparison>,
    pub shallow_bytes: Option<MetricComparison>,
    pub retained_bytes: Option<MetricComparison>,
    pub leak_suspects: Option<MetricComparison>,
    pub destroyed_activity_count: Option<MetricComparison>,
    pub holding_fields: Vec<HoldingFieldComparison>,
    pub holding_fields_truncated: bool,
    /// App Summary PSS deltas; independent of heap/object and process totals.
    pub usage: Vec<usage::CategoryComparison>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HoldingFieldComparison {
    pub declaring_class: String,
    pub field_name: String,
    /// Runs reporting this exact key in a representative cooldown candidate.
    pub before_observed_runs: usize,
    /// Includes positive matches and complete projections not reporting it.
    pub before_eligible_runs: usize,
    pub after_observed_runs: usize,
    pub after_eligible_runs: usize,
}

/// Compare within-process stage deltas across independent completed runs.
/// Scene labels / timings do not verify that the operator repeated the same
/// actions; even corroborating memory changes are not an automatic fix verdict.
pub fn compare_runs(
    before: &[DiagnosisSession],
    after: &[DiagnosisSession],
) -> Result<DiagnosisComparison, String> {
    check_comparison_size(before.len(), after.len())?;
    for run in before.iter().chain(after) {
        run.validate()?;
    }
    compare_validated_runs(before, after)
}

fn check_comparison_size(before: usize, after: usize) -> Result<(), String> {
    if !(1..=MAX_ROUNDS).contains(&before) || !(1..=MAX_ROUNDS).contains(&after) {
        return Err(format!("Select 1–{MAX_ROUNDS} completed runs per side"));
    }
    Ok(())
}

/// The caller validated the complete receipts before retaining their
/// comparison-relevant observations. Raw meminfo is never used here.
fn compare_validated_runs(
    before: &[DiagnosisSession],
    after: &[DiagnosisSession],
) -> Result<DiagnosisComparison, String> {
    let baseline = &before[0];
    let mut instances = HashSet::new();
    let mut ids = HashSet::new();
    let mut heap_digests = HashSet::new();
    for run in before.iter().chain(after) {
        if run.state != DiagnosisState::Completed
            || run.scenario != baseline.scenario
            || run.process.serial != baseline.process.serial
            || run.process.package_name != baseline.process.package_name
            || run.process.process_name != baseline.process.process_name
            || run.sample_interval_ms != baseline.sample_interval_ms
            || !ids.insert(run.id.as_str())
            || !instances.insert((
                run.process.boot_id.as_str(),
                run.process.pid,
                run.process.start_ticks,
            ))
            || run
                .heaps
                .iter()
                .any(|heap| !heap_digests.insert(heap.sha256.as_str()))
        {
            return Err("Runs must be independent, complete and use the same device, process, scene and sampling configuration".into());
        }
    }
    let validate_side = |runs: &[DiagnosisSession]| -> Result<(), String> {
        let mut observed = runs.iter().filter_map(|run| run.build.as_ref());
        if let Some(build) = observed.next()
            && observed.any(|candidate| candidate.apk_sha256 != build.apk_sha256)
        {
            return Err("An A/B side combines different installed APK builds".into());
        }
        Ok(())
    };
    validate_side(before)?;
    validate_side(after)?;
    let mem = |metric: fn(&DiagnosisSample) -> Option<u64>| {
        compare_metric(before, after, |run| {
            let baseline = stage_sample(run, DiagnosisStage::Baseline, metric)?;
            let cooldown = stage_sample(run, DiagnosisStage::Cooldown, metric)?;
            Some(i128::from(cooldown) - i128::from(baseline))
        })
    };
    let heap = |metric: fn(&HeapObservation) -> Option<u64>| {
        compare_metric(before, after, |run| {
            Some(
                i128::from(metric(stage_heap(run, DiagnosisStage::Cooldown)?)?)
                    - i128::from(metric(stage_heap(run, DiagnosisStage::Baseline)?)?),
            )
        })
    };
    let (holding_fields, holding_fields_truncated) = compare_holding_fields(before, after);
    Ok(DiagnosisComparison {
        before_rounds: before.len(),
        after_rounds: after.len(),
        builds_observed: before.iter().chain(after).all(|run| run.build.is_some()),
        pss_kib: mem(|sample| sample.pss_kib),
        rss_kib: mem(|sample| sample.rss_kib),
        object_count: heap(|obs| obs.object_count),
        shallow_bytes: heap(|obs| obs.shallow_bytes),
        retained_bytes: heap(|obs| obs.retained_bytes),
        leak_suspects: heap(|obs| obs.leak_suspects),
        destroyed_activity_count: heap(|obs| obs.destroyed_activity_count),
        holding_fields,
        holding_fields_truncated,
        usage: usage::compare(before, after),
    })
}

fn stage_heap(run: &DiagnosisSession, stage: DiagnosisStage) -> Option<&HeapObservation> {
    run.heaps
        .iter()
        .rfind(|heap| heap.stage == stage)?
        .observation
        .as_ref()
}

fn compare_holding_fields(
    before: &[DiagnosisSession],
    after: &[DiagnosisSession],
) -> (Vec<HoldingFieldComparison>, bool) {
    let mut rows = BTreeMap::<(&str, &str), [(usize, usize); 2]>::new();
    let mut complete = [0; 2];
    for (side, runs) in [before, after].into_iter().enumerate() {
        for observation in runs
            .iter()
            .filter_map(|run| stage_heap(run, DiagnosisStage::Cooldown))
        {
            complete[side] += usize::from(observation.holding_fields_complete);
            for field in &observation.holding_fields {
                let (observed, partial_positive) = &mut rows
                    .entry((&field.declaring_class, &field.field_name))
                    .or_default()[side];
                *observed += 1;
                *partial_positive += usize::from(!observation.holding_fields_complete);
            }
        }
    }
    let truncated = rows.len() > MAX_HOLDING_COMPARISON_ROWS;
    let mut rows: Vec<_> = rows.into_iter().collect();
    // Prefer fields reported in the most independent rounds; exact raw keys
    // break ties. Don't line up renamed/obfuscated keys with fuzzy matching.
    rows.sort_unstable_by_key(|(key, [before, after])| {
        (std::cmp::Reverse(before.0 + after.0), *key)
    });
    let result = rows
        .into_iter()
        .take(MAX_HOLDING_COMPARISON_ROWS)
        .map(|((class, field), [before, after])| HoldingFieldComparison {
            declaring_class: class.to_owned(),
            field_name: field.to_owned(),
            before_observed_runs: before.0,
            before_eligible_runs: complete[0] + before.1,
            after_observed_runs: after.0,
            after_eligible_runs: complete[1] + after.1,
        })
        .collect();
    (result, truncated)
}

fn stage_sample(
    run: &DiagnosisSession,
    stage: DiagnosisStage,
    metric: fn(&DiagnosisSample) -> Option<u64>,
) -> Option<u64> {
    let end = run
        .markers
        .iter()
        .find(|mark| mark.stage > stage)
        .map(|mark| mark.at_ms)
        .or(run.ended_ms)?;
    let sample = run
        .samples
        .iter()
        .rfind(|sample| run.stage_for_interval(sample.start_ms, sample.end_ms) == Some(stage))?;
    // A gap or an old last sample is not a measurement at the checkpoint.
    if end.saturating_sub(sample.end_ms) <= run.sample_interval_ms.saturating_mul(2) {
        metric(sample)
    } else {
        None
    }
}

fn compare_metric(
    before: &[DiagnosisSession],
    after: &[DiagnosisSession],
    f: impl Fn(&DiagnosisSession) -> Option<i128>,
) -> Option<MetricComparison> {
    compare_values(
        before.iter().filter_map(&f).collect(),
        after.iter().filter_map(f).collect(),
    )
}

fn compare_values(mut a: Vec<i128>, mut b: Vec<i128>) -> Option<MetricComparison> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    a.sort_unstable();
    b.sort_unstable();
    let median = |sorted: &[i128]| {
        let n = sorted.len();
        (sorted[(n - 1) / 2] + sorted[n / 2]) / 2
    };
    Some(MetricComparison {
        before_min: *a.first()?,
        before_max: *a.last()?,
        after_min: *b.first()?,
        after_max: *b.last()?,
        before_median: median(&a),
        after_median: median(&b),
        before_samples: a.len(),
        after_samples: b.len(),
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod live_origin_tests {
    use super::*;

    fn draft() -> DiagnosisSession {
        DiagnosisSession::new(
            "diagnosis".into(),
            "private scenario".into(),
            DiagnosisProcess {
                serial: "private-device".into(),
                pid: 42,
                process_name: "com.private".into(),
                package_name: "com.private".into(),
                boot_id: "boot".into(),
                start_ticks: 123,
            },
            2_000,
            100,
        )
        .unwrap()
    }

    fn origin() -> DiagnosisOrigin {
        DiagnosisOrigin {
            recording_id: "opaque-live-origin-id".into(),
            recording_digest: "a".repeat(64),
            target_index: 0,
            source_start_ms: 700_000,
            source_end_ms: 800_000,
            metric: None,
        }
    }

    #[test]
    fn origin_keeps_a_fresh_baseline_clock_and_old_receipts_remain_compatible() {
        let mut run = draft();
        let old = serde_json::to_vec(&run).unwrap();
        assert!(!String::from_utf8_lossy(&old).contains("origin"));
        assert!(
            serde_json::from_slice::<DiagnosisSession>(&old)
                .unwrap()
                .origin
                .is_none()
        );
        run.set_origin(origin()).unwrap();
        assert!(run.samples.is_empty());
        assert!(run.heaps.is_empty());
        assert_eq!(run.last_ms(), 0);
        assert_eq!(
            run.markers,
            [DiagnosisMarker {
                stage: DiagnosisStage::Baseline,
                at_ms: 0
            }]
        );
        assert_eq!(run.sample_interval_ms, 2_000);
        assert_eq!(MAX_SESSION_MS, 600_000);
        assert!(run.set_origin(origin()).is_err());
    }

    #[test]
    fn origin_is_immutable_across_durable_revisions_and_projection_is_minimized() {
        let root = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let mut run = draft();
        let mut linked = origin();
        linked.metric = Some(crate::live_recording::MetricKey {
            section: crate::live_recording::MetricSection::Summary,
            category: "private-oem-label".into(),
            measure: "PSS".into(),
            unit: crate::live_recording::MetricUnit::Kib,
        });
        run.set_origin(linked).unwrap();
        run.save(root.path()).unwrap();
        let saved = fs::read(root.path().join("run-diagnosis.json")).unwrap();
        let mut changed = run.clone();
        changed.origin.as_mut().unwrap().target_index = 1;
        changed.revision += 1;
        assert!(changed.save(root.path()).is_err());
        assert_eq!(
            fs::read(root.path().join("run-diagnosis.json")).unwrap(),
            saved
        );
        let text = serde_json::to_string(&automation::summary(&run).unwrap()).unwrap();
        assert!(text.contains("liveOrigin"));
        assert!(text.contains("baselineImported\":false"));
        for private in [
            "private-device",
            "private scenario",
            "com.private",
            "opaque-live-origin-id",
            "private-oem-label",
        ] {
            assert!(!text.contains(private), "{private}");
        }
    }

    #[test]
    fn malformed_origin_and_post_observation_attachment_are_rejected() {
        for change in ["id", "digest", "target", "interval", "budget"] {
            let mut value = origin();
            match change {
                "id" => value.recording_id = "../other".into(),
                "digest" => value.recording_digest = "wrong".into(),
                "target" => value.target_index = 16,
                "interval" => value.source_start_ms = value.source_end_ms + 1,
                "budget" => value.source_end_ms = 24 * 60 * 60 * 1_000 + 1,
                _ => unreachable!(),
            }
            assert!(draft().set_origin(value).is_err(), "{change}");
        }
        let mut run = draft();
        run.record_sample(DiagnosisSample {
            start_ms: 0,
            end_ms: 100,
            raw: Some("new meminfo".into()),
            pss_kib: Some(0),
            rss_kib: None,
            swap_pss_kib: None,
            breakdown: Default::default(),
            error: None,
        })
        .unwrap();
        assert!(run.set_origin(origin()).is_err());
    }
}

// One deterministic, privacy-minimized projection for GUI, CLI, MCP and AI.
// Raw meminfo, paths, package/device identity and free-form scenario text stay local.
pub mod automation;
pub mod retest;
pub mod usage;
