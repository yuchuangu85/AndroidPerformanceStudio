WITH
snapshots AS (
  SELECT s.id, s.ts, s.sequence_id, s.has_invalid_elapsed_ts,
         EXTRACT_ARG(s.arg_set_id, 'missed_entries') AS missed
  FROM surfaceflinger_layers_snapshot s
),
graphics_bounds AS ({bounds}),
window_info AS (
  SELECT
    EXISTS (SELECT 1 FROM snapshots) AS has_snapshots,
    EXISTS (SELECT 1 FROM surfaceflinger_transactions) AS has_transactions,
    EXISTS (SELECT 1 FROM snapshots WHERE missed > 0 OR has_invalid_elapsed_ts != 0)
      OR EXISTS (SELECT 1 FROM stats WHERE value > 0 AND severity IN ('data_loss','error')) AS loss,
    (SELECT COUNT(DISTINCT sequence_id) FROM snapshots) > 1
      OR (SELECT COUNT(*) FROM machine) > 1 AS ambiguous_source
  FROM graphics_bounds
  WHERE (
    trace_end() > trace_start() AND {start} >= trace_start() AND {end} <= trace_end()
  ) OR (
    {start} >= lo AND ({end} <= hi OR (hi < 9223372036854775807 AND {end} = hi + 1))
  )
),
events AS (
  SELECT 1 AS kind, s.ts, l.layer_id AS layer, EXTRACT_ARG(l.arg_set_id, 'owner_uid') AS value,
         hex(CAST(substr(COALESCE(l.layer_name, ''),1,96) AS BLOB)) AS label, l.id AS row_id
  FROM surfaceflinger_layer l JOIN snapshots s ON l.snapshot_id = s.id
  WHERE s.ts >= {start} AND s.ts < {end} AND s.has_invalid_elapsed_ts = 0 AND l.layer_id > 0
  UNION ALL
  SELECT CASE t.transaction_type WHEN 'LAYER_ADDED' THEN 0 WHEN 'LAYER_DESTROYED' THEN 3 ELSE 2 END,
         s.ts, t.layer_id, CAST(EXTRACT_ARG(t.arg_set_id, 'buffer_data.buffer_id') AS INTEGER),
         hex(CAST(substr(COALESCE(EXTRACT_ARG(t.arg_set_id, 'name'), ''),1,96) AS BLOB)), t.id
  FROM __intrinsic_surfaceflinger_transaction t
  JOIN surfaceflinger_transactions s ON t.snapshot_id = s.id
  WHERE s.ts >= {start} AND s.ts < {end} AND t.layer_id > 0
    AND (t.transaction_type IN ('LAYER_ADDED','LAYER_DESTROYED')
         OR (t.transaction_type = 'LAYER_CHANGED' AND EXTRACT_ARG(t.arg_set_id, 'buffer_data.buffer_id') != 0))
),
bounded AS (
  SELECT events.* FROM events, window_info WHERE NOT window_info.ambiguous_source
  ORDER BY ts, kind, row_id LIMIT {limit}
)
SELECT * FROM (
SELECT -1 AS kind, has_snapshots AS ts, has_transactions AS layer, loss AS value,
       '' AS label, ambiguous_source AS row_id
FROM window_info
UNION ALL
SELECT kind,ts,layer,value,label,row_id FROM bounded
) ORDER BY kind = -1 DESC, ts, kind, row_id
