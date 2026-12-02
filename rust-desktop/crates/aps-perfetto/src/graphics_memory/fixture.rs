//! Opt-in app breadcrumbs in the same Perfetto artifact as layer observations.
//! An event site is an app-reported identifier, not verified source text.
use super::*;

const MAX_EVENTS: usize = 256;
const MAX_SNAPSHOTS: usize = 512;
const PREFIX: &str = "aps.gfx.v1";
const PROCESS: &str = "com.aps.memorygraphicsfixture";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphicsFixtureOperation {
    Decode,
    SurfaceCreate,
    TextureUpload,
    SurfaceSubmit,
    SurfaceDestroy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphicsFixtureEvent {
    pub upid: u64,
    pub uid: Option<u32>,
    pub start_ns: i64,
    pub end_ns: i64,
    pub token: String,
    pub operation: GraphicsFixtureOperation,
    pub site: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphicsFixtureLayerLink {
    pub token: String,
    pub upid: u64,
    pub layer_id: u32,
    pub evidence: FixtureLayerEvidence,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FixtureLayerEvidence {
    Epoch(u32),
    SnapshotAt(i64),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GraphicsFixtureReport {
    pub events: Vec<GraphicsFixtureEvent>,
    pub layer_links: Vec<GraphicsFixtureLayerLink>,
    pub truncated: bool,
}

impl TraceSession {
    /// Only the fixture's exact process and event contract are interpreted.
    /// Loss, ambiguous scope, UID absence and name/time ambiguity block joins.
    pub fn graphics_fixture_events(
        &self,
        graphics: &GraphicsMemoryReport,
        cancel: &CancellationToken,
    ) -> Result<GraphicsFixtureReport, PerfettoError> {
        if graphics.source_digest != self.source_digest() {
            return Err(PerfettoError::SourceChanged);
        }
        self.prepare(cancel)?;
        let table = self.run_sql(
            &format!(
                "SELECT p.upid,p.uid,s.ts,s.dur,hex(CAST(substr(s.name,1,128) AS BLOB)) AS label
                 FROM slice s JOIN thread_track tt ON s.track_id = tt.id
                 JOIN thread t ON tt.utid = t.utid JOIN process p ON t.upid = p.upid
                 WHERE (p.name = '{PROCESS}' OR p.cmdline = '{PROCESS}')
                   AND s.name GLOB '{PREFIX}:*'
                   AND s.ts >= {start} AND s.ts < {end} AND s.dur >= 0
                   AND s.dur <= {end} - s.ts
                 ORDER BY s.ts,s.id LIMIT {limit}",
                start = graphics.start_ns,
                end = graphics.end_ns,
                limit = MAX_EVENTS + 1,
            ),
            &["upid", "uid", "ts", "dur", "label"],
            MAX_EVENTS + 1,
            cancel,
        )?;
        let truncated = table.rows.len() > MAX_EVENTS;
        let mut events = Vec::new();
        for row in table.rows.iter().take(MAX_EVENTS) {
            if let Some(event) = parse_event(row)? {
                events.push(event);
            }
        }
        // Match across all observed fixture processes before filtering to the
        // chosen owner, so a token reused by a second process cannot join.
        let snapshots =
            if !truncated && !events.is_empty() && !graphics.coverage.transactions_in_trace {
                self.fixture_snapshots(graphics, cancel)?
            } else {
                Vec::new()
            };
        let layer_links = if truncated {
            Vec::new()
        } else {
            link_layers(graphics, &events, &snapshots)
        };
        events.retain(|event| event.uid.is_none_or(|uid| uid == graphics.owner_uid));
        Ok(GraphicsFixtureReport {
            events,
            layer_links,
            truncated,
        })
    }

    // A narrow snapshot-only projection, separate from lifecycle analysis.
    // Unrelated snapshot sequences or malformed atrace markers do not negate
    // a direct sighting with a complete, exact fixture operation chain.
    fn fixture_snapshots(
        &self,
        graphics: &GraphicsMemoryReport,
        cancel: &CancellationToken,
    ) -> Result<Vec<FixtureSnapshot>, PerfettoError> {
        let table = self.run_sql(
            &format!(
                "SELECT s.ts,s.sequence_id,l.layer_id,EXTRACT_ARG(l.arg_set_id,'owner_uid') AS uid,
                        hex(CAST(substr(l.layer_name,1,128) AS BLOB)) AS label
                 FROM surfaceflinger_layer l JOIN surfaceflinger_layers_snapshot s ON l.snapshot_id = s.id
                 WHERE l.layer_name GLOB 'APS-Gfx-*' AND l.layer_id > 0
                   AND s.ts >= {start} AND s.ts < {end}
                   AND (SELECT COUNT(*) FROM machine) <= 1
                   AND NOT EXISTS (SELECT 1 FROM surfaceflinger_layers_snapshot
                                   WHERE has_invalid_elapsed_ts != 0 OR EXTRACT_ARG(arg_set_id,'missed_entries') > 0)
                   AND NOT EXISTS (SELECT 1 FROM stats WHERE value > 0 AND severity IN ('data_loss','error')
                                   AND name != 'systrace_parse_failure')
                 ORDER BY s.ts,l.id LIMIT {limit}",
                start = graphics.start_ns,
                end = graphics.end_ns,
                limit = MAX_SNAPSHOTS + 1,
            ),
            &["ts", "sequence_id", "layer_id", "uid", "label"],
            MAX_SNAPSHOTS + 1,
            cancel,
        )?;
        if table.rows.len() > MAX_SNAPSHOTS {
            return Ok(Vec::new());
        }
        table
            .rows
            .iter()
            .map(|row| {
                Ok(FixtureSnapshot {
                    at: number(&row[0])?,
                    sequence: optional(&row[1])?,
                    layer: number(&row[2])?,
                    uid: optional(&row[3])?,
                    label: decode_hex(&row[4])?,
                })
            })
            .collect()
    }
}

struct FixtureSnapshot {
    at: i64,
    sequence: Option<u64>,
    layer: u32,
    uid: Option<u32>,
    label: String,
}

fn parse_event(row: &[String]) -> Result<Option<GraphicsFixtureEvent>, PerfettoError> {
    let label = decode_hex(&row[4])?;
    let parts: Vec<_> = label.split(':').collect();
    let [PREFIX, operation, token, site] = parts.as_slice() else {
        return Ok(None);
    };
    if token.len() != 16
        || !token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Ok(None);
    }
    use GraphicsFixtureOperation::*;
    let (operation, site) = match (*operation, *site) {
        ("decode", "decode_image") => (Decode, "decode_image"),
        ("surface_create", "create_surface") => (SurfaceCreate, "create_surface"),
        ("texture_upload", "upload_texture") => (TextureUpload, "upload_texture"),
        ("surface_submit", "submit_frame") => (SurfaceSubmit, "submit_frame"),
        ("surface_destroy", "destroy_surface") => (SurfaceDestroy, "destroy_surface"),
        _ => return Ok(None),
    };
    let start_ns: i64 = number(&row[2])?;
    let dur: i64 = number(&row[3])?;
    Ok(Some(GraphicsFixtureEvent {
        upid: number(&row[0])?,
        uid: optional(&row[1])?,
        start_ns,
        end_ns: start_ns
            .checked_add(dur)
            .ok_or(PerfettoError::InvalidResult)?,
        token: (*token).to_owned(),
        operation,
        site,
    }))
}

fn link_layers(
    graphics: &GraphicsMemoryReport,
    events: &[GraphicsFixtureEvent],
    snapshots: &[FixtureSnapshot],
) -> Vec<GraphicsFixtureLayerLink> {
    let c = graphics.coverage;
    if !c.layer_snapshots_in_trace
        || c.transactions_in_trace
            && (c.detected_loss || c.event_limit_reached || c.ambiguous_source)
    {
        return Vec::new();
    }
    let mut by_token = BTreeMap::<_, Vec<_>>::new();
    for event in events {
        by_token
            .entry(event.token.as_str())
            .or_default()
            .push(event);
    }
    let mut links = Vec::new();
    for (token, events) in by_token {
        let upid = events[0].upid;
        if upid == 0
            || events
                .iter()
                .any(|event| event.upid != upid || event.uid != Some(graphics.owner_uid))
        {
            continue;
        }
        let one = |operation| {
            let mut rows = events.iter().copied().filter(|e| e.operation == operation);
            let row = rows.next()?;
            rows.next().is_none().then_some(row)
        };
        use GraphicsFixtureOperation::*;
        let (Some(decode), Some(create), Some(upload), Some(submit), Some(destroy)) = (
            one(Decode),
            one(SurfaceCreate),
            one(TextureUpload),
            one(SurfaceSubmit),
            one(SurfaceDestroy),
        ) else {
            continue;
        };
        if !(decode.end_ns <= upload.start_ns
            && create.end_ns <= upload.start_ns
            && upload.end_ns <= submit.start_ns
            && submit.end_ns <= destroy.start_ns)
        {
            continue;
        }
        let name = format!("APS-Gfx-{token}");
        // Accept the exact app tag, optionally suffixed by this exact layer ID.
        let matches = |label: &str, id: u32| label == name || label == format!("{name}#{id}");
        let (layer_id, evidence) = if c.transactions_in_trace {
            let mut matching = graphics
                .layers
                .iter()
                .filter(|layer| matches(&layer.name, layer.layer_id));
            let Some(layer) = matching.next() else {
                continue;
            };
            if matching.next().is_some()
                || layer.epoch == 0
                || layer.create_ns.is_none_or(|at| at > submit.end_ns)
                || layer.destroy_ns.is_none_or(|at| at < submit.start_ns)
                || layer.first_seen_ns > destroy.end_ns
                || layer.last_seen_ns < create.start_ns
            {
                continue;
            }
            (layer.layer_id, FixtureLayerEvidence::Epoch(layer.epoch))
        } else {
            let matching = snapshots
                .iter()
                .filter(|row| matches(&row.label, row.layer));
            let Some(first) = matching.clone().next() else {
                continue;
            };
            if first.sequence.is_none()
                || matching.clone().any(|row| {
                    row.sequence != first.sequence
                        || row.layer != first.layer
                        || row.uid != Some(graphics.owner_uid)
                })
            {
                continue;
            }
            let Some(at) = matching
                .map(|row| row.at)
                .filter(|at| (create.end_ns..destroy.start_ns).contains(at))
                .min()
            else {
                continue;
            };
            // Repeated matching snapshots do not prove a layer lifetime.
            (first.layer, FixtureLayerEvidence::SnapshotAt(at))
        };
        links.push(GraphicsFixtureLayerLink {
            token: token.to_owned(),
            upid,
            layer_id,
            evidence,
        });
    }
    links
}
