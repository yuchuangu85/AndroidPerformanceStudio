//! Allocation churn and independent guardrails from one target UPID and trace
//! clock. The caller proves that an artifact, process and selected interval
//! belong to the intended test round; an offline filename cannot do that.
use super::*;
use crate::heap_profile::{HeapAllocationRate, HeapProfileWindow};
use std::collections::{BTreeMap, BTreeSet};

const GC_LIMIT: usize = 4_096;
// Stay within the trace processor CSV byte budget even for maximum labels.
const FRAME_LIMIT: usize = 3_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetestMetric<T> {
    Observed(T),
    /// No qualifying observation; absence is not zero.
    Unavailable,
    /// Known loss, open/malformed evidence, or a bounded query limit.
    Incomplete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetestGc {
    /// Number of complete, target-scoped top-level concurrent ART GC slices
    /// overlapping the window. Zero means none recorded in the window while
    /// the same UPID is known to have reported complete GC elsewhere.
    pub events: u64,
    /// Time covered by the union of recorded GC spans inside the window.
    /// This is not stop-the-world time and is not added to frame duration.
    pub covered_ns: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetestFrames {
    /// Exact observed layer name; no pooling across layers or guessed renames.
    pub layer_name: String,
    /// Completed actual FrameTimeline surface records fully inside the
    /// window, excluding records labeled dropped.
    pub frames: u64,
    pub dropped_frames: u64,
    /// Nearest-rank P95 of observed actual frame durations, not UI-thread time.
    pub p95_duration_ns: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryRetestEvidence {
    pub source_digest: SourceDigest,
    pub upid: u64,
    pub pid: u32,
    pub process_name: Option<String>,
    pub start_ns: i64,
    pub end_ns: i64,
    pub allocations: RetestMetric<Vec<HeapAllocationRate>>,
    pub gc: RetestMetric<RetestGc>,
    pub frames: RetestMetric<Vec<RetestFrames>>,
}

const TRACE_LOSS: &str = "
    name GLOB 'traced_buf_*' AND (
        severity IN ('data_loss','error') OR
        name IN ('traced_buf_chunks_discarded','traced_buf_chunks_overwritten')
    )
";

impl TraceSession {
    /// Compute only separate measures of sampled allocation, concurrent GC
    /// and actual frames. Does not synchronize to a diagnostic host phase,
    /// prove device/build provenance, or assert a causal effect.
    pub fn memory_retest(
        &self,
        upid: u64,
        start_ns: i64,
        end_ns: i64,
        cancel: &CancellationToken,
    ) -> Result<MemoryRetestEvidence, PerfettoError> {
        if upid == 0 || upid > u64::from(u32::MAX) || start_ns < 0 || end_ns <= start_ns {
            return Err(PerfettoError::InvalidPage);
        }
        self.prepare(cancel)?;
        let target = self.run_sql(
            &format!(
                "SELECT pid,
                        hex(CAST(substr(COALESCE(NULLIF(cmdline,''),name),1,256) AS BLOB)) AS process_name,
                        EXISTS(SELECT 1 FROM stats WHERE value>0 AND (
                            ({TRACE_LOSS}) OR name='systrace_parse_failure' OR
                            (name GLOB 'ftrace_*' AND severity IN ('data_loss','error'))
                        )) AS gc_loss,
                        EXISTS(SELECT 1 FROM stats WHERE value>0 AND (
                            ({TRACE_LOSS}) OR name='frame_timeline_event_parser_errors'
                        )) AS frame_loss
                 FROM process WHERE upid={upid} AND pid>0
                   AND {start_ns}>=trace_start() AND {end_ns}<=trace_end()
                   AND (start_ts IS NULL OR start_ts<={start_ns})
                   AND (end_ts IS NULL OR end_ts>={end_ns})
                   AND (SELECT COUNT(*) FROM machine)<=1",
            ),
            &["pid", "process_name", "gc_loss", "frame_loss"],
            1,
            cancel,
        )?;
        let row = target.rows.first().ok_or(PerfettoError::InvalidPage)?;
        let pid = number(&row[0])?;
        let process_name = match row[1].as_str() {
            "[NULL]" | "" => None,
            encoded => Some(decode_hex(encoded)?),
        };
        let gc = if flag(&row[2])? {
            RetestMetric::Incomplete
        } else {
            self.retest_gc(upid, start_ns, end_ns, cancel)?
        };
        let frames = if flag(&row[3])? {
            RetestMetric::Incomplete
        } else {
            self.retest_frames(upid, start_ns, end_ns, cancel)?
        };
        let allocations =
            self.heap_allocation_rates(upid, HeapProfileWindow { start_ns, end_ns }, cancel)?;
        let allocations = if allocations.truncated || allocations.detected_loss {
            RetestMetric::Incomplete
        } else if allocations.rows.is_empty() {
            RetestMetric::Unavailable
        } else {
            RetestMetric::Observed(allocations.rows)
        };
        Ok(MemoryRetestEvidence {
            source_digest: self.digest,
            upid,
            pid,
            process_name,
            start_ns,
            end_ns,
            allocations,
            gc,
            frames,
        })
    }

    fn retest_gc(
        &self,
        upid: u64,
        start_ns: i64,
        end_ns: i64,
        cancel: &CancellationToken,
    ) -> Result<RetestMetric<RetestGc>, PerfettoError> {
        // Same observed GC slice definition as memory_impact. Unlike the UI
        // preview, this measures the full bounded query, with explicit loss and
        // malformed/open slices blocking an interpretation.
        let table = self.run_sql(
            &format!(
                "WITH gc AS (
                   SELECT s.ts,s.dur FROM slice s
                   JOIN thread_track tr ON tr.id=s.track_id
                   JOIN thread th ON th.utid=tr.utid
                   WHERE th.upid={upid} AND s.depth=0 AND s.name GLOB '*concurrent*GC'
                 ), window_rows AS (
                   SELECT ts,dur FROM gc WHERE ts<{end_ns} AND (
                     dur<0 OR (dur=0 AND ts>={start_ns}) OR (dur>0 AND ts+dur>{start_ns})
                   ) ORDER BY ts,dur LIMIT {limit}
                 )
                 SELECT 0 AS kind, EXISTS(SELECT 1 FROM gc WHERE dur>0) AS ts,0 AS dur
                 UNION ALL
                 SELECT 1,ts,dur FROM window_rows ORDER BY kind,ts,dur",
                limit = GC_LIMIT + 1,
            ),
            &["kind", "ts", "dur"],
            GC_LIMIT + 2,
            cancel,
        )?;
        if table.rows.len() > GC_LIMIT + 1 {
            return Ok(RetestMetric::Incomplete);
        }
        let mut rows = table.rows.into_iter();
        let header = rows.next().ok_or(PerfettoError::InvalidResult)?;
        if header[0] != "0" {
            return Err(PerfettoError::InvalidResult);
        }
        let recorded = flag(&header[1])?;
        let mut spans = Vec::new();
        for row in rows {
            let (ts, dur) = (number::<i64>(&row[1])?, number::<i64>(&row[2])?);
            if dur <= 0 || ts.checked_add(dur).is_none() {
                return Ok(RetestMetric::Incomplete);
            }
            let start = ts.max(start_ns);
            let end = (ts + dur).min(end_ns);
            if start >= end {
                return Err(PerfettoError::InvalidResult);
            }
            spans.push((start, end));
        }
        if !recorded {
            return Ok(RetestMetric::Unavailable);
        }
        let events = spans.len() as u64;
        let mut covered_ns = 0_u64;
        let mut covered_end = start_ns;
        for (start, end) in spans {
            if end > covered_end {
                covered_ns += (end - start.max(covered_end)) as u64;
                covered_end = end;
            }
        }
        Ok(RetestMetric::Observed(RetestGc { events, covered_ns }))
    }

    fn retest_frames(
        &self,
        upid: u64,
        start_ns: i64,
        end_ns: i64,
        cancel: &CancellationToken,
    ) -> Result<RetestMetric<Vec<RetestFrames>>, PerfettoError> {
        let table = self.run_sql(
            &format!(
                "SELECT dur,display_frame_token,surface_frame_token,
                        CASE WHEN length(CAST(layer_name AS BLOB)) BETWEEN 1 AND 512
                             THEN hex(CAST(layer_name AS BLOB)) END AS layer,
                        present_type='Dropped Frame' AS dropped
                 FROM actual_frame_timeline_slice
                 WHERE upid={upid} AND ts>={start_ns} AND ts<{end_ns}
                   AND (dur<=0 OR dur<={end_ns}-ts)
                 ORDER BY ts,id LIMIT {limit}",
                limit = FRAME_LIMIT + 1,
            ),
            &[
                "dur",
                "display_frame_token",
                "surface_frame_token",
                "layer",
                "dropped",
            ],
            FRAME_LIMIT + 1,
            cancel,
        )?;
        if table.rows.len() > FRAME_LIMIT {
            return Ok(RetestMetric::Incomplete);
        }
        decode_frames(table.rows)
    }
}

fn decode_frames(rows: Vec<Vec<String>>) -> Result<RetestMetric<Vec<RetestFrames>>, PerfettoError> {
    #[derive(Default)]
    struct Layer {
        tokens: BTreeSet<(i64, i64)>,
        durations: Vec<u64>,
        dropped: u64,
    }
    let mut layers = BTreeMap::<String, Layer>::new();
    for row in rows {
        // A display timeline row is not a process surface record.
        if row[2] == "[NULL]" {
            continue;
        }
        if row[1] == "[NULL]" || row[3] == "[NULL]" {
            return Ok(RetestMetric::Incomplete);
        }
        let duration: i64 = number(&row[0])?;
        let token = (number::<i64>(&row[1])?, number::<i64>(&row[2])?);
        let layer = layers.entry(decode_hex(&row[3])?).or_default();
        if token.0 < 0 || token.1 < 0 || duration <= 0 || !layer.tokens.insert(token) {
            return Ok(RetestMetric::Incomplete);
        }
        if row[4] == "1" {
            layer.dropped += 1;
        } else {
            layer.durations.push(duration as u64);
        }
    }
    if layers.is_empty() {
        return Ok(RetestMetric::Unavailable);
    }
    let mut summaries = Vec::new();
    for (layer_name, mut layer) in layers {
        let count = layer.durations.len();
        if count == 0 {
            // No frame-duration guardrail is available for an all-dropped layer.
            return Ok(RetestMetric::Incomplete);
        }
        layer.durations.sort_unstable();
        summaries.push(RetestFrames {
            layer_name,
            frames: count as u64,
            dropped_frames: layer.dropped,
            p95_duration_ns: layer.durations[(count * 95).div_ceil(100) - 1],
        });
    }
    Ok(RetestMetric::Observed(summaries))
}

fn number<T: std::str::FromStr>(input: &str) -> Result<T, PerfettoError> {
    input.parse().map_err(|_| PerfettoError::InvalidResult)
}

fn flag(input: &str) -> Result<bool, PerfettoError> {
    match input {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(PerfettoError::InvalidResult),
    }
}
