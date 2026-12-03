WITH
target AS (
  SELECT upid,pid,machine_id,MAX(COALESCE(start_ts,{start}),{start}) AS lo,
         MIN(COALESCE(end_ts,{end}),{end}) AS hi FROM process
  WHERE upid={upid} AND pid>0 AND {start}>=trace_start() AND {end}<=trace_end()
    AND (start_ts IS NULL OR start_ts < {end}) AND (end_ts IS NULL OR end_ts > {start})
),
main_thread AS (
  SELECT t.utid FROM thread t JOIN target p ON t.upid=p.upid
  WHERE t.is_main_thread=1 AND t.tid=p.pid
),
events(kind,ts,dur,name) AS (
  -- ART concurrent GC spans can be observed even if heap counters are absent.
  -- They are NOT stop-the-world pause duration.
  SELECT 0,s.ts,s.dur,s.name FROM slice s
  JOIN thread_track tt ON s.track_id=tt.id
  JOIN thread t ON t.utid=tt.utid JOIN target p ON p.upid=t.upid
  WHERE s.depth=0 AND s.dur>0 AND s.name GLOB '*concurrent*GC'
  UNION ALL
  SELECT 1,s.ts,s.dur,s.name FROM slice s
  JOIN thread_track tt ON s.track_id=tt.id
  JOIN thread t ON t.utid=tt.utid JOIN target p ON p.upid=t.upid
  WHERE s.dur>0 AND s.name='mm_vmscan_direct_reclaim'
  UNION ALL
  -- Background reclaim is same-machine context, never this app's work.
  SELECT 2,f.ts,0,f.name FROM ftrace_event f
  JOIN cpu c USING(ucpu) JOIN target p ON p.machine_id IS c.machine_id
  WHERE f.name IN ('mm_vmscan_kswapd_wake','mm_vmscan_kswapd_sleep',
                   'pixel_mm_kswapd_wake','pixel_mm_kswapd_done')
  UNION ALL
  SELECT 3,f.ts,0,f.name FROM ftrace_event f
  JOIN thread t ON t.utid=f.utid JOIN target p ON p.upid=t.upid
  WHERE f.name IN ('page_fault_user','page_fault_kernel','mm_filemap_fault')
  UNION ALL
  SELECT CASE
           WHEN s.state IN ('R','R+') THEN 4
           WHEN s.io_wait=1 THEN 5
           ELSE 7
         END,
         s.ts,s.dur,
         CASE WHEN s.blocked_function IS NULL THEN s.state
              ELSE s.state || ' · ' || s.blocked_function END
  FROM thread_state s JOIN main_thread m USING(utid)
  WHERE s.dur>0 AND (s.state IN ('R','R+','S','D','DK','D|K','I') OR s.io_wait=1)
  UNION ALL
  -- Explicit contention spans, not guessed from an arbitrary futex wait.
  SELECT 6,s.ts,s.dur,s.name FROM slice s
  JOIN thread_track tt ON s.track_id=tt.id JOIN main_thread m ON m.utid=tt.utid
  WHERE s.dur>0 AND (s.name GLOB 'monitor contention*' OR s.name GLOB 'Lock contention*')
  UNION ALL
  SELECT 8,f.ts,0,f.name FROM ftrace_event f
  JOIN cpu c USING(ucpu) JOIN target p ON p.machine_id IS c.machine_id
  WHERE f.name IN ('block_rq_issue','block_rq_complete')
  UNION ALL
  SELECT 9,s.ts,s.dur,'Running' FROM sched s JOIN main_thread m USING(utid)
  WHERE s.dur>0
  UNION ALL
  -- Actual surface frames keep their full duration, unlike clipped GC/state spans.
  SELECT 10,s.ts,s.dur,s.layer_name FROM actual_frame_timeline_slice s
  JOIN target p ON p.upid=s.upid
  WHERE s.dur>0 AND s.surface_frame_token IS NOT NULL
    AND s.display_frame_token IS NOT NULL AND s.layer_name IS NOT NULL
    AND COALESCE(s.present_type,'')!='Dropped Frame'
    AND s.ts>=p.lo AND s.ts<p.hi AND s.dur<=p.hi-s.ts
),
coverage AS (
  SELECT DISTINCT kind FROM events
  UNION
  SELECT 4 FROM thread_state s JOIN main_thread m USING(utid) WHERE s.dur>0
  UNION
  SELECT 5 FROM thread_state s JOIN main_thread m USING(utid) WHERE s.dur>0 AND s.io_wait IS NOT NULL
  UNION
  SELECT 7 FROM thread_state s JOIN main_thread m USING(utid) WHERE s.dur>0
  UNION
  SELECT 10 FROM actual_frame_timeline_slice s JOIN target p ON p.upid=s.upid
  WHERE s.dur>0 AND s.surface_frame_token IS NOT NULL
    AND s.display_frame_token IS NOT NULL AND s.layer_name IS NOT NULL
    AND COALESCE(s.present_type,'')!='Dropped Frame'
),
ranked AS (
  SELECT *,
         ROW_NUMBER() OVER(PARTITION BY kind ORDER BY ts,dur,name) AS rn
  FROM events CROSS JOIN target
  WHERE ts<hi AND (CASE WHEN dur=0 THEN ts>=lo ELSE ts+dur>lo END)
)
SELECT -1 AS kind,NULL AS start_ns,NULL AS end_ns,NULL AS label FROM target
UNION ALL
SELECT kind,NULL,NULL,NULL FROM coverage
UNION ALL
SELECT kind,MAX(ts,lo),MIN(ts+dur,hi),
       CASE WHEN name IS NOT NULL THEN hex(CAST(substr(name,1,256) AS BLOB)) END
FROM ranked WHERE rn<={limit}
ORDER BY kind,start_ns,end_ns,label
