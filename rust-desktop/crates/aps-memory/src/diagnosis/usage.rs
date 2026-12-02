//! Classified App Summary PSS for one diagnostic process. These reported
//! categories are not Java object sizes, allocation totals, or GPU residency.

use super::{
    DiagnosisHeap, DiagnosisSample, DiagnosisSession, DiagnosisStage, DiagnosisState,
    MetricComparison,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryBreakdown {
    pub java_heap_kib: Option<u64>,
    pub native_heap_kib: Option<u64>,
    pub graphics_kib: Option<u64>,
    pub code_kib: Option<u64>,
    pub stack_kib: Option<u64>,
    pub private_other_kib: Option<u64>,
    pub system_kib: Option<u64>,
}

impl MemoryBreakdown {
    pub fn is_empty(&self) -> bool {
        MemoryCategory::ALL
            .iter()
            .all(|category| category.value(self).is_none())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemoryCategory {
    JavaHeap,
    NativeHeap,
    Graphics,
    Code,
    Stack,
    PrivateOther,
    System,
}

impl MemoryCategory {
    pub const ALL: [Self; 7] = [
        Self::JavaHeap,
        Self::NativeHeap,
        Self::Graphics,
        Self::Code,
        Self::Stack,
        Self::PrivateOther,
        Self::System,
    ];

    pub const fn key(self) -> &'static str {
        match self {
            Self::JavaHeap => "javaHeap",
            Self::NativeHeap => "nativeHeap",
            Self::Graphics => "graphics",
            Self::Code => "code",
            Self::Stack => "stack",
            Self::PrivateOther => "privateOther",
            Self::System => "system",
        }
    }

    pub const fn value(self, values: &MemoryBreakdown) -> Option<u64> {
        match self {
            Self::JavaHeap => values.java_heap_kib,
            Self::NativeHeap => values.native_heap_kib,
            Self::Graphics => values.graphics_kib,
            Self::Code => values.code_kib,
            Self::Stack => values.stack_kib,
            Self::PrivateOther => values.private_other_kib,
            Self::System => values.system_kib,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StageUsage {
    /// Samples fully within the stage, including failed probes.
    pub attempted: usize,
    /// In-stage observations that contain this particular PSS row.
    pub observed: usize,
    /// Closed-stage coverage eligible for peak deltas. This does not guarantee
    /// that short spikes between samples were captured.
    pub continuous: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UsagePoint {
    /// End of the sample (or of the last sample contributing to a platform)
    /// on the session's host-relative time axis, not a device trace timestamp.
    pub at_ms: u64,
    pub kib: u64,
}

/// Follow-up priorities based on reported PSS, not leak or attribution verdicts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UsageFinding {
    PeakResources,
    CooldownAboveBaseline,
    PeakCooldownUnverified,
}

impl UsageFinding {
    pub const fn key(self) -> &'static str {
        match self {
            Self::PeakResources => "peakResources",
            Self::CooldownAboveBaseline => "cooldownAboveBaseline",
            Self::PeakCooldownUnverified => "peakCooldownUnverified",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CategoryUsage {
    pub category: MemoryCategory,
    pub baseline: StageUsage,
    pub reproduce: StageUsage,
    pub cooldown: StageUsage,
    pub baseline_endpoint: Option<UsagePoint>,
    pub reproduction_peak: Option<UsagePoint>,
    pub reproduction_platform: Option<UsagePoint>,
    pub cooldown_endpoint: Option<UsagePoint>,
}

impl CategoryUsage {
    pub fn finding(&self) -> Option<UsageFinding> {
        let baseline = self.baseline_endpoint?.kib;
        let tolerance = noise_tolerance(baseline);
        let raised_peak = self
            .reproduction_peak
            .map(|peak| peak.kib)
            .filter(|peak| peak.saturating_sub(baseline) > tolerance);
        match self.cooldown_endpoint {
            Some(cooldown) if cooldown.kib.saturating_sub(baseline) > tolerance => {
                Some(UsageFinding::CooldownAboveBaseline)
            }
            Some(cooldown)
                if raised_peak.is_some_and(|p| p.saturating_sub(cooldown.kib) > tolerance) =>
            {
                Some(UsageFinding::PeakResources)
            }
            None if raised_peak.is_some() => Some(UsageFinding::PeakCooldownUnverified),
            _ => None,
        }
    }
}

fn noise_tolerance(kib: u64) -> u64 {
    64.max(kib / 20)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CategoryComparison {
    pub category: MemoryCategory,
    pub peak_minus_baseline: Option<MetricComparison>,
    pub platform_minus_baseline: Option<MetricComparison>,
    pub cooldown_minus_baseline: Option<MetricComparison>,
}

struct StageSamples<'a> {
    start: Option<u64>,
    end: Option<u64>,
    rows: Vec<&'a DiagnosisSample>,
}

impl StageSamples<'_> {
    fn usage(
        &self,
        category: MemoryCategory,
        max_gap_ms: u64,
        interval_ms: u64,
        heaps: &[DiagnosisHeap],
    ) -> (
        StageUsage,
        Option<UsagePoint>,
        Option<UsagePoint>,
        Option<UsagePoint>,
    ) {
        let point = |row: &DiagnosisSample| {
            category.value(&row.breakdown).map(|kib| UsagePoint {
                at_ms: row.end_ms,
                kib,
            })
        };
        let observed = self.rows.iter().filter_map(|row| point(row)).count();
        let aligned = |row: &DiagnosisSample| row.end_ms.saturating_sub(row.start_ms) <= max_gap_ms;
        let last = self.rows.last().copied();
        let heap_gap = |start, end| {
            heaps
                .iter()
                .any(|heap| heap.start_ms < end && start < heap.end_ms)
        };
        let near_end = |row: &DiagnosisSample| {
            self.end.is_some_and(|end| {
                end.saturating_sub(row.end_ms) <= max_gap_ms && !heap_gap(row.end_ms, end)
            }) && aligned(row)
        };
        let cadence_ok = |rows: &[&DiagnosisSample]| {
            rows.iter().all(|row| aligned(row))
                && rows.windows(2).all(|rows| {
                    rows[1]
                        .end_ms
                        .checked_sub(rows[0].end_ms)
                        .is_some_and(|gap| gap <= max_gap_ms)
                })
        };
        let continuous = observed >= 3
            && observed == self.rows.len()
            && cadence_ok(&self.rows)
            && last.is_some_and(near_end)
            && self.rows.first().zip(last).is_some_and(|(first, last)| {
                last.end_ms.saturating_sub(first.end_ms) >= interval_ms
            })
            && self.start.is_some_and(|start| {
                self.rows
                    .first()
                    .is_some_and(|row| row.end_ms.saturating_sub(start) <= max_gap_ms)
            })
            && self
                .start
                .zip(self.end)
                .is_some_and(|(start, end)| !heap_gap(start, end));
        let coverage = StageUsage {
            attempted: self.rows.len(),
            observed,
            continuous,
        };
        let endpoint = last.filter(|row| near_end(row)).and_then(point);
        // On ties choose the first observed occurrence, not the last.
        let peak = self
            .rows
            .iter()
            .filter_map(|row| point(row))
            .max_by(|a, b| a.kib.cmp(&b.kib).then_with(|| b.at_ms.cmp(&a.at_ms)));
        // A platform is a stable tail, not a claim about the entire stage.
        // Do not look past a missing last attempt or a preceding gap.
        let platform = (|| {
            let endpoint = endpoint?;
            let rows = self.rows.get(self.rows.len().checked_sub(3)?..)?;
            if !cadence_ok(rows)
                || heap_gap(rows[0].start_ms, endpoint.at_ms)
                || endpoint.at_ms.saturating_sub(rows[0].end_ms) < interval_ms
            {
                return None;
            }
            let mut values = [point(rows[0])?.kib, point(rows[1])?.kib, endpoint.kib];
            values.sort_unstable();
            (values[2] - values[0] <= noise_tolerance(values[1])).then_some(UsagePoint {
                at_ms: endpoint.at_ms,
                kib: values[1],
            })
        })();
        (coverage, endpoint, peak, platform)
    }
}

pub fn summarize(run: &DiagnosisSession) -> Vec<CategoryUsage> {
    let mut stages = [
        DiagnosisStage::Baseline,
        DiagnosisStage::Reproduce,
        DiagnosisStage::Cooldown,
    ]
    .map(|stage| {
        let marker = run.markers.iter().position(|row| row.stage == stage);
        StageSamples {
            start: marker.map(|index| run.markers[index].at_ms),
            end: marker
                .and_then(|index| run.markers.get(index + 1).map(|next| next.at_ms))
                .or_else(|| {
                    // An interrupted/draft/partial run has no completed
                    // cooldown checkpoint even if it has durable samples.
                    (stage == DiagnosisStage::Cooldown && run.state == DiagnosisState::Completed)
                        .then_some(run.ended_ms)
                        .flatten()
                }),
            rows: Vec::new(),
        }
    });
    for row in &run.samples {
        if let Some(stage) = run.stage_for_interval(row.start_ms, row.end_ms) {
            let index = match stage {
                DiagnosisStage::Baseline => 0,
                DiagnosisStage::Reproduce => 1,
                DiagnosisStage::Cooldown => 2,
            };
            stages[index].rows.push(row);
        }
    }
    let interval = run.sample_interval_ms;
    let gap = interval.saturating_mul(2);
    MemoryCategory::ALL
        .into_iter()
        .map(|category| {
            let (baseline, baseline_endpoint, _, _) =
                stages[0].usage(category, gap, interval, &run.heaps);
            let (reproduce, _, reproduction_peak, reproduction_platform) =
                stages[1].usage(category, gap, interval, &run.heaps);
            let (cooldown, cooldown_endpoint, _, _) =
                stages[2].usage(category, gap, interval, &run.heaps);
            CategoryUsage {
                category,
                baseline,
                reproduce,
                cooldown,
                baseline_endpoint,
                reproduction_peak,
                reproduction_platform,
                cooldown_endpoint,
            }
        })
        .collect()
}

pub(super) fn compare(
    before: &[DiagnosisSession],
    after: &[DiagnosisSession],
) -> Vec<CategoryComparison> {
    let before = before.iter().map(summarize).collect::<Vec<_>>();
    let after = after.iter().map(summarize).collect::<Vec<_>>();
    MemoryCategory::ALL
        .into_iter()
        .enumerate()
        .map(|(index, category)| {
            let delta = |metric: fn(&CategoryUsage) -> Option<UsagePoint>| {
                let values = |runs: &[Vec<CategoryUsage>]| {
                    runs.iter()
                        .filter_map(|run| {
                            let row = &run[index];
                            Some(
                                i128::from(metric(row)?.kib)
                                    - i128::from(row.baseline_endpoint?.kib),
                            )
                        })
                        .collect()
                };
                super::compare_values(values(&before), values(&after))
            };
            CategoryComparison {
                category,
                peak_minus_baseline: delta(|row| {
                    row.reproduction_peak.filter(|_| row.reproduce.continuous)
                }),
                platform_minus_baseline: delta(|row| row.reproduction_platform),
                cooldown_minus_baseline: delta(|row| row.cooldown_endpoint),
            }
        })
        .collect()
}
