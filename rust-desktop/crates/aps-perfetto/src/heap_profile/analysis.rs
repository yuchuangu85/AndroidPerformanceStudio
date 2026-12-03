//! Full-filter sampled accounting, never a sum of a published hotspot page.
use super::*;
use std::collections::BTreeMap;

pub const MAX_ALLOCATION_NODES: usize = 4096;
pub const MAX_ALLOCATION_SNAPSHOTS: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllocationMetrics {
    pub allocated_bytes: u64,
    pub allocated_count: u64,
    pub net_bytes: i64,
    pub net_count: i64,
    pub sample_records: u64,
    pub callsites: u64,
}

#[derive(Clone, Debug)]
pub struct AllocationSnapshot {
    pub upid: u64,
    pub heap: Option<String>,
    /// Timestamp of the dump, not the timestamp of each allocation.
    pub ts: i64,
    /// Deltas observed in this dump, not an absolute live-heap measurement.
    pub metrics: AllocationMetrics,
}

#[derive(Clone, Debug)]
pub struct AllocationNode {
    pub upid: u64,
    pub heap: Option<String>,
    pub callsite: u64,
    pub parent: Option<u64>,
    pub depth: usize,
    pub name: Option<String>,
    pub module: Option<String>,
    /// Inclusive positive sampled accounting. Children are not added to parents again.
    pub bytes: u64,
    pub count: u64,
    pub self_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct AllocationAnalysis {
    pub source_digest: SourceDigest,
    pub metrics: AllocationMetrics,
    pub snapshots: Vec<AllocationSnapshot>,
    pub nodes: Vec<AllocationNode>,
    pub tree_incomplete: bool,
    pub snapshots_incomplete: bool,
    pub detected_loss: bool,
}

fn metrics(row: &[String], start: usize) -> Result<AllocationMetrics, PerfettoError> {
    Ok(AllocationMetrics {
        allocated_bytes: unsigned(row, start)?,
        allocated_count: unsigned(row, start + 1)?,
        net_bytes: number(row, start + 2)?,
        net_count: number(row, start + 3)?,
        sample_records: unsigned(row, start + 4)?,
        callsites: unsigned(row, start + 5)?,
    })
}

const MEASURES: &str = "COALESCE(SUM(CASE WHEN size>0 THEN size ELSE 0 END),0) AS bytes,
 COALESCE(SUM(CASE WHEN count>0 THEN count ELSE 0 END),0) AS count,
 COALESCE(SUM(size),0) AS net_bytes,COALESCE(SUM(count),0) AS net_count,COUNT(*) AS records,COUNT(DISTINCT callsite_id) AS sites";

impl TraceSession {
    pub fn heap_allocation_analysis(
        &self,
        kind: HeapProfileKind,
        pid: Option<u32>,
        upid: Option<u64>,
        window: Option<HeapProfileWindow>,
        cancel: &CancellationToken,
    ) -> Result<AllocationAnalysis, PerfettoError> {
        if pid == Some(0)
            || upid.is_some_and(|id| id == 0 || id > u64::from(u32::MAX))
            || window.is_some_and(|w| !w.valid())
        {
            return Err(PerfettoError::InvalidPage);
        }
        self.prepare(cancel)?;
        let target = pid.map(|id| format!(" AND p.pid={id}")).unwrap_or_default();
        let process = upid
            .map(|id| format!(" AND a.upid={id}"))
            .unwrap_or_default();
        let time = window
            .map(|w| format!(" AND a.ts>={} AND a.ts<{}", w.start_ns, w.end_ns))
            .unwrap_or_default();
        let filter = format!("{}{}{}{}", kind.predicate(), target, process, time);
        let base = format!(
            "SELECT a.* FROM heap_profile_allocation a JOIN process p USING(upid) WHERE {filter}"
        );
        let totals = self.run_sql(&format!("WITH selected AS ({base}) SELECT {MEASURES},
          EXISTS(SELECT 1 FROM stats WHERE value>0 AND (
           ((name GLOB 'heapprofd_*' OR name GLOB 'traced_buf_*') AND severity IN ('error','data_loss'))
           OR name IN ('traced_buf_chunks_discarded','traced_buf_chunks_overwritten'))) AS loss FROM selected"),
          &["bytes","count","net_bytes","net_count","records","sites","loss"],1,cancel)?;
        let total = totals.rows.first().ok_or(PerfettoError::InvalidResult)?;
        let mut totals = metrics(total, 0)?;
        let detected_loss = number(total, 6)? != 0;
        let dump_kind = match kind {
            HeapProfileKind::Native => "h.heap_name != 'com.android.art'",
            HeapProfileKind::Art => "h.heap_name='com.android.art'",
        };
        let dump_time = window
            .map(|w| format!(" AND h.ts_end>={} AND h.ts_end<{}", w.start_ns, w.end_ns))
            .unwrap_or_default();
        let dump_process = upid
            .map(|id| format!(" AND h.upid={id}"))
            .unwrap_or_default();
        let snapshots = self.run_sql(&format!("WITH selected AS ({base}), d AS (
          SELECT upid,heap_name,ts,
           SUM(CASE WHEN size>0 THEN size ELSE 0 END) AS b,
           SUM(CASE WHEN count>0 THEN count ELSE 0 END) AS c,
           SUM(size) AS nb,SUM(count) AS nc,COUNT(*) AS r,COUNT(DISTINCT callsite_id) AS s
          FROM selected GROUP BY upid,heap_name,ts
        ), dumps AS (SELECT DISTINCT h.upid,h.heap_name,h.ts_end AS ts FROM heap_profile h
          JOIN process p USING(upid) WHERE {dump_kind}{target}{dump_process}{dump_time})
        SELECT h.upid AS upid,{heap} AS heap,h.ts AS ts,COALESCE(d.b,0) AS bytes,COALESCE(d.c,0) AS count,COALESCE(d.nb,0) AS net_bytes,
          COALESCE(d.nc,0) AS net_count,COALESCE(d.r,0) AS records,COALESCE(d.s,0) AS sites
        FROM dumps h LEFT JOIN d ON d.upid=h.upid AND d.heap_name IS h.heap_name AND d.ts=h.ts
        ORDER BY h.ts,h.upid,h.heap_name LIMIT {limit}",heap=encoded_text("h.heap_name"),limit=MAX_ALLOCATION_SNAPSHOTS+1),
        &["upid","heap","ts","bytes","count","net_bytes","net_count","records","sites"],MAX_ALLOCATION_SNAPSHOTS+1,cancel)?;
        let snapshots_incomplete = snapshots.rows.len() > MAX_ALLOCATION_SNAPSHOTS;
        let snapshots = snapshots
            .rows
            .into_iter()
            .take(MAX_ALLOCATION_SNAPSHOTS)
            .map(|row| {
                Ok(AllocationSnapshot {
                    upid: unsigned(&row, 0)?,
                    heap: optional_text(&row, 1)?,
                    ts: number(&row, 2)?,
                    metrics: metrics(&row, 3)?,
                })
            })
            .collect::<Result<Vec<_>, PerfettoError>>()?;
        let leaf_sql = format!("SELECT upid,heap_name,callsite_id,
          SUM(CASE WHEN size>0 THEN size ELSE 0 END) AS b,
          SUM(CASE WHEN count>0 THEN count ELSE 0 END) AS c
          FROM ({base}) GROUP BY upid,heap_name,callsite_id ORDER BY b DESC,upid,heap_name,callsite_id");
        let budget = self.run_sql(
            &format!("SELECT COUNT(*) AS count FROM ({leaf_sql})"),
            &["count"],
            1,
            cancel,
        )?;
        let leaves = unsigned(&budget.rows[0], 0)?;
        totals.callsites = leaves;
        let mut tree_incomplete = leaves > MAX_ALLOCATION_NODES as u64;
        let mut nodes = Vec::new();
        if !tree_incomplete {
            let tree = self.run_sql(&format!("WITH RECURSIVE leaves AS ({leaf_sql}),
              ancestors(upid,heap_name,id,leaf,b,c,step) AS (
               SELECT upid,heap_name,callsite_id,callsite_id,b,c,0 FROM leaves
               UNION ALL SELECT a.upid,a.heap_name,s.parent_id,a.leaf,a.b,a.c,a.step+1
                 FROM ancestors a JOIN stack_profile_callsite s ON s.id=a.id
                 WHERE s.parent_id IS NOT NULL AND a.step<{depth}
              ) SELECT a.upid AS upid,{heap} AS heap,a.id AS id,s.parent_id AS parent,s.depth AS depth,{name} AS name,{module} AS module,SUM(a.b) AS bytes,SUM(a.c) AS count,
                SUM(CASE WHEN a.id=a.leaf THEN a.b ELSE 0 END) AS self_bytes,MAX(a.step) AS steps
              FROM ancestors a LEFT JOIN stack_profile_callsite s ON s.id=a.id
              LEFT JOIN stack_profile_frame f ON f.id=s.frame_id
              LEFT JOIN stack_profile_mapping m ON m.id=f.mapping
              GROUP BY a.upid,a.heap_name,a.id ORDER BY a.upid,a.heap_name,s.depth,a.id LIMIT {limit}",
              heap=encoded_text("a.heap_name"), name=encoded_text("f.name"), module=encoded_text("m.name"),
              depth=MAX_HEAP_STACK_FRAMES,limit=MAX_ALLOCATION_NODES+1),
              &["upid","heap","id","parent","depth","name","module","bytes","count","self_bytes","steps"],MAX_ALLOCATION_NODES+1,cancel)?;
            tree_incomplete = tree.rows.len() > MAX_ALLOCATION_NODES;
            for row in tree.rows.into_iter().take(MAX_ALLOCATION_NODES) {
                let depth = optional_unsigned(&row, 4)?;
                tree_incomplete |=
                    depth.is_none() || unsigned(&row, 10)? >= MAX_HEAP_STACK_FRAMES as u64;
                nodes.push(AllocationNode {
                    upid: unsigned(&row, 0)?,
                    heap: optional_text(&row, 1)?,
                    callsite: unsigned(&row, 2)?,
                    parent: optional_unsigned(&row, 3)?,
                    depth: depth.unwrap_or(0) as usize,
                    name: optional_text(&row, 5)?,
                    module: optional_text(&row, 6)?,
                    bytes: unsigned(&row, 7)?,
                    count: unsigned(&row, 8)?,
                    self_bytes: unsigned(&row, 9)?,
                });
            }
            let identities: BTreeMap<_, _> = nodes
                .iter()
                .map(|n| ((n.upid, n.heap.clone(), n.callsite), n.depth))
                .collect();
            tree_incomplete |= identities.len() != nodes.len();
            for node in &nodes {
                tree_incomplete |= match node.parent {
                    Some(parent) => identities
                        .get(&(node.upid, node.heap.clone(), parent))
                        .is_none_or(|d| d.checked_add(1) != Some(node.depth)),
                    None => node.depth != 0,
                };
            }
        }
        tree_incomplete |= nodes
            .iter()
            .filter(|n| n.parent.is_none())
            .map(|n| n.bytes as u128)
            .sum::<u128>()
            != totals.allocated_bytes as u128;
        if tree_incomplete {
            nodes.clear();
        }
        Ok(AllocationAnalysis {
            source_digest: self.digest,
            metrics: totals,
            snapshots,
            nodes,
            tree_incomplete,
            snapshots_incomplete,
            detected_loss,
        })
    }
}
