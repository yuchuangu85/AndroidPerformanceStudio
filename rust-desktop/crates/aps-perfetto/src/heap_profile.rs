//! Bounded heapprofd projections shared by Native and ART. ART records
//! positive allocation samples, not exact allocations, GC or retained objects.
use super::*;
use std::collections::HashSet;
mod analysis;
pub use analysis::*;

pub const MAX_HEAP_STACK_FRAMES: usize = 128;
const MAX_STACK_TEXT: usize = 1_024;
const MAX_RATE_HEAPS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeapProfileKind {
    Native,
    Art,
}

impl HeapProfileKind {
    fn predicate(self) -> &'static str {
        match self {
            Self::Native => "a.heap_name != 'com.android.art'",
            Self::Art => "a.heap_name = 'com.android.art' AND a.count > 0 AND a.size > 0",
        }
    }
}

/// Half-open interval in this Trace Processor session's trace clock.
/// heapprofd rows are timestamped observations/deltas from aggregated dumps;
/// selecting a window does not recover individual allocation timestamps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeapProfileWindow {
    pub start_ns: i64,
    pub end_ns: i64,
}

impl HeapProfileWindow {
    fn valid(self) -> bool {
        self.start_ns >= 0 && self.end_ns > self.start_ns
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeapAllocationRate {
    pub heap_name: String,
    pub first_observation_ns: i64,
    pub last_observation_ns: i64,
    /// Positive sampled allocation deltas after the first observation.
    /// This is not net growth, retained memory, or classified PSS.
    pub allocated_bytes: u64,
}

impl HeapAllocationRate {
    pub fn bytes_per_second(&self) -> f64 {
        self.allocated_bytes as f64 * 1_000_000_000.0
            / (self.last_observation_ns - self.first_observation_ns) as f64
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeapAllocationRates {
    pub rows: Vec<HeapAllocationRate>,
    pub truncated: bool,
    /// Known profiler or trace-buffer loss blocks the estimate. Absence of
    /// detected loss is not proof that every allocation was covered.
    pub detected_loss: bool,
}

#[derive(Clone, Debug)]
pub struct HeapProfileRow {
    pub upid: u64,
    pub pid: u32,
    pub callsite_id: u64,
    pub heap_name: Option<String>,
    pub sample_rows: u64,
    /// Trace-clock timestamps of the selected dump rows, not individual
    /// allocation times or the full interval covered by a dump.
    pub first_observation_ns: Option<i64>,
    pub last_observation_ns: Option<i64>,
    pub allocated_count: i64,
    pub allocated_bytes: i64,
    pub net_count: i64,
    pub net_bytes: i64,
    pub leaf_frame: Option<String>,
}

#[derive(Clone, Debug)]
pub struct HeapProfilePage {
    pub kind: HeapProfileKind,
    pub source_digest: SourceDigest,
    pub rows: Vec<HeapProfileRow>,
    pub offset: usize,
    pub has_more: bool,
    pub window: Option<HeapProfileWindow>,
    // The public presentation rows must not independently authorize a stack
    // query. Freeze the identities actually selected by Trace Processor.
    stack_keys: Vec<(u64, u64, Option<String>)>,
    stack_source_digest: SourceDigest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedFramePosition {
    /// Trace symbolization file key, not a host file path.
    pub file: String,
    pub line: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeapStackFrame {
    pub callsite_id: u64,
    pub frame_id: Option<u64>,
    pub name: Option<String>,
    /// Trace-provided method symbol, not a re-traced name or verified source line.
    pub managed_method: Option<String>,
    /// Only a unique, non-inlined symbol for this exact frame. A consumer
    /// still has to verify the build, file identity and method body.
    pub managed_position: Option<ManagedFramePosition>,
    pub frame_kind: Option<String>,
    pub mapping_id: Option<u64>,
    pub module: Option<String>,
    pub build_id: Option<String>,
    pub relative_pc: Option<u64>,
    pub mapping_start: Option<u64>,
    pub mapping_end: Option<u64>,
    pub mapping_start_offset: Option<u64>,
    pub mapping_exact_offset: Option<u64>,
    pub mapping_load_bias: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeapStackCompleteness {
    Complete,
    Truncated,
    Missing,
    Invalid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeapCallstack {
    pub source_digest: SourceDigest,
    pub upid: u64,
    pub callsite_id: u64,
    /// Known frames from root to leaf; for truncated/invalid stacks, the first
    /// displayed frame might not be the real root.
    pub frames: Vec<HeapStackFrame>,
    pub completeness: HeapStackCompleteness,
}

impl TraceSession {
    /// Trace clock bounds, not the device or desktop wall/monotonic clock.
    pub fn heap_profile_window(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Option<HeapProfileWindow>, PerfettoError> {
        self.prepare(cancel)?;
        let bounds = self.run_sql(
            "SELECT start_ts AS start_ns,end_ts AS end_ns FROM trace_bounds",
            &["start_ns", "end_ns"],
            1,
            cancel,
        )?;
        let Some(row) = bounds.rows.first() else {
            return Ok(None);
        };
        let (Some(start_ns), Some(end_ns)) = (optional_number(row, 0)?, optional_number(row, 1)?)
        else {
            return Ok(None);
        };
        let window = HeapProfileWindow { start_ns, end_ns };
        Ok(window.valid().then_some(window))
    }

    pub fn heap_profile(
        &self,
        kind: HeapProfileKind,
        pid: Option<u32>,
        offset: usize,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Result<HeapProfilePage, PerfettoError> {
        self.heap_profile_in_window(kind, pid, None, None, offset, limit, cancel)
    }

    /// Estimate rates from the observed heapprofd dump deltas for one trace
    /// process instance. Requires two distinct dumps of the same heap; dumps
    /// with no changed callsites still establish a timestamp. The first dump's
    /// accounting start is unknown, so its bytes are omitted.
    /// The denominator is the observed span, not the requested window length.
    /// An empty result is unavailable evidence, not zero allocation activity.
    pub fn heap_allocation_rates(
        &self,
        upid: u64,
        window: HeapProfileWindow,
        cancel: &CancellationToken,
    ) -> Result<HeapAllocationRates, PerfettoError> {
        if upid == 0 || upid > u64::from(u32::MAX) || !window.valid() {
            return Err(PerfettoError::InvalidPage);
        }
        self.prepare(cancel)?;
        // Keep the quality check scoped to profiler and trace-buffer evidence,
        // not unrelated parser errors. Buffer loss cannot be assigned to a
        // particular heap, and profiler stats may be indexed by PID or UPID.
        let sql = format!(
            "WITH quality AS (
                SELECT EXISTS (SELECT 1 FROM stats WHERE value > 0 AND (
                    ((name GLOB 'heapprofd_*' OR name GLOB 'traced_buf_*')
                        AND severity IN ('error', 'data_loss'))
                    OR name IN ('traced_buf_chunks_discarded', 'traced_buf_chunks_overwritten')
                )) AS detected_loss
            ), dumps AS (
                SELECT DISTINCT COALESCE(heap_name, 'unknown') AS heap_name, ts_end AS ts
                FROM heap_profile
                WHERE upid = {upid} AND ts_end >= {start} AND ts_end < {end}
                      AND NOT (SELECT detected_loss FROM quality)
            ), span AS (
                SELECT heap_name, MIN(ts) AS first_ns, MAX(ts) AS last_ns
                FROM dumps GROUP BY heap_name HAVING MIN(ts) < MAX(ts)
            ), rates AS (
                SELECT d.heap_name, s.first_ns, s.last_ns, SUM(a.size) AS allocated_bytes
                FROM heap_profile_allocation a
                JOIN dumps d ON a.heap_name = d.heap_name AND a.ts = d.ts
                JOIN span s ON d.heap_name = s.heap_name AND d.ts > s.first_ns
                WHERE a.upid = {upid} AND a.ts >= {start} AND a.ts < {end}
                      AND a.count > 0 AND a.size > 0
                GROUP BY d.heap_name, s.first_ns, s.last_ns
                ORDER BY allocated_bytes DESC, d.heap_name LIMIT {limit}
            )
            SELECT 0 AS kind, detected_loss, NULL AS heap_label,
                   NULL AS first_ns, NULL AS last_ns, NULL AS allocated_bytes
            FROM quality
            UNION ALL
            SELECT 1, 0, {label}, first_ns, last_ns, allocated_bytes FROM rates
            ORDER BY kind, allocated_bytes DESC, heap_label",
            start = window.start_ns,
            end = window.end_ns,
            limit = MAX_RATE_HEAPS + 1,
            label = encoded_text("heap_name"),
        );
        let table = self.run_sql(
            &sql,
            &[
                "kind",
                "detected_loss",
                "heap_label",
                "first_ns",
                "last_ns",
                "allocated_bytes",
            ],
            MAX_RATE_HEAPS + 2,
            cancel,
        )?;
        let mut input = table.rows.into_iter();
        let header = input.next().ok_or(PerfettoError::InvalidResult)?;
        let detected_loss = match (number(&header, 0)?, number(&header, 1)?) {
            (0, 0) => false,
            (0, 1) => true,
            _ => return Err(PerfettoError::InvalidResult),
        };
        let mut truncated = input.len() > MAX_RATE_HEAPS;
        let mut rows = Vec::new();
        for row in input.take(MAX_RATE_HEAPS) {
            if detected_loss || number(&row, 0)? != 1 {
                return Err(PerfettoError::InvalidResult);
            }
            let Some(heap_name) = optional_text(&row, 2)? else {
                // Do not truncate a name into a different heap's identity.
                truncated = true;
                continue;
            };
            let first_observation_ns = number(&row, 3)?;
            let last_observation_ns = number(&row, 4)?;
            let allocated_bytes = unsigned(&row, 5)?;
            if first_observation_ns < window.start_ns
                || last_observation_ns >= window.end_ns
                || last_observation_ns <= first_observation_ns
                || allocated_bytes == 0
            {
                return Err(PerfettoError::InvalidResult);
            }
            rows.push(HeapAllocationRate {
                heap_name: heap_name
                    .chars()
                    .map(|ch| if ch.is_control() { '\u{fffd}' } else { ch })
                    .collect(),
                first_observation_ns,
                last_observation_ns,
                allocated_bytes,
            });
        }
        Ok(HeapAllocationRates {
            rows,
            truncated,
            detected_loss,
        })
    }

    /// All SQL is fixed except validated numerical operands. UPID distinguishes
    /// process instances even when the recorded OS PID was reused.
    /// Native net values are signed sampled accounting, not the full live heap.
    /// Pages must not be summed as global totals.
    #[allow(
        clippy::too_many_arguments,
        reason = "Explicit process, window and page boundaries"
    )]
    pub fn heap_profile_in_window(
        &self,
        kind: HeapProfileKind,
        pid: Option<u32>,
        upid: Option<u64>,
        window: Option<HeapProfileWindow>,
        offset: usize,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Result<HeapProfilePage, PerfettoError> {
        if limit == 0
            || limit > MAX_PAGE_SIZE
            || offset > i64::MAX as usize
            || offset.checked_add(limit).is_none()
            || pid == Some(0)
            || upid.is_some_and(|id| id > u64::from(u32::MAX))
            || window.is_some_and(|w| !w.valid())
        {
            return Err(PerfettoError::InvalidPage);
        }
        self.prepare(cancel)?;
        let heap = kind.predicate();
        let target = pid
            .map(|pid| format!(" AND p.pid = {pid}"))
            .unwrap_or_default();
        let instance = upid
            .map(|id| format!(" AND a.upid = {id}"))
            .unwrap_or_default();
        let time = window
            .map(|w| format!(" AND a.ts >= {} AND a.ts < {}", w.start_ns, w.end_ns))
            .unwrap_or_default();
        // Hex-encode only text before the CSV encoder. Quoted names and newlines
        // must not change the result shape.
        let sql = format!(
            "SELECT a.upid,p.pid,a.callsite_id,COUNT(*) AS sample_rows,\
            SUM(CASE WHEN a.count > 0 THEN a.count ELSE 0 END) AS allocated_count,\
            SUM(CASE WHEN a.size > 0 THEN a.size ELSE 0 END) AS allocated_bytes,\
            SUM(a.count) AS net_count,SUM(a.size) AS net_bytes,\
            {heap_name} AS heap_name,{leaf_frame} AS leaf_frame,\
            MIN(a.ts) AS first_observation_ns,MAX(a.ts) AS last_observation_ns \
            FROM heap_profile_allocation a JOIN process p USING(upid) \
            LEFT JOIN stack_profile_callsite c ON c.id = a.callsite_id \
            LEFT JOIN stack_profile_frame f ON f.id = c.frame_id \
            WHERE {heap}{target}{instance}{time} GROUP BY a.upid,p.pid,a.heap_name,a.callsite_id,f.name \
            ORDER BY allocated_bytes DESC,a.upid,a.heap_name,a.callsite_id LIMIT {page} OFFSET {offset}",
            heap_name = encoded_text("a.heap_name"),
            leaf_frame = encoded_text("f.name"),
            page = limit + 1,
        );
        let columns = &[
            "upid",
            "pid",
            "callsite_id",
            "sample_rows",
            "allocated_count",
            "allocated_bytes",
            "net_count",
            "net_bytes",
            "heap_name",
            "leaf_frame",
            "first_observation_ns",
            "last_observation_ns",
        ];
        let table = self.run_sql(&sql, columns, limit + 1, cancel)?;
        let has_more = table.rows.len() > limit;
        let rows = table
            .rows
            .into_iter()
            .take(limit)
            .map(|row| {
                Ok(HeapProfileRow {
                    upid: unsigned(&row, 0)?,
                    pid: u32::try_from(unsigned(&row, 1)?)
                        .map_err(|_| PerfettoError::InvalidResult)?,
                    callsite_id: unsigned(&row, 2)?,
                    sample_rows: unsigned(&row, 3)?,
                    allocated_count: number(&row, 4)?,
                    allocated_bytes: number(&row, 5)?,
                    net_count: number(&row, 6)?,
                    net_bytes: number(&row, 7)?,
                    heap_name: optional_text(&row, 8)?,
                    leaf_frame: optional_text(&row, 9)?,
                    first_observation_ns: optional_number(&row, 10)?,
                    last_observation_ns: optional_number(&row, 11)?,
                })
            })
            .collect::<Result<Vec<_>, PerfettoError>>()?;
        let stack_keys = rows
            .iter()
            .map(|r| (r.upid, r.callsite_id, r.heap_name.clone()))
            .collect();
        Ok(HeapProfilePage {
            kind,
            source_digest: self.digest,
            rows,
            offset,
            has_more,
            window,
            stack_keys,
            stack_source_digest: self.digest,
        })
    }

    /// Query the one bounded ancestry of a row returned by this trace, not
    /// arbitrary frame IDs or SQL. Equal leaf names do not merge parent chains.
    pub fn heap_callstack(
        &self,
        page: &HeapProfilePage,
        row_index: usize,
        cancel: &CancellationToken,
    ) -> Result<HeapCallstack, PerfettoError> {
        if page.source_digest != self.digest || page.stack_source_digest != self.digest {
            return Err(PerfettoError::SourceChanged);
        }
        let row = page.rows.get(row_index).ok_or(PerfettoError::InvalidPage)?;
        let (upid, callsite_id, heap) = page
            .stack_keys
            .get(row_index)
            .ok_or(PerfettoError::InvalidPage)?;
        if (row.upid, row.callsite_id, &row.heap_name) != (*upid, *callsite_id, heap) {
            return Err(PerfettoError::InvalidPage);
        }
        self.prepare(cancel)?;
        let sql = format!(
            "WITH RECURSIVE chain(step,id,parent_id,frame_id,depth) AS (\
                SELECT 0,id,parent_id,frame_id,depth FROM stack_profile_callsite WHERE id = {callsite_id} \
                UNION ALL SELECT ch.step + 1,p.id,p.parent_id,p.frame_id,p.depth FROM chain ch \
                JOIN stack_profile_callsite p ON p.id = ch.parent_id WHERE ch.step < {max_step})\
             SELECT ch.id AS callsite_id,ch.parent_id,ch.depth,f.id AS frame_id,\
                {name} AS name,{kind} AS kind,m.id AS mapping_id,{module} AS module,{build} AS build_id,\
                f.rel_pc,m.start AS mapping_start,m.end AS mapping_end,m.start_offset,m.exact_offset,m.load_bias,\
                {source_file} AS source_file,s.line_number \
             FROM chain ch LEFT JOIN stack_profile_frame f ON f.id = ch.frame_id \
             LEFT JOIN stack_profile_mapping m ON m.id = f.mapping \
             LEFT JOIN stack_profile_symbol s ON s.id = f.symbol_set_id \
                AND s.symbol_set_id = f.symbol_set_id AND s.name = f.name AND f.rel_pc IS NOT NULL \
                AND COALESCE(s.inlined, 0) = 0 AND NOT EXISTS (\
                    SELECT 1 FROM stack_profile_symbol other \
                    WHERE other.symbol_set_id = s.symbol_set_id AND other.id != s.id) \
             ORDER BY ch.step",
            max_step = MAX_HEAP_STACK_FRAMES - 1,
            name = encoded_text("f.name"),
            kind = encoded_text("f.type"),
            module = encoded_text("m.name"),
            build = encoded_text("m.build_id"),
            source_file = encoded_text("s.source_file"),
        );
        let columns = &[
            "callsite_id",
            "parent_id",
            "depth",
            "frame_id",
            "name",
            "kind",
            "mapping_id",
            "module",
            "build_id",
            "rel_pc",
            "mapping_start",
            "mapping_end",
            "start_offset",
            "exact_offset",
            "load_bias",
            "source_file",
            "line_number",
        ];
        let table = self.run_sql(&sql, columns, MAX_HEAP_STACK_FRAMES, cancel)?;
        let (frames, completeness) = decode_stack(table.rows, *callsite_id)?;
        Ok(HeapCallstack {
            source_digest: self.digest,
            upid: *upid,
            callsite_id: *callsite_id,
            frames,
            completeness,
        })
    }
}

fn encoded_text(column: &str) -> String {
    format!(
        "CASE WHEN {column} IS NULL OR {column} = '' OR length(CAST({column} AS BLOB)) > {MAX_STACK_TEXT} THEN NULL ELSE hex(CAST({column} AS BLOB)) END"
    )
}

fn optional_number(row: &[String], pos: usize) -> Result<Option<i64>, PerfettoError> {
    match row.get(pos).map(String::as_str) {
        None => Err(PerfettoError::InvalidResult),
        Some("[NULL]") => Ok(None),
        Some(s) => s
            .parse()
            .map(Some)
            .map_err(|_| PerfettoError::InvalidResult),
    }
}

fn number(row: &[String], pos: usize) -> Result<i64, PerfettoError> {
    optional_number(row, pos)?.ok_or(PerfettoError::InvalidResult)
}

fn unsigned(row: &[String], pos: usize) -> Result<u64, PerfettoError> {
    optional_unsigned(row, pos)?.ok_or(PerfettoError::InvalidResult)
}

fn optional_unsigned(row: &[String], pos: usize) -> Result<Option<u64>, PerfettoError> {
    optional_number(row, pos)?
        .map(|v| u64::try_from(v).map_err(|_| PerfettoError::InvalidResult))
        .transpose()
}

fn optional_text(row: &[String], pos: usize) -> Result<Option<String>, PerfettoError> {
    match row.get(pos).map(String::as_str) {
        None => Err(PerfettoError::InvalidResult),
        Some("[NULL]") => Ok(None),
        Some(s) => decode_hex(s).map(Some),
    }
}

fn decode_stack(
    rows: Vec<Vec<String>>,
    leaf: u64,
) -> Result<(Vec<HeapStackFrame>, HeapStackCompleteness), PerfettoError> {
    if rows.is_empty() {
        return Ok((Vec::new(), HeapStackCompleteness::Missing));
    }
    let mut frames = Vec::with_capacity(rows.len());
    let mut seen = HashSet::with_capacity(rows.len());
    let mut required_next = Some(leaf);
    let mut previous_depth = None::<u64>;
    let mut incomplete = false;
    let mut invalid = false;
    for row in rows {
        let callsite_id = unsigned(&row, 0)?;
        let parent = optional_unsigned(&row, 1)?;
        let depth = unsigned(&row, 2)?;
        if required_next != Some(callsite_id)
            || !seen.insert(callsite_id)
            || previous_depth.is_some_and(|d| depth.checked_add(1) != Some(d))
            || (depth == 0) != parent.is_none()
        {
            invalid = true;
            break;
        }
        let frame_id = optional_unsigned(&row, 3)?;
        incomplete |= frame_id.is_none();
        let name = optional_text(&row, 4)?;
        let frame_kind = optional_text(&row, 5)?;
        let module = optional_text(&row, 7)?;
        let managed_method =
            managed_method(name.as_deref(), frame_kind.as_deref(), module.as_deref());
        let managed_position = match (
            &managed_method,
            optional_text(&row, 15)?,
            optional_unsigned(&row, 16)?,
        ) {
            (Some(_), Some(file), Some(line)) => u32::try_from(line)
                .ok()
                .filter(|line| *line > 0)
                .filter(|_| !file.chars().any(char::is_control))
                .map(|line| ManagedFramePosition { file, line }),
            _ => None,
        };
        frames.push(HeapStackFrame {
            callsite_id,
            frame_id,
            name,
            managed_method,
            managed_position,
            frame_kind,
            mapping_id: optional_unsigned(&row, 6)?,
            module,
            build_id: optional_text(&row, 8)?,
            relative_pc: optional_number(&row, 9)?.and_then(|v| u64::try_from(v).ok()),
            // SQLite stores uint64-encoded address bits as signed int64.
            mapping_start: optional_number(&row, 10)?.map(|v| v as u64),
            mapping_end: optional_number(&row, 11)?.map(|v| v as u64),
            mapping_start_offset: optional_unsigned(&row, 12)?,
            mapping_exact_offset: optional_unsigned(&row, 13)?,
            mapping_load_bias: optional_unsigned(&row, 14)?,
        });
        required_next = parent;
        previous_depth = Some(depth);
    }
    let completeness = if invalid || required_next.is_some_and(|next| seen.contains(&next)) {
        HeapStackCompleteness::Invalid
    } else if required_next.is_some() && frames.len() == MAX_HEAP_STACK_FRAMES {
        HeapStackCompleteness::Truncated
    } else if incomplete || required_next.is_some() {
        HeapStackCompleteness::Missing
    } else {
        HeapStackCompleteness::Complete
    };
    frames.reverse();
    Ok((frames, completeness))
}

/// Identify a trace-recorded managed method conservatively. Older heapprofd
/// producers omit frame kinds but do report Dex/OAT/JIT mapping names. A native
/// symbol with a dot is not enough to establish a Java/Kotlin method identity.
fn managed_method(name: Option<&str>, kind: Option<&str>, module: Option<&str>) -> Option<String> {
    let name = name?.trim();
    let explicit = matches!(kind, Some("interpreted" | "jit"));
    let dex_mapping = module.is_some_and(|path| {
        [".dex", ".odex", ".vdex", ".oat", ".art"]
            .iter()
            .any(|suffix| path.ends_with(suffix))
            || path.starts_with("[anon:dalvik-jit-code-cache")
            || path.starts_with("/memfd:jit-cache")
    });
    if !explicit && (kind.is_some() || !dex_mapping) {
        return None;
    }
    // Unwindstack names may include return type or signature. Preserve the
    // identity reported by the trace, without pretending to resolve overloads.
    let prefix = name.split_once('(').map_or(name, |(prefix, _)| prefix);
    let qualified = prefix.split_whitespace().last()?;
    let (class, method) = qualified.rsplit_once('.')?;
    fn identifier(value: &str) -> bool {
        !value.is_empty()
            && value
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
    }
    if !class.split('.').all(identifier)
        || !(identifier(method) || matches!(method, "<init>" | "<clinit>"))
    {
        return None;
    }
    Some(name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(id: u64, parent: Option<u64>, depth: u64) -> Vec<String> {
        let mut row = vec!["[NULL]".to_owned(); 17];
        row[0] = id.to_string();
        row[1] = parent.map_or_else(|| "[NULL]".to_owned(), |id| id.to_string());
        row[2] = depth.to_string();
        row[3] = id.to_string();
        row
    }

    #[test]
    fn cycles_and_skipped_depth_are_not_reported_as_complete() {
        for rows in [
            vec![
                frame(3, Some(2), 2),
                frame(2, Some(3), 1),
                frame(3, Some(2), 2),
            ],
            vec![frame(3, Some(2), 2), frame(2, None, 0)],
            vec![frame(3, None, 1)],
        ] {
            let (_, completeness) = decode_stack(rows, 3).unwrap();
            assert_eq!(completeness, HeapStackCompleteness::Invalid);
        }
    }

    #[test]
    fn bounded_chain_is_reversed_without_pretending_to_have_the_root() {
        let leaf = MAX_HEAP_STACK_FRAMES as u64 + 2;
        let rows = (3..=leaf)
            .rev()
            .map(|id| frame(id, Some(id - 1), id - 1))
            .collect();
        let (frames, completeness) = decode_stack(rows, leaf).unwrap();
        assert_eq!(completeness, HeapStackCompleteness::Truncated);
        assert_eq!(frames.len(), MAX_HEAP_STACK_FRAMES);
        assert_eq!(frames.first().map(|f| f.callsite_id), Some(3));
        assert_eq!(frames.last().map(|f| f.callsite_id), Some(leaf));
    }

    #[test]
    fn missing_ancestor_or_frame_preserves_known_frames_without_claiming_coverage() {
        let (known, coverage) = decode_stack(vec![frame(2, Some(1), 1)], 2).unwrap();
        assert_eq!(known.len(), 1);
        assert_eq!(coverage, HeapStackCompleteness::Missing);
        let mut missing_frame = frame(1, None, 0);
        missing_frame[3] = "[NULL]".into();
        let (known, coverage) = decode_stack(vec![frame(2, Some(1), 1), missing_frame], 2).unwrap();
        assert_eq!(known.len(), 2);
        assert!(known[0].frame_id.is_none());
        assert_eq!(coverage, HeapStackCompleteness::Missing);
    }

    #[test]
    fn method_identity_needs_managed_frame_or_mapping_evidence() {
        assert_eq!(
            managed_method(Some("foo.bar"), None, Some("/lib/libfoo.so")),
            None
        );
        assert_eq!(
            managed_method(Some("foo.bar"), Some("native"), Some("base.dex")),
            None
        );
        assert_eq!(
            managed_method(Some("java.lang.String.<init>()"), Some("jit"), None).as_deref(),
            Some("java.lang.String.<init>()")
        );
        assert_eq!(
            managed_method(
                Some("int foo.ExampleKt.main(int)"),
                None,
                Some("/app/base.apk!classes2.dex")
            )
            .as_deref(),
            Some("int foo.ExampleKt.main(int)")
        );
        assert_eq!(
            managed_method(Some("unknown"), Some("interpreted"), None),
            None
        );
    }

    #[test]
    fn managed_position_requires_a_recorded_managed_frame_and_positive_line() {
        let mut recorded = frame(1, None, 0);
        recorded[4] = "746573742e50726f66696c652e6d616b65".into(); // test.Profile.make
        recorded[5] = "6a6974".into(); // jit
        recorded[15] = "50726f66696c652e6a617661".into(); // Profile.java
        recorded[16] = "54".into();
        let (decoded, _) = decode_stack(vec![recorded.clone()], 1).unwrap();
        assert_eq!(
            decoded[0].managed_position,
            Some(ManagedFramePosition {
                file: "Profile.java".into(),
                line: 54
            }),
        );
        recorded[16] = "0".into();
        assert!(
            decode_stack(vec![recorded.clone()], 1).unwrap().0[0]
                .managed_position
                .is_none()
        );
        recorded[16] = "54".into();
        recorded[5] = "6e6174697665".into(); // native
        assert!(
            decode_stack(vec![recorded], 1).unwrap().0[0]
                .managed_position
                .is_none()
        );
    }
}
