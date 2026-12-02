//! Trace-local SurfaceFlinger layer and buffer-submission observations.
//! Owner UID comes from a layer snapshot, not the transaction submitter.
//! UID can be shared. Buffer submissions are neither allocations nor releases.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
pub mod fixture;

const EVENT_LIMIT: usize = 2_500;

// Pure Winscope traces can have zero Trace Processor trace bounds: those
// tables are not part of the standard trace_start()/trace_end() computation.
const GRAPHICS_BOUNDS: &str = "
SELECT MIN(ts) AS lo, MAX(ts) AS hi FROM (
  SELECT ts FROM surfaceflinger_layers_snapshot WHERE has_invalid_elapsed_ts = 0
  UNION ALL SELECT ts FROM surfaceflinger_transactions
)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphicsCoverage {
    pub layer_snapshots_in_trace: bool,
    pub transactions_in_trace: bool,
    /// Includes snapshot loss and any positive Trace Processor loss/errors.
    /// False means no detected loss, not proven completeness.
    pub detected_loss: bool,
    pub event_limit_reached: bool,
    pub ambiguous_source: bool,
    /// Epochs with no owner, conflicting owners, or a same-timestamp boundary.
    pub unattributed_epochs: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerObservation {
    pub layer_id: u32,
    /// Per-layer ordinal within only this result's window.
    pub epoch: u32,
    pub name: String,
    pub first_seen_ns: i64,
    pub last_seen_ns: i64,
    pub create_ns: Option<i64>,
    pub destroy_ns: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferObservation {
    pub buffer_id: u64,
    pub layer_id: u32,
    pub layer_epoch: u32,
    pub submitted_ns: i64,
    /// ID also observed on a different layer ID in this window. Not proof of
    /// simultaneous ownership or sharing, and never counted as extra bytes.
    pub seen_on_other_layer: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphicsMemoryReport {
    pub source_digest: SourceDigest,
    pub owner_uid: u32,
    pub start_ns: i64,
    pub end_ns: i64,
    pub coverage: GraphicsCoverage,
    pub layers: Vec<LayerObservation>,
    pub buffer_submissions: Vec<BufferObservation>,
    pub distinct_submitted_buffer_ids: usize,
}

impl TraceSession {
    /// Native graphics-only bounds, as a half-open window including the last
    /// recorded event. None means no usable timestamp, not no graphics activity.
    pub fn graphics_memory_bounds(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Option<(i64, i64)>, PerfettoError> {
        self.prepare(cancel)?;
        let table = self.run_sql(GRAPHICS_BOUNDS, &["lo", "hi"], 1, cancel)?;
        let row = table.rows.first().ok_or(PerfettoError::InvalidResult)?;
        match (optional::<i64>(&row[0])?, optional::<i64>(&row[1])?) {
            (None, None) => Ok(None),
            (Some(lo), Some(hi)) if lo <= hi => Ok(Some((
                lo,
                hi.checked_add(1).ok_or(PerfettoError::InvalidResult)?,
            ))),
            _ => Err(PerfettoError::InvalidResult),
        }
    }

    /// Query an Android owner UID in a single trace clock and half-open window.
    pub fn graphics_memory(
        &self,
        owner_uid: u32,
        start_ns: i64,
        end_ns: i64,
        cancel: &CancellationToken,
    ) -> Result<GraphicsMemoryReport, PerfettoError> {
        if end_ns.checked_sub(start_ns).is_none_or(|width| width <= 0) {
            return Err(PerfettoError::InvalidPage);
        }
        self.prepare(cancel)?;
        let table = self.run_sql(
            &format!(
                include_str!("graphics_memory.sql"),
                bounds = GRAPHICS_BOUNDS,
                start = start_ns,
                end = end_ns,
                limit = EVENT_LIMIT + 1,
            ),
            &["kind", "ts", "layer", "value", "label", "row_id"],
            EVENT_LIMIT + 2,
            cancel,
        )?;
        decode(self.digest, owner_uid, start_ns, end_ns, table.rows)
    }
}

#[derive(Default)]
struct Epoch {
    ordinal: u32,
    create: Option<i64>,
    destroy: Option<i64>,
    snapshots: Vec<(i64, Option<u32>, String)>,
    buffers: Vec<(i64, u64)>,
}

impl Epoch {
    fn has_events(&self) -> bool {
        self.create.is_some()
            || self.destroy.is_some()
            || !self.snapshots.is_empty()
            || !self.buffers.is_empty()
    }

    fn has_tied_boundary(&self) -> bool {
        self.create.is_some() && self.create == self.destroy
            || self
                .snapshots
                .iter()
                .map(|snapshot| snapshot.0)
                .chain(self.buffers.iter().map(|buffer| buffer.0))
                .any(|ts| self.create == Some(ts) || self.destroy == Some(ts))
    }
}

fn number<T: std::str::FromStr>(input: &str) -> Result<T, PerfettoError> {
    input.parse().map_err(|_| PerfettoError::InvalidResult)
}

fn optional<T: std::str::FromStr>(input: &str) -> Result<Option<T>, PerfettoError> {
    (input != "[NULL]").then(|| number(input)).transpose()
}

fn flag(input: &str) -> Result<bool, PerfettoError> {
    match input {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(PerfettoError::InvalidResult),
    }
}

fn decode(
    source_digest: SourceDigest,
    owner_uid: u32,
    start_ns: i64,
    end_ns: i64,
    rows: Vec<Vec<String>>,
) -> Result<GraphicsMemoryReport, PerfettoError> {
    let first = rows.first().ok_or(PerfettoError::InvalidPage)?;
    if first[0] != "-1" {
        return Err(PerfettoError::InvalidResult);
    }
    let mut coverage = GraphicsCoverage {
        layer_snapshots_in_trace: flag(&first[1])?,
        transactions_in_trace: flag(&first[2])?,
        detected_loss: flag(&first[3])?,
        event_limit_reached: rows.len() > EVENT_LIMIT + 1,
        ambiguous_source: flag(&first[5])?,
        unattributed_epochs: 0,
    };
    let mut by_layer: BTreeMap<u32, Vec<Epoch>> = BTreeMap::new();
    let mut buffer_layers: BTreeMap<u64, BTreeSet<u32>> = BTreeMap::new();
    let associations_safe = coverage.transactions_in_trace
        && !coverage.detected_loss
        && !coverage.event_limit_reached
        && !coverage.ambiguous_source;
    for row in rows.iter().skip(1).take(EVENT_LIMIT) {
        let kind: u8 = number(&row[0])?;
        let ts: i64 = number(&row[1])?;
        let layer_id: u32 = number(&row[2])?;
        if !(start_ns..end_ns).contains(&ts) || layer_id == 0 {
            return Err(PerfettoError::InvalidResult);
        }
        let epochs = by_layer.entry(layer_id).or_default();
        if epochs
            .last()
            .is_none_or(|epoch| epoch.destroy.is_some() || (kind == 0 && epoch.has_events()))
        {
            epochs.push(Epoch {
                ordinal: epochs.len() as u32 + 1,
                ..Epoch::default()
            });
        }
        let epoch = epochs.last_mut().ok_or(PerfettoError::InvalidResult)?;
        match kind {
            0 => epoch.create = Some(ts),
            1 => epoch
                .snapshots
                .push((ts, optional(&row[3])?, decode_hex(&row[4])?)),
            2 => {
                // Perfetto's SQL integer representation preserves uint64 bits.
                let id = number::<i64>(&row[3])? as u64;
                epoch.buffers.push((ts, id));
                buffer_layers.entry(id).or_default().insert(layer_id);
            }
            3 => epoch.destroy = Some(ts),
            _ => return Err(PerfettoError::InvalidResult),
        }
    }
    let mut layers = Vec::new();
    let mut buffer_submissions = Vec::new();
    let mut distinct_buffers = BTreeSet::new();
    for (layer_id, epochs) in by_layer {
        for epoch in epochs {
            let owners: BTreeSet<_> = epoch.snapshots.iter().map(|row| row.1).collect();
            if !associations_safe {
                // Loss may hide reuse: don't combine even a pair of snapshots.
                for (ts, _, name) in epoch.snapshots.iter().filter(|s| s.1 == Some(owner_uid)) {
                    layers.push(LayerObservation {
                        layer_id,
                        epoch: 0,
                        name: clean_label(name),
                        first_seen_ns: *ts,
                        last_seen_ns: *ts,
                        create_ns: None,
                        destroy_ns: None,
                    });
                }
                continue;
            }
            if owners.len() != 1 || owners.contains(&None) || epoch.has_tied_boundary() {
                coverage.unattributed_epochs += 1;
                continue;
            }
            if !owners.contains(&Some(owner_uid)) {
                continue;
            }
            let first = &epoch.snapshots[0];
            let last = epoch.snapshots.last().ok_or(PerfettoError::InvalidResult)?;
            layers.push(LayerObservation {
                layer_id,
                epoch: epoch.ordinal,
                name: clean_label(&last.2),
                first_seen_ns: first.0,
                last_seen_ns: last.0,
                create_ns: epoch.create,
                destroy_ns: epoch.destroy,
            });
            for (ts, id) in epoch.buffers {
                if (epoch.create.is_none() && ts < first.0)
                    || (epoch.destroy.is_none() && ts > last.0)
                {
                    // Without a boundary, don't extrapolate ownership beyond
                    // the directly observed scope of the epoch.
                    continue;
                }
                distinct_buffers.insert(id);
                buffer_submissions.push(BufferObservation {
                    buffer_id: id,
                    layer_id,
                    layer_epoch: epoch.ordinal,
                    submitted_ns: ts,
                    seen_on_other_layer: buffer_layers[&id].len() > 1,
                });
            }
        }
    }
    buffer_submissions.sort_by_key(|event| (event.submitted_ns, event.layer_id));
    Ok(GraphicsMemoryReport {
        source_digest,
        owner_uid,
        start_ns,
        end_ns,
        coverage,
        layers,
        buffer_submissions,
        distinct_submitted_buffer_ids: distinct_buffers.len(),
    })
}

fn clean_label(input: &str) -> String {
    input
        .chars()
        .map(|ch| if ch.is_control() { '\u{fffd}' } else { ch })
        .collect()
}
