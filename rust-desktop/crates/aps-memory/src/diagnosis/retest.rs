//! Issue-specific A/B evidence. PSS, sampled allocation, GC, frame timing and
//! human visual review are separate channels, never a combined "benefit" score.

use super::{
    DiagnosisComparison, DiagnosisSession, MetricComparison, check_comparison_size, checked_digest,
    checked_text, compare_validated_runs, compare_values,
    usage::{self, CategoryUsage, MemoryCategory, UsagePoint},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const MAX_TRACE_SERIES: usize = 32;
const MAX_TRACE_LABEL_BYTES: usize = 256;
const MAX_TRACE_WINDOW_NS: u64 = super::MAX_SESSION_MS * 1_000_000;
/// Nearest-rank P95 from fewer observations is treated as undersampled.
pub const MIN_FRAME_SAMPLES: u64 = 20;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum IssueKind {
    #[default]
    Cache,
    ImageOrBuffer,
    Churn,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageQuality {
    Acceptable,
    Degraded,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RoundEvidence {
    pub trace: Option<TraceEvidence>,
    /// Explicit operator judgement of the same output, never inferred from PSS.
    pub image_quality: Option<ImageQuality>,
}

impl RoundEvidence {
    /// Checks projection shape only. The local caller still has to bind the
    /// round and verify the trace artifact and target before publication.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(trace) = &self.trace {
            trace.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TraceEvidence {
    pub digest: String,
    /// Operator-confirmed capture protocol (sources, sampling, workload, frame
    /// settings). Equality is not independent proof of identical recording.
    pub protocol: String,
    pub upid: u64,
    pub window_start_ns: i64,
    pub window_duration_ns: u64,
    pub allocations: Vec<AllocationRate>,
    pub gc: Option<GcObservation>,
    pub frames: Vec<FrameObservation>,
}

impl TraceEvidence {
    pub fn validate(&self) -> Result<(), String> {
        checked_digest(&self.digest)?;
        checked_text(&self.protocol, MAX_TRACE_LABEL_BYTES)?;
        if self.protocol.trim() != self.protocol
            || self.upid == 0
            || self.upid > u64::from(u32::MAX)
            || self.window_start_ns < 0
            || self.window_end_ns().is_none()
            || !(1..=MAX_TRACE_WINDOW_NS).contains(&self.window_duration_ns)
            || self.allocations.len() > MAX_TRACE_SERIES
            || self.frames.len() > MAX_TRACE_SERIES
        {
            return Err("Invalid retest capture protocol, duration or series count".into());
        }
        let mut heaps = BTreeSet::new();
        for rate in &self.allocations {
            checked_text(&rate.heap, MAX_TRACE_LABEL_BYTES)?;
            if !heaps.insert(&rate.heap) || rate.bytes_per_second == 0 {
                return Err("Invalid or duplicate sampled-allocation evidence".into());
            }
        }
        if self.gc.as_ref().is_some_and(|gc| {
            gc.duration_ns > self.window_duration_ns || (gc.events == 0 && gc.duration_ns != 0)
        }) {
            return Err("Invalid in-window GC evidence".into());
        }
        let mut layers = BTreeSet::new();
        for row in &self.frames {
            checked_text(&row.layer, MAX_TRACE_LABEL_BYTES)?;
            if !layers.insert(&row.layer)
                || row.frames == 0
                || !(1..=self.window_duration_ns).contains(&row.p95_duration_ns)
            {
                return Err("Invalid or duplicate FrameTimeline evidence".into());
            }
        }
        Ok(())
    }

    pub fn window_end_ns(&self) -> Option<i64> {
        self.window_start_ns
            .checked_add(i64::try_from(self.window_duration_ns).ok()?)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AllocationRate {
    pub heap: String,
    pub bytes_per_second: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GcObservation {
    pub events: u64,
    /// Union of selected GC slice intervals, not summed overlapping durations
    /// and not stop-the-world time.
    pub duration_ns: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FrameObservation {
    pub layer: String,
    /// Complete non-dropped observations in this layer/window.
    pub frames: u64,
    pub dropped_frames: u64,
    pub p95_duration_ns: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetestComparison {
    pub issue: IssueKind,
    /// Preserve the existing separately-scoped diagnosis and AI projections.
    pub diagnosis: DiagnosisComparison,
    pub before_rounds: usize,
    pub after_rounds: usize,
    pub builds_observed: bool,
    /// Retained independent trace rounds, even if settings don't match.
    pub before_trace_rounds: usize,
    pub after_trace_rounds: usize,
    pub duplicate_trace_rounds: usize,
    /// No trace channels are compared when multiple settings are selected.
    pub incompatible_trace_settings: bool,
    pub pss: Vec<PssComparison>,
    pub allocations: Vec<AllocationComparison>,
    pub gc_events: Option<MetricComparison>,
    pub gc_duration_ns: Option<MetricComparison>,
    pub frames: Vec<FrameComparison>,
    pub image_quality: QualityComparison,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PssComparison {
    pub category: MemoryCategory,
    /// Stable scene plateau for cache, qualifying observed scene peak for image/buffer.
    pub absolute_kib: Option<MetricComparison>,
    /// Secondary view. Missing baseline doesn't disqualify an absolute measurement.
    pub minus_baseline_kib: Option<MetricComparison>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AllocationComparison {
    pub heap: String,
    pub bytes_per_second: Option<MetricComparison>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrameComparison {
    pub layer: String,
    /// Distribution of one nearest-rank P95 per round, never pooled across rounds.
    pub p95_duration_ns: Option<MetricComparison>,
    /// Observed dropped frames per 1,000 observed frames (including dropped).
    pub dropped_per_thousand: Option<MetricComparison>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct QualityComparison {
    pub before: QualityCounts,
    pub after: QualityCounts,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct QualityCounts {
    pub acceptable: usize,
    pub degraded: usize,
    pub unreviewed: usize,
}

/// Reopens only completed, independent, comparable archived diagnoses. Uses
/// the same restrictions as the existing A/B flow; raw meminfo isn't retained.
pub fn compare(
    root: &Path,
    before: &[String],
    after: &[String],
    issue: IssueKind,
    evidence: &BTreeMap<String, RoundEvidence>,
) -> Result<RetestComparison, String> {
    check_comparison_size(before.len(), after.len())?;
    let load = |ids: &[String]| {
        ids.iter()
            .map(|id| {
                let mut run = DiagnosisSession::load(root, id)?;
                for sample in &mut run.samples {
                    sample.raw = None;
                }
                Ok(run)
            })
            .collect::<Result<Vec<_>, String>>()
    };
    compare_loaded(&load(before)?, &load(after)?, issue, evidence)
}

fn compare_loaded(
    before: &[DiagnosisSession],
    after: &[DiagnosisSession],
    issue: IssueKind,
    evidence: &BTreeMap<String, RoundEvidence>,
) -> Result<RetestComparison, String> {
    let base = compare_validated_runs(before, after)?;
    let selected = |runs: &[DiagnosisSession]| {
        runs.iter()
            .map(|run| evidence.get(&run.id))
            .collect::<Vec<_>>()
    };
    let (a, b) = (selected(before), selected(after));
    let mut copies = BTreeMap::<_, usize>::new();
    for row in a.iter().chain(&b).flatten() {
        row.validate()?;
        if let Some(trace) = &row.trace {
            *copies.entry(trace.digest.as_str()).or_default() += 1;
        }
    }
    let mut duplicate_trace_rounds = 0;
    fn keep_independent<'e>(
        rows: &[Option<&'e RoundEvidence>],
        copies: &BTreeMap<&str, usize>,
        excluded: &mut usize,
    ) -> Vec<&'e TraceEvidence> {
        rows.iter()
            .filter_map(|row| row.and_then(|row| row.trace.as_ref()))
            .filter(|trace| {
                let independent = copies[trace.digest.as_str()] == 1;
                *excluded += usize::from(!independent);
                independent
            })
            .collect()
    }
    let left = keep_independent(&a, &copies, &mut duplicate_trace_rounds);
    let right = keep_independent(&b, &copies, &mut duplicate_trace_rounds);
    let mut settings = left
        .iter()
        .chain(&right)
        .map(|trace| (trace.protocol.as_str(), trace.window_duration_ns));
    let incompatible_trace_settings = settings
        .next()
        .is_some_and(|key| settings.any(|other| key != other));
    let both = !incompatible_trace_settings && !left.is_empty() && !right.is_empty();

    let metric = |get: &dyn Fn(&TraceEvidence) -> Option<u64>| {
        both.then(|| {
            let values = |rows: &[&TraceEvidence]| {
                rows.iter()
                    .filter_map(|row| get(row).map(i128::from))
                    .collect()
            };
            compare_values(values(&left), values(&right))
        })
        .flatten()
    };
    let allocations = if issue == IssueKind::Churn && both {
        left.iter()
            .chain(&right)
            .flat_map(|trace| trace.allocations.iter().map(|r| r.heap.as_str()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|heap| AllocationComparison {
                heap: heap.to_owned(),
                bytes_per_second: metric(&|trace| {
                    trace
                        .allocations
                        .iter()
                        .find(|r| r.heap == heap)
                        .map(|r| r.bytes_per_second)
                }),
            })
            .collect()
    } else {
        Vec::new()
    };
    let frames = if both {
        left.iter()
            .chain(&right)
            .flat_map(|trace| trace.frames.iter().map(|r| r.layer.as_str()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|layer| FrameComparison {
                layer: layer.to_owned(),
                p95_duration_ns: metric(&|trace| {
                    trace
                        .frames
                        .iter()
                        .find(|r| r.layer == layer && r.frames >= MIN_FRAME_SAMPLES)
                        .map(|r| r.p95_duration_ns)
                }),
                dropped_per_thousand: metric(&|trace| {
                    let row = trace.frames.iter().find(|r| r.layer == layer)?;
                    let total = u128::from(row.frames) + u128::from(row.dropped_frames);
                    (total >= u128::from(MIN_FRAME_SAMPLES)).then(|| {
                        ((u128::from(row.dropped_frames) * 1_000 + total / 2) / total) as u64
                    })
                }),
            })
            .collect()
    } else {
        Vec::new()
    };
    let quality = |rows: &[Option<&RoundEvidence>]| {
        let mut counts = QualityCounts::default();
        for row in rows {
            match row.and_then(|row| row.image_quality) {
                Some(ImageQuality::Acceptable) => counts.acceptable += 1,
                Some(ImageQuality::Degraded) => counts.degraded += 1,
                None => counts.unreviewed += 1,
            }
        }
        counts
    };
    let gc_metric = |get: fn(&GcObservation) -> u64| {
        if issue == IssueKind::Churn {
            metric(&|trace| trace.gc.as_ref().map(get))
        } else {
            None
        }
    };
    Ok(RetestComparison {
        issue,
        before_rounds: base.before_rounds,
        after_rounds: base.after_rounds,
        builds_observed: base.builds_observed,
        diagnosis: base,
        before_trace_rounds: left.len(),
        after_trace_rounds: right.len(),
        duplicate_trace_rounds,
        incompatible_trace_settings,
        pss: summarize_pss(before, after, issue),
        allocations,
        gc_events: gc_metric(|gc| gc.events),
        gc_duration_ns: gc_metric(|gc| gc.duration_ns),
        frames,
        image_quality: if issue == IssueKind::ImageOrBuffer {
            QualityComparison {
                before: quality(&a),
                after: quality(&b),
            }
        } else {
            QualityComparison::default()
        },
    })
}

fn summarize_pss(
    before: &[DiagnosisSession],
    after: &[DiagnosisSession],
    issue: IssueKind,
) -> Vec<PssComparison> {
    let point: fn(&CategoryUsage) -> Option<UsagePoint> = match issue {
        IssueKind::Cache => |row| row.reproduction_platform,
        IssueKind::ImageOrBuffer => {
            |row| row.reproduction_peak.filter(|_| row.reproduce.continuous)
        }
        IssueKind::Churn => return Vec::new(),
    };
    let left = before.iter().map(usage::summarize).collect::<Vec<_>>();
    let right = after.iter().map(usage::summarize).collect::<Vec<_>>();
    MemoryCategory::ALL
        .into_iter()
        .enumerate()
        .map(|(index, category)| {
            let metric = |delta: bool| {
                let values = |rows: &[Vec<CategoryUsage>]| {
                    rows.iter()
                        .filter_map(|run| {
                            let row = &run[index];
                            let value = i128::from(point(row)?.kib);
                            if delta {
                                Some(value - i128::from(row.baseline_endpoint?.kib))
                            } else {
                                Some(value)
                            }
                        })
                        .collect()
                };
                compare_values(values(&left), values(&right))
            };
            PssComparison {
                category,
                absolute_kib: metric(false),
                minus_baseline_kib: metric(true),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnosis::usage::MemoryBreakdown;
    use crate::diagnosis::{DiagnosisProcess, DiagnosisSample, DiagnosisStage, DiagnosisState};

    fn run(
        id: &str,
        ticks: u64,
        baseline: Option<u64>,
        peak: u64,
        tail: Option<u64>,
    ) -> DiagnosisSession {
        let mut run = DiagnosisSession::new(
            id.into(),
            "Open a heavy tab, settle, close".into(),
            DiagnosisProcess {
                serial: "serial-a".into(),
                pid: 42,
                process_name: "com.example.app".into(),
                package_name: "com.example.app".into(),
                boot_id: "same-boot".into(),
                start_ticks: ticks,
            },
            1_000,
            100,
        )
        .unwrap();
        let sample = |end_ms, java_heap_kib| DiagnosisSample {
            start_ms: end_ms - 10,
            end_ms,
            raw: Some("meminfo".into()),
            pss_kib: Some(999),
            rss_kib: Some(1_999),
            swap_pss_kib: None,
            breakdown: MemoryBreakdown {
                java_heap_kib,
                ..Default::default()
            },
            error: None,
        };
        run.record_sample(sample(500, baseline)).unwrap();
        run.mark_stage(DiagnosisStage::Reproduce, 1_000).unwrap();
        run.record_sample(sample(1_500, Some(peak))).unwrap();
        for at in [2_500, 3_500, 4_500] {
            run.record_sample(sample(at, tail)).unwrap();
        }
        run.mark_stage(DiagnosisStage::Cooldown, 5_000).unwrap();
        run.record_sample(sample(5_500, Some(110))).unwrap();
        run.finish(DiagnosisState::Completed, 6_000).unwrap();
        run
    }

    fn sidecar(digest: u8, rate: u64, gc: Option<GcObservation>, frames: u64) -> RoundEvidence {
        RoundEvidence {
            trace: Some(TraceEvidence {
                digest: format!("{digest:02x}").repeat(32),
                protocol: "Same scene capture v1".into(),
                upid: 42,
                window_start_ns: 100_000,
                window_duration_ns: 1_000_000_000,
                allocations: vec![AllocationRate {
                    heap: "com.android.art".into(),
                    bytes_per_second: rate,
                }],
                gc,
                frames: vec![FrameObservation {
                    layer: "App Layer [BLAST]".into(),
                    frames,
                    dropped_frames: 4,
                    p95_duration_ns: 30_000_000,
                }],
            }),
            image_quality: None,
        }
    }

    #[test]
    fn cache_uses_absolute_platform_and_image_uses_absolute_peak() {
        // Absolute steady usage increased even though the baseline-relative
        // change shrank. The primary metric should not hide that result.
        let a = run("a", 1, Some(100), 500, Some(200));
        let b = run("b", 2, Some(250), 400, Some(260));
        let before = [a];
        let after = [b];
        let cache = compare_loaded(&before, &after, IssueKind::Cache, &BTreeMap::new()).unwrap();
        let java = &cache.pss[0];
        assert_eq!(java.category, MemoryCategory::JavaHeap);
        let actual = java.absolute_kib.as_ref().unwrap();
        assert_eq!((actual.before_median, actual.after_median), (200, 260));
        let delta = java.minus_baseline_kib.as_ref().unwrap();
        assert_eq!((delta.before_median, delta.after_median), (100, 10));

        let old = sidecar(1, 100, None, 24);
        let mut new = sidecar(2, 100, None, 24);
        new.image_quality = Some(ImageQuality::Degraded);
        new.trace.as_mut().unwrap().frames[0].p95_duration_ns = 45_000_000;
        let evidence = BTreeMap::from([("a".into(), old), ("b".into(), new)]);
        let image = compare_loaded(&before, &after, IssueKind::ImageOrBuffer, &evidence).unwrap();
        let actual = image.pss[0].absolute_kib.as_ref().unwrap();
        assert_eq!((actual.before_median, actual.after_median), (500, 400));
        assert_eq!(image.image_quality.before.unreviewed, 1);
        assert_eq!(image.image_quality.after.degraded, 1);
        assert_eq!(image.image_quality.after.acceptable, 0);
        let frame = image.frames[0].p95_duration_ns.as_ref().unwrap();
        assert_eq!(
            (frame.before_median, frame.after_median),
            (30_000_000, 45_000_000)
        );
        assert!(image.pss[1].absolute_kib.is_none()); // Don't replace missing with 0.
    }

    #[test]
    fn archived_comparison_keeps_valid_absolute_when_baseline_is_missing_and_excludes_sparse_peaks()
    {
        let root = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let a = run("a", 1, None, 600, Some(200));
        let b = run("b", 2, Some(100), 400, Some(150));
        let c = run("c", 3, Some(100), 900, None);
        for run in [a, b, c] {
            run.save(root.path()).unwrap();
        }
        let before = ["a".into(), "c".into()];
        let result = compare(
            root.path(),
            &before,
            &["b".into()],
            IssueKind::ImageOrBuffer,
            &BTreeMap::new(),
        )
        .unwrap();
        let java = &result.pss[0];
        assert_eq!(result.before_rounds, 2);
        assert_eq!(result.diagnosis.before_rounds, 2);
        let peak = java.absolute_kib.as_ref().unwrap();
        assert_eq!((peak.before_median, peak.before_samples), (600, 1));
        assert!(java.minus_baseline_kib.is_none());
    }

    #[test]
    fn churn_metrics_keep_each_channel_and_eligible_rounds_separate() {
        let a = run("a", 1, Some(100), 400, Some(150));
        let b = run("b", 2, Some(100), 400, Some(150));
        let c = run("c", 3, Some(100), 400, Some(150));
        let evidence = BTreeMap::from([
            (
                "a".into(),
                sidecar(
                    1,
                    100,
                    Some(GcObservation {
                        events: 4,
                        duration_ns: 1000,
                    }),
                    MIN_FRAME_SAMPLES,
                ),
            ),
            ("b".into(), sidecar(2, 500, None, MIN_FRAME_SAMPLES - 1)),
            (
                "c".into(),
                sidecar(
                    3,
                    25,
                    Some(GcObservation {
                        events: 0,
                        duration_ns: 0,
                    }),
                    MIN_FRAME_SAMPLES + 1,
                ),
            ),
        ]);
        let result = compare_loaded(&[a, b], &[c], IssueKind::Churn, &evidence).unwrap();
        assert!(result.pss.is_empty());
        let rate = result.allocations[0].bytes_per_second.as_ref().unwrap();
        assert_eq!(
            (
                rate.before_median,
                rate.before_min,
                rate.before_max,
                rate.before_samples,
                rate.after_median
            ),
            (300, 100, 500, 2, 25)
        );
        let gc = result.gc_events.unwrap();
        assert_eq!(
            (gc.before_samples, gc.before_median, gc.after_median),
            (1, 4, 0)
        );
        assert_eq!(result.gc_duration_ns.unwrap().before_median, 1_000);
        let frame = result.frames[0].p95_duration_ns.as_ref().unwrap();
        assert_eq!(
            (
                frame.before_samples,
                frame.before_median,
                frame.after_samples
            ),
            (1, 30_000_000, 1)
        );
        let drops = result.frames[0].dropped_per_thousand.as_ref().unwrap();
        assert_eq!(
            (
                drops.before_samples,
                drops.before_min,
                drops.before_max,
                drops.after_median
            ),
            (2, 167, 174, 160)
        );
    }

    #[test]
    fn separate_layers_mismatched_settings_and_duplicate_traces_never_pool() {
        let before = [run("a", 1, Some(100), 400, Some(150))];
        let after = [run("b", 2, Some(100), 400, Some(150))];
        let a = sidecar(1, 100, None, 24);
        let mut b = sidecar(2, 100, None, 24);
        b.trace.as_mut().unwrap().frames[0].layer = "Other layer".into();
        b.trace.as_mut().unwrap().allocations[0].heap = "libc.malloc".into();
        let mut evidence = BTreeMap::from([("a".into(), a), ("b".into(), b)]);
        let compare = |evidence: &BTreeMap<String, RoundEvidence>| {
            compare_loaded(&before, &after, IssueKind::Churn, evidence).unwrap()
        };
        let distinct = compare(&evidence);
        assert!(!distinct.incompatible_trace_settings);
        assert!(distinct.frames.iter().all(|r| r.p95_duration_ns.is_none()));
        assert!(
            distinct
                .allocations
                .iter()
                .all(|r| r.bytes_per_second.is_none())
        );

        let after_trace = evidence.get_mut("b").unwrap().trace.as_mut().unwrap();
        after_trace.window_duration_ns += 1;
        assert!(compare(&evidence).incompatible_trace_settings);
        let after_trace = evidence.get_mut("b").unwrap().trace.as_mut().unwrap();
        after_trace.window_duration_ns -= 1;
        after_trace.protocol.push_str(" (different)");
        assert!(compare(&evidence).incompatible_trace_settings);
        evidence
            .get_mut("b")
            .unwrap()
            .trace
            .as_mut()
            .unwrap()
            .digest = "01".repeat(32);
        let duplicated = compare(&evidence);
        assert_eq!(duplicated.duplicate_trace_rounds, 2);
        assert_eq!(
            (
                duplicated.before_trace_rounds,
                duplicated.after_trace_rounds
            ),
            (0, 0)
        );
    }

    #[test]
    fn rejects_non_independent_run_receipts_and_invalid_round_evidence() {
        let a = run("a", 9, Some(100), 400, Some(150));
        let b = run("b", 9, Some(100), 400, Some(150)); // Same boot/PID/start.
        assert!(compare_loaded(&[a], &[b], IssueKind::Cache, &BTreeMap::new()).is_err());
        let trace = sidecar(3, 0, None, 25);
        assert!(trace.validate().is_err());
        let mut trace = sidecar(3, 100, None, 25);
        let inner = trace.trace.as_mut().unwrap();
        inner.gc = Some(GcObservation {
            events: 1,
            duration_ns: inner.window_duration_ns + 1,
        });
        assert!(trace.validate().is_err());
        assert!(
            serde_json::from_value::<RoundEvidence>(serde_json::json!({
                "trace": null, "image_quality": null, "claimed_optimized": true
            }))
            .is_err()
        );
    }
}
