//! Bounded, append-only live-memory observations. The rolling presentation is
//! independent of the committed recording; reopening never resumes device work.
use crate::diagnosis::DiagnosisProcess;
use aps_contracts::{SourceDigest, SourceDigestBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

pub const MAX_RECORDING_MS: u64 = 24 * 60 * 60 * 1_000;
pub const MAX_RECORDING_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_ATTEMPTS: u64 = 100_000;
pub const MAX_CHUNKS: usize = 8_192;
pub const MAX_TARGETS: usize = 16;
pub const MAX_METRICS: usize = 4_096;
pub const MAX_CHUNK_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_CHUNK_SAMPLES: usize = 16;
pub const MAX_RAW_BYTES: usize = 1024 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;
const MAX_RECORDINGS: usize = 500;
const MAX_EVIDENCE_BYTES: usize = 256 * 1024;
const MAX_EVIDENCE_METRICS: usize = 256;
const MAX_APP_INFO_TEXT: usize = 256;
const MAX_APP_INFO_ERROR: usize = 4096;
const MAX_UNIX_MS: u64 = 253_402_300_799_999;
const HISTORY_MS: u64 = 120_000;
const HISTORY_POINTS: usize = 121;
const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum MetricSection {
    Summary,
    Detail,
    Objects,
    Sql,
    Budget,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum MetricUnit {
    Kib,
    Count,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct MetricKey {
    pub section: MetricSection,
    pub category: String,
    pub measure: String,
    pub unit: MetricUnit,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ApplicationInfo {
    pub observed_unix_ms: u64,
    pub version_name: Option<String>,
    pub version_code: Option<u64>,
    pub min_sdk: Option<String>,
    pub target_sdk: Option<String>,
    pub debuggable: Option<bool>,
    pub first_install_time: Option<String>,
    pub last_update_time: Option<String>,
    pub error: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RecordingTarget {
    pub serial: String,
    pub device_name: String,
    pub pid: u32,
    pub process_name: String,
    pub package_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_info: Option<ApplicationInfo>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RecordingMetadata {
    pub id: String,
    pub scenario: String,
    pub created_unix_ms: u64,
    pub sample_interval_ms: u64,
    pub targets: Vec<RecordingTarget>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MetricValue {
    pub key: MetricKey,
    pub value: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RecordedSample {
    pub target_index: usize,
    pub process: Option<DiagnosisProcess>,
    pub start_ms: u64,
    pub end_ms: u64,
    pub metrics: Vec<MetricValue>,
    #[serde(deserialize_with = "deserialize_accounting")]
    pub accounting: BTreeSet<MetricKey>,
    pub raw: Option<String>,
    pub error: Option<String>,
    pub segment_ended: bool,
}

fn deserialize_accounting<'de, D>(deserializer: D) -> Result<BTreeSet<MetricKey>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error;
    let rows = Vec::<MetricKey>::deserialize(deserializer)?;
    if rows.len() > MAX_METRICS {
        return Err(D::Error::custom(
            "Live recording accounting exceeds metric budget",
        ));
    }
    let mut keys = BTreeSet::new();
    for key in rows {
        if !keys.insert(key) {
            return Err(D::Error::custom(
                "Duplicate live recording accounting metric",
            ));
        }
    }
    Ok(keys)
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RecordingState {
    Recording,
    Completed,
    BudgetReached,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ChunkReceipt {
    sequence: usize,
    name: String,
    sha256: String,
    size_bytes: u64,
    samples: usize,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    metadata: RecordingMetadata,
    state: RecordingState,
    ended_ms: u64,
    chunks: Vec<ChunkReceipt>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MetricAggregate {
    pub key: MetricKey,
    pub observed: u64,
    pub minimum: u64,
    pub maximum: u64,
    pub mean: f64,
    /// Last reported value, not a substitute for a missing current observation.
    pub last: Option<u64>,
    pub last_end_ms: Option<u64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct TargetSummary {
    pub target_index: usize,
    pub attempts: u64,
    pub errors: u64,
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
    pub metrics: Vec<MetricAggregate>,
}
#[derive(Clone, Debug, Serialize)]
pub struct RecordingSummary {
    pub targets: Vec<TargetSummary>,
}
#[derive(Clone, Debug)]
pub struct TargetHistory {
    pub process: Option<DiagnosisProcess>,
    pub samples: Vec<RecordedSample>,
    pub ended: bool,
}
#[derive(Clone, Debug)]
pub struct LoadedRecording {
    pub metadata: RecordingMetadata,
    pub state: RecordingState,
    pub interrupted: bool,
    pub ended_ms: u64,
    pub targets: Vec<TargetHistory>,
    pub source_digest: String,
    pub summary: RecordingSummary,
}

#[derive(Clone, Default)]
struct TargetValidation {
    process: Option<DiagnosisProcess>,
    last_end: Option<u64>,
    ended: bool,
}
#[derive(Clone)]
struct Validation {
    targets: Vec<TargetValidation>,
    keys: BTreeSet<MetricKey>,
    attempts: u64,
    end_ms: u64,
}
impl Validation {
    fn new(metadata: &RecordingMetadata) -> Self {
        Self {
            targets: vec![TargetValidation::default(); metadata.targets.len()],
            keys: BTreeSet::new(),
            attempts: 0,
            end_ms: 0,
        }
    }
    fn append(&mut self, metadata: &RecordingMetadata, row: &RecordedSample) -> Result<(), String> {
        validate_sample(metadata, row)?;
        if self.attempts >= MAX_ATTEMPTS || row.end_ms > MAX_RECORDING_MS {
            return Err("Recording budget reached (duration or attempt limit)".into());
        }
        let target = &mut self.targets[row.target_index];
        if target.ended || target.last_end.is_some_and(|end| row.start_ms < end) {
            return Err("Live recording segment ended or sample time moved backwards".into());
        }
        if let Some(process) = &row.process {
            if target
                .process
                .as_ref()
                .is_some_and(|frozen| frozen != process)
            {
                return Err("Live recording process identity changed within a segment".into());
            }
            target.process = Some(process.clone());
        }
        let new_keys = row
            .metrics
            .iter()
            .map(|m| &m.key)
            .filter(|key| !self.keys.contains(*key))
            .count();
        if self.keys.len() + new_keys > MAX_METRICS {
            return Err("Recording budget reached (distinct metric limit)".into());
        }
        self.keys.extend(row.metrics.iter().map(|m| m.key.clone()));
        target.last_end = Some(row.end_ms);
        target.ended = row.segment_ended;
        self.attempts += 1;
        self.end_ms = self.end_ms.max(row.end_ms);
        Ok(())
    }
}

pub struct RecordingWriter {
    directory: PathBuf,
    manifest: Manifest,
    validation: Validation,
    pending: Vec<RecordedSample>,
    pending_bytes: usize,
    committed_bytes: u64,
    unavailable: bool,
}
impl RecordingWriter {
    pub fn create(root: &Path, metadata: RecordingMetadata) -> Result<Self, String> {
        validate_metadata(&metadata)?;
        ensure_root(root)?;
        if list(root)?.len() >= MAX_RECORDINGS {
            return Err("Live recording catalog budget reached".into());
        }
        let directory = root.join(&metadata.id);
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(&directory)
            .map_err(|error| error.to_string())?;
        let validation = Validation::new(&metadata);
        let manifest = Manifest {
            schema_version: SCHEMA_VERSION,
            metadata,
            state: RecordingState::Recording,
            ended_ms: 0,
            chunks: Vec::new(),
        };
        let mut writer = Self {
            directory,
            manifest,
            validation,
            pending: Vec::new(),
            pending_bytes: 2,
            committed_bytes: 0,
            unavailable: false,
        };
        writer.publish_manifest()?;
        Ok(writer)
    }
    pub fn metadata(&self) -> &RecordingMetadata {
        &self.manifest.metadata
    }
    pub fn id(&self) -> &str {
        &self.manifest.metadata.id
    }
    pub fn state(&self) -> RecordingState {
        self.manifest.state
    }
    pub fn append(&mut self, row: RecordedSample) -> Result<(), String> {
        if self.unavailable || self.manifest.state != RecordingState::Recording {
            return Err("Live recording is no longer writable".into());
        }
        let mut next = self.validation.clone();
        if let Err(error) = next.append(&self.manifest.metadata, &row) {
            if error.contains("budget reached") {
                self.end_budget()?;
            }
            return Err(error);
        }
        let bytes = serde_json::to_vec(&row)
            .map_err(|error| error.to_string())?
            .len();
        if bytes + 2 > MAX_CHUNK_BYTES {
            self.end_budget()?;
            return Err("Recording budget reached (sample chunk bytes)".into());
        }
        if self.pending_bytes + bytes + usize::from(!self.pending.is_empty()) > MAX_CHUNK_BYTES {
            self.checkpoint()?;
        }
        // Reserve enough room for the bounded manifest alongside chunk bytes.
        if self.committed_bytes
            + self.pending_bytes as u64
            + bytes as u64
            + MAX_MANIFEST_BYTES as u64
            > MAX_RECORDING_BYTES
            || self.manifest.chunks.len() >= MAX_CHUNKS
        {
            self.end_budget()?;
            return Err("Recording budget reached (archive bytes or chunks)".into());
        }
        self.pending_bytes += bytes + usize::from(!self.pending.is_empty());
        self.pending.push(row);
        self.validation = next;
        if self.pending.len() >= MAX_CHUNK_SAMPLES {
            self.checkpoint()?;
        }
        Ok(())
    }
    pub fn checkpoint(&mut self) -> Result<(), String> {
        if self.unavailable {
            return Err("Live recording storage is unavailable; committed prefix preserved".into());
        }
        if self.pending.is_empty() {
            return Ok(());
        }
        let result = self.commit_pending();
        if result.is_err() {
            self.unavailable = true;
        }
        result
    }
    pub fn finish(&mut self, state: RecordingState, ended_ms: u64) -> Result<(), String> {
        // Stop may follow an automatic budget stop. Never reopen or relabel a
        // terminal archive, but repeating finalization is harmless.
        if !self.unavailable && self.manifest.state != RecordingState::Recording {
            return Ok(());
        }
        if state == RecordingState::Recording
            || self.manifest.state != RecordingState::Recording
            || self.unavailable
        {
            return Err("Invalid live recording finalization".into());
        }
        if ended_ms < self.validation.end_ms || ended_ms > MAX_RECORDING_MS {
            return Err("Invalid live recording end time".into());
        }
        self.checkpoint()?;
        let mut manifest = self.manifest.clone();
        manifest.state = state;
        manifest.ended_ms = ended_ms;
        self.publish(&manifest)?;
        self.manifest = manifest;
        Ok(())
    }
    fn end_budget(&mut self) -> Result<(), String> {
        let end = self.validation.end_ms;
        self.finish(RecordingState::BudgetReached, end)
    }
    fn commit_pending(&mut self) -> Result<(), String> {
        let sequence = self.manifest.chunks.len();
        if sequence >= MAX_CHUNKS {
            return Err("Live recording chunk budget reached".into());
        }
        let bytes = serde_json::to_vec(&self.pending).map_err(|error| error.to_string())?;
        if bytes.len() > MAX_CHUNK_BYTES {
            return Err("Live recording chunk byte budget reached".into());
        }
        let name = format!("chunk-{sequence:06}.json");
        let sha256 = SourceDigest::hash_reader(bytes.as_slice(), MAX_CHUNK_BYTES as u64)?.to_hex();
        publish_chunk(&self.directory, &name, &bytes)?;
        let mut manifest = self.manifest.clone();
        manifest.chunks.push(ChunkReceipt {
            sequence,
            name,
            sha256,
            size_bytes: bytes.len() as u64,
            samples: self.pending.len(),
        });
        manifest.ended_ms = self.validation.end_ms;
        self.publish(&manifest)?;
        self.manifest = manifest;
        self.committed_bytes += bytes.len() as u64;
        self.pending.clear();
        self.pending_bytes = 2;
        Ok(())
    }
    fn publish_manifest(&mut self) -> Result<(), String> {
        self.publish(&self.manifest)
    }
    fn publish(&self, manifest: &Manifest) -> Result<(), String> {
        check_directory(&self.directory)?;
        let bytes = serde_json::to_vec(manifest).map_err(|error| error.to_string())?;
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err("Live recording manifest exceeds byte budget".into());
        }
        let path = self.directory.join("manifest.json");
        if path.exists() {
            check_regular(&path, MAX_MANIFEST_BYTES as u64)?;
        }
        aps_platform::atomic_write(&path, &bytes).map_err(|error| error.to_string())
    }
}

pub fn load(root: &Path, id: &str) -> Result<LoadedRecording, String> {
    check_root(root)?;
    validate_id(id)?;
    let directory = root.join(id);
    check_directory(&directory)?;
    let manifest_bytes = read_bounded(&directory.join("manifest.json"), MAX_MANIFEST_BYTES)?;
    let manifest: Manifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|error| format!("Invalid live recording manifest: {error}"))?;
    if manifest.schema_version != SCHEMA_VERSION
        || manifest.metadata.id != id
        || manifest.chunks.len() > MAX_CHUNKS
        || manifest.ended_ms > MAX_RECORDING_MS
    {
        return Err("Unsupported or invalid live recording manifest".into());
    }
    validate_metadata(&manifest.metadata)?;
    let mut validation = Validation::new(&manifest.metadata);
    let mut histories = vec![VecDeque::<RecordedSample>::new(); manifest.metadata.targets.len()];
    let mut summaries: Vec<BTreeMap<MetricKey, MetricAggregate>> =
        vec![BTreeMap::new(); histories.len()];
    let mut target_summaries: Vec<_> = (0..histories.len())
        .map(|target_index| TargetSummary {
            target_index,
            attempts: 0,
            errors: 0,
            start_ms: None,
            end_ms: None,
            metrics: Vec::new(),
        })
        .collect();
    let mut bytes_total = manifest_bytes.len() as u64;
    let mut digest = SourceDigestBuilder::default();
    digest.update(&manifest_bytes);
    for (sequence, receipt) in manifest.chunks.iter().enumerate() {
        if receipt.sequence != sequence
            || receipt.name != format!("chunk-{sequence:06}.json")
            || receipt.samples == 0
            || receipt.samples > MAX_CHUNK_SAMPLES
            || receipt.size_bytes > MAX_CHUNK_BYTES as u64
        {
            return Err("Invalid live recording chunk sequence or bounds".into());
        }
        bytes_total = bytes_total
            .checked_add(receipt.size_bytes)
            .ok_or("Live recording byte budget overflow")?;
        if bytes_total > MAX_RECORDING_BYTES {
            return Err("Live recording exceeds total byte budget".into());
        }
        let bytes = read_bounded(&directory.join(&receipt.name), MAX_CHUNK_BYTES)?;
        if bytes.len() as u64 != receipt.size_bytes
            || SourceDigest::hash_reader(bytes.as_slice(), MAX_CHUNK_BYTES as u64)?.to_hex()
                != receipt.sha256
        {
            return Err("Live recording chunk digest or size mismatch".into());
        }
        digest.update(&bytes);
        let samples: Vec<RecordedSample> = serde_json::from_slice(&bytes)
            .map_err(|error| format!("Invalid live recording chunk: {error}"))?;
        if samples.len() != receipt.samples {
            return Err("Live recording chunk sample count mismatch".into());
        }
        for sample in samples {
            validation.append(&manifest.metadata, &sample)?;
            let index = sample.target_index;
            let summary = &mut target_summaries[index];
            summary.attempts += 1;
            summary.errors += u64::from(sample.error.is_some());
            summary.start_ms.get_or_insert(sample.start_ms);
            summary.end_ms = Some(sample.end_ms);
            for row in &sample.metrics {
                let metric = summaries[index]
                    .entry(row.key.clone())
                    .or_insert(MetricAggregate {
                        key: row.key.clone(),
                        observed: 0,
                        minimum: row.value,
                        maximum: row.value,
                        mean: 0.0,
                        last: None,
                        last_end_ms: None,
                    });
                metric.observed += 1;
                metric.minimum = metric.minimum.min(row.value);
                metric.maximum = metric.maximum.max(row.value);
                metric.mean += (row.value as f64 - metric.mean) / metric.observed as f64;
                metric.last = Some(row.value);
                metric.last_end_ms = Some(sample.end_ms);
            }
            let history = &mut histories[index];
            let cutoff = sample.end_ms.saturating_sub(HISTORY_MS);
            // Raw meminfo belongs on disk, not 121 copies per device in RAM.
            // Retain it only on the actual latest attempt, including clearing
            // it when the newest attempt is a failure.
            if let Some(previous) = history.back_mut() {
                previous.raw = None;
            }
            history.push_back(sample);
            while history.len() > HISTORY_POINTS
                || history.front().is_some_and(|row| row.end_ms < cutoff)
            {
                history.pop_front();
            }
        }
    }
    if manifest.ended_ms < validation.end_ms {
        return Err("Live recording manifest ends before its evidence".into());
    }
    let final_cutoff = manifest.ended_ms.saturating_sub(HISTORY_MS);
    let targets = histories
        .into_iter()
        .enumerate()
        .map(|(index, mut samples)| {
            while samples.front().is_some_and(|row| row.end_ms < final_cutoff) {
                samples.pop_front();
            }
            TargetHistory {
                process: validation.targets[index].process.clone(),
                ended: validation.targets[index].ended,
                samples: samples.into(),
            }
        })
        .collect();
    for (index, summary) in target_summaries.iter_mut().enumerate() {
        summary.metrics = std::mem::take(&mut summaries[index])
            .into_values()
            .collect();
    }
    Ok(LoadedRecording {
        metadata: manifest.metadata,
        state: manifest.state,
        interrupted: manifest.state == RecordingState::Recording,
        ended_ms: manifest.ended_ms,
        targets,
        source_digest: digest.finish().to_hex(),
        summary: RecordingSummary {
            targets: target_summaries,
        },
    })
}

/// Bounded catalog discovery, not a shortcut around `load`'s digest validation.
pub fn list(root: &Path) -> Result<Vec<RecordingMetadata>, String> {
    if !root.exists() {
        return Ok(Vec::new());
    }
    check_root(root)?;
    let mut result = Vec::new();
    let mut entries = 0;
    for entry in fs::read_dir(root).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        entries += 1;
        if entries > MAX_RECORDINGS {
            return Err("Live recording catalog exceeds entry budget".into());
        }
        let id = entry.file_name().to_string_lossy().into_owned();
        validate_id(&id)?;
        check_directory(&entry.path())?;
        let bytes = read_bounded(&entry.path().join("manifest.json"), MAX_MANIFEST_BYTES)?;
        let manifest: Manifest =
            serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
        if manifest.schema_version != SCHEMA_VERSION || manifest.metadata.id != id {
            return Err("Invalid live recording catalog metadata".into());
        }
        validate_metadata(&manifest.metadata)?;
        result.push(manifest.metadata);
    }
    result.sort_by(|a, b| {
        b.created_unix_ms
            .cmp(&a.created_unix_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(result)
}

/// A minimized projection shared by desktop/CLI/MCP. It excludes raw text,
/// scenario/package/device identifiers and arbitrary OEM metric labels.
pub fn evidence(record: &LoadedRecording) -> Result<Value, String> {
    let mut retained = 0;
    let mut omitted = 0;
    let targets: Vec<_> = record.summary.targets.iter().map(|target| {
        let metrics: Vec<_> = target.metrics.iter().filter_map(|metric| {
            if !public_metric(&metric.key) || retained >= MAX_EVIDENCE_METRICS { omitted += 1; return None; }
            retained += 1;
            Some(json!({"metric":metric.key,"observed":metric.observed,"minimum":metric.minimum,"maximum":metric.maximum,"mean":metric.mean,"lastReported":metric.last,"lastReportedEndMs":metric.last_end_ms}))
        }).collect();
        json!({"targetIndex":target.target_index,"attempts":target.attempts,"errors":target.errors,"startMs":target.start_ms,"endMs":target.end_ms,"metrics":metrics})
    }).collect();
    let mut result = json!({
        "schema":"aps-memory-live-evidence-v1", "sourceDigest":record.source_digest,
        "state":record.state,"interrupted":record.interrupted,"endedMs":record.ended_ms,
        "samplingIntervalMs":record.metadata.sample_interval_ms,"targets":targets,
        "omittedMetricGroups":omitted,"retainedMetricGroups":retained,
        "limits":{"maximumDurationMs":MAX_RECORDING_MS,"maximumBytes":MAX_RECORDING_BYTES,"maximumAttempts":MAX_ATTEMPTS,"maximumProjectedMetricGroups":MAX_EVIDENCE_METRICS},
        "limitations":["Committed observations only; reopening never resumes device collection.","Unavailable metrics remain absent; lastReported is not a current value or proof of release.","Not a leak, causal attribution, or optimization verdict. PSS/RSS/heap metrics must not be added.","Only canonical aggregate metric labels are projected; raw evidence and device/scenario identifiers are omitted. Content digests are retained, so this is not anonymous."]
    });
    let bytes = serde_json::to_vec(&result).map_err(|error| error.to_string())?;
    let digest = SourceDigest::hash_reader(bytes.as_slice(), MAX_EVIDENCE_BYTES as u64)?.to_hex();
    result["evidenceId"] = json!(format!("memory-live:{digest}"));
    if serde_json::to_vec(&result)
        .map_err(|error| error.to_string())?
        .len()
        > MAX_EVIDENCE_BYTES
    {
        return Err("Live recording evidence exceeds projection budget".into());
    }
    Ok(result)
}

fn public_metric(key: &MetricKey) -> bool {
    key.unit == MetricUnit::Kib
        && key.section == MetricSection::Summary
        && matches!(
            key.category.as_str(),
            "Total"
                | "Java Heap"
                | "Native Heap"
                | "Graphics"
                | "Code"
                | "Stack"
                | "Private Other"
                | "System"
                | "Unknown"
        )
        && matches!(key.measure.as_str(), "PSS" | "RSS" | "Swap PSS")
}
fn validate_metadata(metadata: &RecordingMetadata) -> Result<(), String> {
    validate_id(&metadata.id)?;
    checked_text(&metadata.scenario, 4096, true)?;
    if metadata.sample_interval_ms == 0
        || metadata.sample_interval_ms > 60_000
        || metadata.targets.is_empty()
        || metadata.targets.len() > MAX_TARGETS
    {
        return Err("Invalid live recording metadata bounds".into());
    }
    let mut targets = BTreeSet::new();
    for target in &metadata.targets {
        for text in [
            &target.serial,
            &target.device_name,
            &target.process_name,
            &target.package_name,
        ] {
            checked_text(text, 256, false)?;
        }
        if target.serial.chars().any(char::is_whitespace)
            || target.pid == 0
            || target.pid > i32::MAX as u32
            || !targets.insert((&target.serial, target.pid))
        {
            return Err("Invalid or duplicate live recording target".into());
        }
        if let Some(app_info) = &target.app_info {
            validate_application_info(app_info)?;
        }
    }
    Ok(())
}
fn validate_application_info(info: &ApplicationInfo) -> Result<(), String> {
    if !(1..=MAX_UNIX_MS).contains(&info.observed_unix_ms) {
        return Err("Invalid live recording application observation time".into());
    }
    for value in [
        &info.version_name,
        &info.min_sdk,
        &info.target_sdk,
        &info.first_install_time,
        &info.last_update_time,
    ]
    .into_iter()
    .flatten()
    {
        checked_text(value, MAX_APP_INFO_TEXT, false)?;
    }
    if let Some(error) = &info.error {
        checked_text(error, MAX_APP_INFO_ERROR, false)?;
        if info.version_name.is_some()
            || info.version_code.is_some()
            || info.min_sdk.is_some()
            || info.target_sdk.is_some()
            || info.debuggable.is_some()
            || info.first_install_time.is_some()
            || info.last_update_time.is_some()
        {
            return Err("Application info error cannot contain application data".into());
        }
    }
    Ok(())
}
fn validate_sample(metadata: &RecordingMetadata, row: &RecordedSample) -> Result<(), String> {
    let target = metadata
        .targets
        .get(row.target_index)
        .ok_or("Unknown live recording target")?;
    if row.start_ms > row.end_ms
        || row.metrics.len() > MAX_METRICS
        || row.accounting.len() > MAX_METRICS
    {
        return Err("Invalid live recording sample bounds".into());
    }
    if let Some(process) = &row.process {
        process.identity()?;
        if process.serial != target.serial
            || process.pid != target.pid
            || process.process_name != target.process_name
            || process.package_name != target.package_name
        {
            return Err("Live recording identity does not match its target".into());
        }
    }
    if let Some(error) = &row.error {
        checked_text(error, 4096, true)?;
        if !row.metrics.is_empty() || !row.accounting.is_empty() || row.raw.is_some() {
            return Err("Failed live observation cannot contain measurements".into());
        }
    } else {
        if row.process.is_none() || row.raw.is_none() || row.segment_ended {
            return Err(
                "Successful live observation requires verified process and raw evidence".into(),
            );
        }
    }
    if row.segment_ended && row.error.is_none() {
        return Err("Ended live segment requires an explicit reason".into());
    }
    if row.process.is_none() && !row.segment_ended {
        return Err("Unverified identity must end the observation segment".into());
    }
    if let Some(raw) = &row.raw {
        checked_text(raw, MAX_RAW_BYTES, true)?;
    }
    let mut keys = BTreeSet::new();
    for metric in &row.metrics {
        checked_text(&metric.key.category, 256, false)?;
        checked_text(&metric.key.measure, 256, false)?;
        if !keys.insert(&metric.key) {
            return Err("Duplicate metric in live observation".into());
        }
    }
    for key in &row.accounting {
        if !keys.contains(key)
            || key.unit != MetricUnit::Kib
            || key.measure != "PSS"
            || key.category == "Total"
            || !matches!(key.section, MetricSection::Summary | MetricSection::Detail)
        {
            return Err("Invalid live recording accounting membership".into());
        }
    }
    Ok(())
}
fn checked_text(value: &str, limit: usize, multiline: bool) -> Result<(), String> {
    if value.is_empty()
        || value.len() > limit
        || value
            .chars()
            .any(|c| c.is_control() && !(multiline && matches!(c, '\n' | '\r' | '\t')))
    {
        return Err(
            "Live recording text is empty, oversized or contains control characters".into(),
        );
    }
    Ok(())
}
fn validate_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("Invalid live recording ID".into());
    }
    Ok(())
}
fn check_components(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("Live recordings require an absolute application directory".into());
    }
    let mut prefix = PathBuf::new();
    for part in path.components() {
        if matches!(part, Component::ParentDir | Component::CurDir) {
            return Err("Live recording path contains traversal".into());
        }
        prefix.push(part.as_os_str());
        match fs::symlink_metadata(&prefix) {
            Ok(metadata) if metadata.is_symlink() => {
                return Err("Live recording path must not traverse symlinks".into());
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}
fn ensure_root(root: &Path) -> Result<(), String> {
    check_components(root)?;
    aps_platform::create_private_directory(root).map_err(|error| error.to_string())?;
    check_directory(root)
}
fn check_root(root: &Path) -> Result<(), String> {
    check_components(root)?;
    check_directory(root)
}
fn check_directory(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_dir() || meta.is_symlink() {
        return Err("Live recording directory is not a real directory".into());
    }
    Ok(())
}
fn check_regular(path: &Path, limit: u64) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.is_symlink() || meta.len() > limit {
        return Err("Live recording source is not a bounded regular file".into());
    }
    Ok(())
}
fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    check_regular(path, limit as u64)?;
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let before = file.metadata().map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    check_regular(path, limit as u64)?;
    let after = fs::metadata(path).map_err(|e| e.to_string())?;
    let handle = file.metadata().map_err(|e| e.to_string())?;
    if bytes.len() > limit
        || before.len() != bytes.len() as u64
        || before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
        || before.modified().ok() != handle.modified().ok()
    {
        return Err("Live recording source changed during read".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.ino() != after.ino()
            || before.dev() != after.dev()
            || before.ino() != handle.ino()
        {
            return Err("Live recording source identity changed during read".into());
        }
    }
    Ok(bytes)
}
fn publish_chunk(directory: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    check_directory(directory)?;
    let staging = aps_platform::TempWorkspace::create(directory).map_err(|e| e.to_string())?;
    let path = staging.path().join("chunk.json");
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path).map_err(|e| e.to_string())?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())?;
    drop(file);
    fs::hard_link(&path, directory.join(name)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;
