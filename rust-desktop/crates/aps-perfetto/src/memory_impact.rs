//! Memory and waiting evidence in a bounded half-open window of a single trace.
//! Process evidence is scoped by UPID, never PID or a name. Machine signals
//! are context, not attribution to the selected process; overlap is not cause.
use super::*;

const LIMIT: usize = 100;
const TARGET_LIMIT: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryImpactTarget {
    pub upid: u64,
    pub pid: u32,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryImpactTargets {
    pub start_ns: i64,
    pub end_ns: i64,
    pub targets: Vec<MemoryImpactTarget>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImpactKind {
    GarbageCollection,
    ProcessReclaim,
    SystemReclaim,
    PageFault,
    Runnable,
    IoWait,
    LockWait,
    OtherWait,
    SystemIo,
    MainRunning,
    ActualFrame,
}

impl ImpactKind {
    const ALL: [Self; 11] = [
        Self::GarbageCollection,
        Self::ProcessReclaim,
        Self::SystemReclaim,
        Self::PageFault,
        Self::Runnable,
        Self::IoWait,
        Self::LockWait,
        Self::OtherWait,
        Self::SystemIo,
        Self::MainRunning,
        Self::ActualFrame,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImpactCoverage {
    /// No positive evidence for this signal's scope in this trace. This does
    /// not distinguish an absent probe, loss, or no events during recording.
    Unavailable,
    /// The same signal/scope (or scheduler evidence for runnable/other wait)
    /// was observed in the trace but has no recorded event in this window.
    NoEventsInWindow,
    Observed,
    /// The per-signal row budget was exceeded.
    Truncated,
    /// Recorded events remain visible, but known loss/open frames block completeness.
    Incomplete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpactEvent {
    pub start_ns: i64,
    /// Equal to start_ns for a point event. Open slices are not assigned durations.
    pub end_ns: i64,
    pub label: Option<String>,
}

impl ImpactEvent {
    /// Temporal overlap only, not a causal finding. Intervals are half-open;
    /// point events at an interval's exclusive end do not intersect it.
    pub fn overlaps(&self, other: &Self) -> bool {
        match (self.start_ns == self.end_ns, other.start_ns == other.end_ns) {
            (true, true) => self.start_ns == other.start_ns,
            (true, false) => other.start_ns <= self.start_ns && self.start_ns < other.end_ns,
            (false, true) => self.start_ns <= other.start_ns && other.start_ns < self.end_ns,
            (false, false) => self.start_ns < other.end_ns && other.start_ns < self.end_ns,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpactSignal {
    pub kind: ImpactKind,
    pub coverage: ImpactCoverage,
    pub events: Vec<ImpactEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryImpactReport {
    pub source_digest: SourceDigest,
    pub upid: u64,
    pub start_ns: i64,
    pub end_ns: i64,
    pub signals: Vec<ImpactSignal>,
}

impl TraceSession {
    pub fn memory_impact_targets(
        &self,
        cancel: &CancellationToken,
    ) -> Result<MemoryImpactTargets, PerfettoError> {
        self.memory_impact_targets_for_pid(None, cancel)
    }

    pub fn memory_impact_targets_for_pid(
        &self,
        pid: Option<u32>,
        cancel: &CancellationToken,
    ) -> Result<MemoryImpactTargets, PerfettoError> {
        if pid == Some(0) {
            return Err(PerfettoError::InvalidPage);
        }
        self.prepare(cancel)?;
        let pid_filter = pid
            .map(|pid| format!(" AND pid = {pid}"))
            .unwrap_or_default();
        let rows = self.run_sql(
            &format!(
                "SELECT trace_start() AS start_ns, trace_end() AS end_ns, NULL AS upid,                         NULL AS pid, NULL AS name
                 UNION ALL
                 SELECT NULL,NULL,upid,pid,
                        CASE WHEN name IS NULL THEN NULL ELSE hex(CAST(substr(name,1,256) AS BLOB)) END
                 FROM (SELECT upid,pid,name FROM process WHERE upid>0 AND pid>0{pid_filter} ORDER BY upid LIMIT {})
                 ORDER BY upid",
                TARGET_LIMIT + 1
            ),
            &["start_ns", "end_ns", "upid", "pid", "name"],
            TARGET_LIMIT + 2,
            cancel,
        )?.rows;
        let first = rows.first().ok_or(PerfettoError::InvalidResult)?;
        let start_ns: i64 = number(&first[0])?;
        let end_ns: i64 = number(&first[1])?;
        if end_ns.checked_sub(start_ns).is_none_or(|width| width < 0) {
            return Err(PerfettoError::InvalidResult);
        }
        let truncated = rows.len() > TARGET_LIMIT + 1;
        let targets = rows
            .into_iter()
            .skip(1)
            .take(TARGET_LIMIT)
            .map(|row| {
                Ok(MemoryImpactTarget {
                    upid: number(&row[2])?,
                    pid: number(&row[3])?,
                    name: label(&row[4])?,
                })
            })
            .collect::<Result<_, PerfettoError>>()?;
        Ok(MemoryImpactTargets {
            start_ns,
            end_ns,
            targets,
            truncated,
        })
    }

    /// Query one exact UPID in one trace's own clock. Caller must not pass host
    /// clock values without an independently proven mapping.
    pub fn memory_impact(
        &self,
        upid: u64,
        start_ns: i64,
        end_ns: i64,
        cancel: &CancellationToken,
    ) -> Result<MemoryImpactReport, PerfettoError> {
        if upid == 0
            || upid > i64::MAX as u64
            || end_ns.checked_sub(start_ns).is_none_or(|width| width <= 0)
        {
            return Err(PerfettoError::InvalidPage);
        }
        self.prepare(cancel)?;
        let rows = self
            .run_sql(
                &format!(
                    include_str!("memory_impact.sql"),
                    upid = upid,
                    start = start_ns,
                    end = end_ns,
                    limit = LIMIT + 1
                ),
                &["kind", "start_ns", "end_ns", "label"],
                ImpactKind::ALL.len() * (LIMIT + 2) + 1,
                cancel,
            )?
            .rows;
        let mut report = decode_report(self.digest, upid, start_ns, end_ns, rows)?;
        let quality=self.run_sql(&format!("SELECT
          EXISTS(SELECT 1 FROM stats WHERE value>0 AND (
            (name GLOB 'traced_buf_*' AND severity IN ('error','data_loss')) OR
            name IN ('traced_buf_chunks_discarded','traced_buf_chunks_overwritten'))) AS buffer_loss,
          EXISTS(SELECT 1 FROM stats WHERE value>0 AND
            (name='systrace_parse_failure' OR (name GLOB 'ftrace_*' AND severity IN ('error','data_loss')))) AS ftrace_loss,
          EXISTS(SELECT 1 FROM stats WHERE value>0 AND name='frame_timeline_event_parser_errors') OR
          EXISTS(SELECT 1 FROM actual_frame_timeline_slice WHERE upid={upid} AND ts<{end_ns}
            AND (dur<0 OR (dur=0 AND ts>={start_ns}))) AS frame_loss"),
            &["buffer_loss","ftrace_loss","frame_loss"],1,cancel)?;
        let quality = quality.rows.first().ok_or(PerfettoError::InvalidResult)?;
        for signal in &mut report.signals {
            let loss = number::<u8>(&quality[0])? != 0
                || if signal.kind == ImpactKind::ActualFrame {
                    number::<u8>(&quality[2])? != 0
                } else {
                    number::<u8>(&quality[1])? != 0
                };
            if loss {
                signal.coverage = ImpactCoverage::Incomplete;
            }
        }
        Ok(report)
    }
}

fn number<T: std::str::FromStr>(s: &str) -> Result<T, PerfettoError> {
    s.parse().map_err(|_| PerfettoError::InvalidResult)
}

fn label(s: &str) -> Result<Option<String>, PerfettoError> {
    if s == "[NULL]" {
        Ok(None)
    } else {
        Ok(Some(
            decode_hex(s)?
                .chars()
                .map(|ch| if ch.is_control() { '\u{fffd}' } else { ch })
                .collect(),
        ))
    }
}

fn decode_report(
    source_digest: SourceDigest,
    upid: u64,
    start_ns: i64,
    end_ns: i64,
    rows: Vec<Vec<String>>,
) -> Result<MemoryImpactReport, PerfettoError> {
    let mut rows = rows.into_iter();
    let first = rows.next().ok_or(PerfettoError::InvalidPage)?;
    // No selected process/window => no metadata marker.
    if first[0] != "-1" {
        return Err(PerfettoError::InvalidResult);
    }
    let mut signals: Vec<_> = ImpactKind::ALL
        .into_iter()
        .map(|kind| ImpactSignal {
            kind,
            coverage: ImpactCoverage::Unavailable,
            events: Vec::new(),
        })
        .collect();
    for row in rows {
        let signal = signals
            .get_mut(number::<usize>(&row[0])?)
            .ok_or(PerfettoError::InvalidResult)?;
        if row[1] == "[NULL]" {
            if signal.coverage != ImpactCoverage::Unavailable {
                return Err(PerfettoError::InvalidResult);
            }
            signal.coverage = ImpactCoverage::NoEventsInWindow;
            continue;
        }
        let start = number::<i64>(&row[1])?;
        let end = number::<i64>(&row[2])?;
        if start < start_ns
            || start >= end_ns
            || end > end_ns
            || end < start
            || signal.coverage == ImpactCoverage::Unavailable
        {
            return Err(PerfettoError::InvalidResult);
        }
        if signal.events.len() == LIMIT {
            signal.coverage = ImpactCoverage::Truncated;
            continue;
        }
        signal.coverage = ImpactCoverage::Observed;
        signal.events.push(ImpactEvent {
            start_ns: start,
            end_ns: end,
            label: label(&row[3])?,
        });
    }
    Ok(MemoryImpactReport {
        source_digest,
        upid,
        start_ns,
        end_ns,
        signals,
    })
}
