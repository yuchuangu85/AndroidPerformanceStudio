//! Read-only projections of one process segment. Missing observations never
//! become zero; presentation transforms do not alter the recorded evidence.
use super::{HISTORY_WINDOW, MetricKey, MetricSection, Series, TimedSample, meminfo::MetricUnit};
use std::time::Duration;

pub(super) const MAX_PAIR_SKEW: Duration = Duration::from_millis(1_500);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum DisplayMode {
    #[default]
    Absolute,
    Delta,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TimeRange {
    pub start: Duration,
    pub end: Duration,
}

impl TimeRange {
    pub fn contains(self, time: Duration) -> bool {
        self.start <= time && time <= self.end
    }

    fn contains_attempt(self, sample: &TimedSample) -> bool {
        self.contains(sample.started) && self.contains(sample.elapsed)
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct AnalysisState {
    pub mode: DisplayMode,
    pub cursor: Option<Duration>,
    pub selection: Option<TimeRange>,
}

pub(super) fn window(elapsed: Duration) -> TimeRange {
    TimeRange {
        start: elapsed.saturating_sub(HISTORY_WINDOW),
        end: elapsed,
    }
}

pub(super) fn metric_value(
    series: &Series,
    key: &MetricKey,
    sample: &TimedSample,
    mode: DisplayMode,
) -> Option<i128> {
    if sample.error.is_some() {
        return None;
    }
    let value = i128::from(*sample.metrics.as_ref()?.get(key)?);
    match mode {
        DisplayMode::Absolute => Some(value),
        DisplayMode::Delta => Some(value - i128::from(baseline_value(series, key)?)),
    }
}

fn baseline_value(series: &Series, key: &MetricKey) -> Option<u64> {
    let baseline = series.baseline.as_ref()?;
    baseline.error.is_none().then_some(())?;
    baseline.metrics.as_ref()?.get(key).copied()
}

#[derive(Debug)]
pub(super) struct MetricSummary {
    pub current: Option<u64>,
    pub baseline: Option<u64>,
    pub delta: Option<i128>,
    pub peak: Option<u64>,
    pub minimum: Option<u64>,
    /// Arithmetic mean of observed samples, not a time-weighted process mean.
    pub mean: Option<f64>,
    pub observed: usize,
    pub attempts: usize,
}

pub(super) fn metric_summary(series: &Series, key: &MetricKey, range: TimeRange) -> MetricSummary {
    let attempts: Vec<_> = series
        .samples
        .iter()
        .filter(|s| range.contains_attempt(s))
        .collect();
    let values: Vec<_> = attempts
        .iter()
        .filter_map(|s| {
            if s.error.is_some() {
                None
            } else {
                s.metrics.as_ref()?.get(key).copied()
            }
        })
        .collect();
    let current = series.current_value(key);
    let baseline = baseline_value(series, key);
    MetricSummary {
        current,
        baseline,
        delta: current
            .zip(baseline)
            .map(|(current, baseline)| i128::from(current) - i128::from(baseline)),
        peak: values.iter().copied().max(),
        minimum: values.iter().copied().min(),
        mean: (!values.is_empty())
            .then(|| values.iter().map(|value| *value as f64).sum::<f64>() / values.len() as f64),
        observed: values.len(),
        attempts: attempts.len(),
    }
}

/// The closest actual attempt, including failures. Never search for an older
/// successful value across a gap, interpolate, or manufacture a timestamp.
pub(super) fn point_at(series: &Series, time: Duration) -> Option<&TimedSample> {
    series
        .samples
        .iter()
        .filter(|sample| sample.elapsed.abs_diff(time) <= MAX_PAIR_SKEW)
        .min_by(|left, right| {
            left.elapsed
                .abs_diff(time)
                .cmp(&right.elapsed.abs_diff(time))
                .then_with(|| right.elapsed.cmp(&left.elapsed))
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PairIssue {
    Unavailable,
    TimeSkew,
    Incompatible,
}

/// First device minus the other device, in the key's ORIGINAL unit. Only
/// canonical fields have a shared semantic contract; OEM labels alone do not.
pub(super) fn pair_difference(
    left: &Series,
    right: &Series,
    key: &MetricKey,
    time: Duration,
) -> Result<i128, PairIssue> {
    if !standard_metric(key) {
        return Err(PairIssue::Incompatible);
    }
    if left.ended || right.ended {
        return Err(PairIssue::Unavailable);
    }
    let at = |series: &Series| -> Result<(Duration, Duration, u64), PairIssue> {
        let sample = point_at(series, time).ok_or(PairIssue::TimeSkew)?;
        if sample.error.is_some() {
            return Err(PairIssue::Unavailable);
        }
        let value = *sample
            .metrics
            .as_ref()
            .and_then(|metrics| metrics.get(key))
            .ok_or(PairIssue::Unavailable)?;
        if sample.duration() > MAX_PAIR_SKEW {
            return Err(PairIssue::TimeSkew);
        }
        Ok((sample.started, sample.elapsed, value))
    };
    let (left_start, left_end, left_value) = at(left)?;
    let (right_start, right_end, right_value) = at(right)?;
    if left_start.abs_diff(right_start) > MAX_PAIR_SKEW
        || left_end.abs_diff(right_end) > MAX_PAIR_SKEW
    {
        return Err(PairIssue::TimeSkew);
    }
    Ok(i128::from(left_value) - i128::from(right_value))
}

fn standard_metric(key: &MetricKey) -> bool {
    match (key.section, key.unit) {
        (MetricSection::Summary, MetricUnit::Kib) => {
            matches!(
                key.category.as_str(),
                "Total"
                    | "Java Heap"
                    | "Native Heap"
                    | "Code"
                    | "Stack"
                    | "Graphics"
                    | "Private Other"
                    | "System"
                    | "Unknown"
            ) && matches!(key.measure.as_str(), "PSS" | "RSS" | "Swap PSS")
        }
        (MetricSection::Detail, MetricUnit::Kib) => {
            matches!(
                key.category.as_str(),
                "Total"
                    | "Native Heap"
                    | "Dalvik Heap"
                    | "Dalvik Other"
                    | "Stack"
                    | "Ashmem"
                    | "Other dev"
                    | "EGL mtrack"
                    | "GL mtrack"
                    | "Other mtrack"
                    | "Unknown"
                    | ".so mmap"
                    | ".jar mmap"
                    | ".apk mmap"
                    | ".ttf mmap"
                    | ".dex mmap"
                    | ".oat mmap"
                    | ".art mmap"
                    | "Other mmap"
            ) && matches!(
                key.measure.as_str(),
                "PSS"
                    | "RSS"
                    | "Swap PSS"
                    | "Private Dirty"
                    | "Private Clean"
                    | "Shared Dirty"
                    | "Shared Clean"
                    | "Heap Size"
                    | "Heap Alloc"
                    | "Heap Free"
            )
        }
        (MetricSection::Objects, MetricUnit::Count) => {
            key.measure == "Count"
                && matches!(
                    key.category.as_str(),
                    "Views"
                        | "ViewRootImpl"
                        | "AppContexts"
                        | "Activities"
                        | "Assets"
                        | "AssetManagers"
                        | "Local Binders"
                        | "Proxy Binders"
                        | "Death Recipients"
                        | "Parcel count"
                        | "WebViews"
                )
        }
        (MetricSection::Objects, MetricUnit::Kib) => {
            key.category == "Parcel memory" && key.measure == "Size"
        }
        (MetricSection::Sql, MetricUnit::Kib) => {
            key.measure == "Size"
                && matches!(
                    key.category.as_str(),
                    "MEMORY_USED" | "PAGECACHE_OVERFLOW" | "MALLOC_SIZE"
                )
        }
        _ => false,
    }
}

pub(super) struct BreakdownRow {
    pub key: MetricKey,
    pub value: u64,
    pub percent: Option<f64>,
}

pub(super) struct PssBreakdown {
    pub total: u64,
    pub rows: Vec<BreakdownRow>,
    /// Signed discrepancy from THIS view's original Total PSS. It is not a
    /// fabricated category, nor a reason to alter any reported row.
    pub difference: i128,
}

pub(super) fn pss_breakdown(series: &Series, section: MetricSection) -> Option<PssBreakdown> {
    if !matches!(section, MetricSection::Summary | MetricSection::Detail) || series.error.is_some()
    {
        return None;
    }
    let sample = series.samples.back()?;
    let metrics = sample.metrics.as_ref()?;
    let total_key = MetricKey {
        section,
        category: "Total".into(),
        measure: "PSS".into(),
        unit: MetricUnit::Kib,
    };
    let total = *metrics.get(&total_key)?;
    let rows: Vec<_> = sample
        .accounting
        .iter()
        .filter(|key| {
            key.section == section
                && key.measure == "PSS"
                && key.unit == MetricUnit::Kib
                && key.category != "Total"
        })
        .filter_map(|key| {
            let value = *metrics.get(key)?;
            Some(BreakdownRow {
                key: key.clone(),
                value,
                percent: (total != 0).then(|| value as f64 * 100.0 / total as f64),
            })
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    let difference = i128::from(total) - rows.iter().map(|row| i128::from(row.value)).sum::<i128>();
    Some(PssBreakdown {
        total,
        rows,
        difference,
    })
}

pub(super) struct GrowthRow {
    pub key: MetricKey,
    pub delta: i128,
}

pub(super) fn top_growth(series: &Series, section: MetricSection, limit: usize) -> Vec<GrowthRow> {
    if !matches!(section, MetricSection::Summary | MetricSection::Detail) || series.error.is_some()
    {
        return Vec::new();
    }
    let Some(current) = series.samples.back() else {
        return Vec::new();
    };
    let Some(baseline) = &series.baseline else {
        return Vec::new();
    };
    let mut rows: Vec<_> = current
        .accounting
        .intersection(&baseline.accounting)
        .filter(|key| {
            key.section == section
                && key.measure == "PSS"
                && key.unit == MetricUnit::Kib
                && key.category != "Total"
        })
        .filter_map(|key| {
            let delta = metric_value(series, key, current, DisplayMode::Delta)?;
            (delta > 0).then(|| GrowthRow {
                key: key.clone(),
                delta,
            })
        })
        .collect();
    rows.sort_by(|a, b| b.delta.cmp(&a.delta).then_with(|| a.key.cmp(&b.key)));
    rows.truncate(limit.min(50));
    rows
}

#[cfg(test)]
mod tests {
    use super::super::{Session, Target};
    use super::*;
    use aps_platform::CancellationToken;
    use std::{
        collections::{BTreeSet, VecDeque},
        time::Instant,
    };

    fn key(section: MetricSection, category: &str, measure: &str) -> MetricKey {
        MetricKey {
            section,
            category: category.into(),
            measure: measure.into(),
            unit: MetricUnit::Kib,
        }
    }

    fn total() -> MetricKey {
        key(MetricSection::Summary, "Total", "PSS")
    }

    fn sample(start_ms: u64, end_ms: u64, values: &[(MetricKey, u64)]) -> TimedSample {
        TimedSample {
            started: Duration::from_millis(start_ms),
            elapsed: Duration::from_millis(end_ms),
            metrics: Some(values.iter().cloned().collect()),
            accounting: values
                .iter()
                .filter(|(key, _)| key.category != "Total" && key.measure == "PSS")
                .map(|(key, _)| key.clone())
                .collect(),
            error: None,
        }
    }

    fn series(points: Vec<TimedSample>) -> Series {
        let mut series = Series::new(Target {
            serial: "device".into(),
            device_name: "device".into(),
            pid: 42,
            process_name: "com.app".into(),
            package_name: "com.app".into(),
        });
        series.samples = points.into();
        series
    }

    fn make_session(series: Vec<Series>) -> Session {
        Session {
            id: 1,
            started: Instant::now(),
            stopped_at: Some(Duration::from_secs(10)),
            cancel: CancellationToken::new(),
            series,
            analysis: AnalysisState::default(),
        }
    }

    #[test]
    fn freezes_each_baseline_without_later_rolling_eviction_or_missing_value_backfill() {
        let metric = total();
        let first = sample(900, 1_000, &[(metric.clone(), 100)]);
        let mut session = make_session(vec![series(vec![first.clone()]), series(vec![first])]);
        session.series[1].error = Some("timeout".into());
        session.set_baseline();
        assert_eq!(baseline_value(&session.series[0], &metric), Some(100));
        assert!(session.series[1].baseline.is_none());
        session.series[0].samples =
            VecDeque::from([sample(130_000, 130_100, &[(metric.clone(), 80)])]);
        let current = session.series[0].samples.back().unwrap();
        assert_eq!(
            metric_value(&session.series[0], &metric, current, DisplayMode::Delta),
            Some(-20)
        );
        assert_eq!(baseline_value(&session.series[0], &metric), Some(100));
        session.series[0]
            .samples
            .push_back(sample(131_000, 131_100, &[]));
        session.set_baseline();
        assert_eq!(
            baseline_value(&session.series[0], &metric),
            None,
            "missing new baseline must not retain an old metric"
        );
        let fresh = make_session(vec![series(Vec::new())]);
        assert!(fresh.series[0].baseline.is_none());
        assert_eq!(fresh.analysis.mode, DisplayMode::Absolute);
    }

    #[test]
    fn deltas_keep_zero_negative_and_full_unsigned_range_without_overflow() {
        let metric = total();
        let mut device = series(vec![sample(1_000, 1_100, &[(metric.clone(), 0)])]);
        device.baseline = Some(sample(0, 100, &[(metric.clone(), u64::MAX)]));
        let point = device.samples.back().unwrap();
        assert_eq!(
            metric_value(&device, &metric, point, DisplayMode::Absolute),
            Some(0)
        );
        assert_eq!(
            metric_value(&device, &metric, point, DisplayMode::Delta),
            Some(-i128::from(u64::MAX))
        );
        let absent = key(MetricSection::Summary, "Total", "RSS");
        assert_eq!(
            metric_value(&device, &absent, point, DisplayMode::Delta),
            None
        );
        device.baseline = None;
        assert_eq!(
            metric_value(&device, &metric, point, DisplayMode::Delta),
            None
        );
    }

    #[test]
    fn selected_statistics_use_only_fully_contained_attempts_and_never_zero_fill() {
        let metric = total();
        let mut failed = sample(3_000, 3_200, &[]);
        failed.metrics = None;
        failed.error = Some("timeout".into());
        let device = series(vec![
            sample(900, 1_100, &[(metric.clone(), 999)]), // crosses range start
            sample(1_500, 1_600, &[(metric.clone(), 0)]),
            sample(2_000, 2_100, &[(metric.clone(), 20)]),
            failed,
            sample(3_500, 3_600, &[]),
            sample(3_900, 4_100, &[(metric.clone(), 999)]), // crosses range end
        ]);
        let summary = metric_summary(
            &device,
            &metric,
            TimeRange {
                start: Duration::from_secs(1),
                end: Duration::from_secs(4),
            },
        );
        assert_eq!(
            (summary.minimum, summary.peak, summary.mean),
            (Some(0), Some(20), Some(10.0))
        );
        assert_eq!((summary.observed, summary.attempts), (2, 4));
        assert_eq!(
            summary.current,
            Some(999),
            "live current is independent of selected statistics"
        );
        let old_range = TimeRange {
            start: Duration::from_secs(20),
            end: Duration::from_secs(25),
        };
        let summary = metric_summary(&device, &metric, old_range);
        assert_eq!(
            (summary.peak, summary.mean, summary.observed),
            (None, None, 0)
        );
    }

    #[test]
    fn cursor_uses_actual_nearest_attempt_including_gaps_not_interpolation() {
        let metric = total();
        let mut failed = sample(1_900, 2_000, &[]);
        failed.error = Some("timeout".into());
        failed.metrics = None;
        let device = series(vec![sample(900, 1_000, &[(metric, 20)]), failed]);
        assert_eq!(
            point_at(&device, Duration::from_millis(1_500))
                .unwrap()
                .error
                .as_deref(),
            Some("timeout"),
            "tie selects newer actual attempt, not older success"
        );
        assert!(point_at(&device, Duration::from_secs(4)).is_none());
    }

    #[test]
    fn instantaneous_pair_difference_rejects_missing_slow_skewed_or_vendor_data() {
        let metric = total();
        let left = series(vec![sample(1_000, 1_100, &[(metric.clone(), 0)])]);
        let right = series(vec![sample(1_250, 1_350, &[(metric.clone(), u64::MAX)])]);
        let now = Duration::from_millis(1_500);
        assert_eq!(
            pair_difference(&left, &right, &metric, now),
            Ok(-i128::from(u64::MAX))
        );
        assert_eq!(
            pair_difference(&left, &right, &metric, Duration::from_secs(10)),
            Err(PairIssue::TimeSkew)
        );
        let slow = series(vec![sample(0, 2_000, &[(metric.clone(), 3)])]);
        assert_eq!(
            pair_difference(&left, &slow, &metric, now),
            Err(PairIssue::TimeSkew)
        );
        let skew = series(vec![sample(3_000, 3_100, &[(metric.clone(), 3)])]);
        assert_eq!(
            pair_difference(&left, &skew, &metric, Duration::from_secs(2)),
            Err(PairIssue::TimeSkew)
        );
        let missing = series(vec![sample(1_000, 1_100, &[])]);
        assert_eq!(
            pair_difference(&left, &missing, &metric, now),
            Err(PairIssue::Unavailable)
        );
        let vendor = key(MetricSection::Summary, "Vendor heap", "PSS");
        let vendor_device = series(vec![sample(1_000, 1_100, &[(vendor.clone(), 2)])]);
        assert_eq!(
            pair_difference(&vendor_device, &vendor_device, &vendor, now),
            Err(PairIssue::Incompatible)
        );
        let mut failure = series(vec![
            sample(500, 600, &[(metric.clone(), 1)]),
            sample(1_000, 1_100, &[]),
        ]);
        failure.samples.back_mut().unwrap().error = Some("timeout".into());
        failure.samples.back_mut().unwrap().metrics = None;
        assert_eq!(
            pair_difference(&left, &failure, &metric, now),
            Err(PairIssue::Unavailable)
        );
        failure.ended = true;
        assert_eq!(
            pair_difference(&left, &failure, &metric, now),
            Err(PairIssue::Unavailable)
        );
    }

    #[test]
    fn partitions_use_only_same_sample_top_level_pss_and_keep_signed_discrepancy() {
        let summary_total = total();
        let summary_java = key(MetricSection::Summary, "Java Heap", "PSS");
        let summary_vendor = key(MetricSection::Summary, "OEM row", "PSS");
        let detail_total = key(MetricSection::Detail, "Total", "PSS");
        let detail_dalvik = key(MetricSection::Detail, "Dalvik Heap", "PSS");
        let nested = key(MetricSection::Detail, ".Heap", "PSS");
        let heap_alloc = key(MetricSection::Detail, "Dalvik Heap", "Heap Alloc");
        let rss = key(MetricSection::Summary, "Unknown", "RSS");
        let mut point = sample(
            1_000,
            1_100,
            &[
                (summary_total, 100),
                (summary_java.clone(), 80),
                (summary_vendor.clone(), 30),
                (detail_total, 90),
                (detail_dalvik.clone(), 70),
                (nested.clone(), 60),
                (heap_alloc, 300),
                (rss, 900),
            ],
        );
        point.accounting.remove(&nested);
        let device = series(vec![point]);
        let summary = pss_breakdown(&device, MetricSection::Summary).unwrap();
        assert_eq!((summary.total, summary.difference), (100, -10));
        assert_eq!(summary.rows.len(), 2);
        assert_eq!(
            summary
                .rows
                .iter()
                .find(|row| row.key == summary_vendor)
                .unwrap()
                .percent,
            Some(30.0)
        );
        let detail = pss_breakdown(&device, MetricSection::Detail).unwrap();
        assert_eq!((detail.total, detail.difference), (90, 20));
        assert_eq!(detail.rows.len(), 1);
        assert_eq!(detail.rows[0].key, detail_dalvik);
        assert!(pss_breakdown(&device, MetricSection::Objects).is_none());
    }

    #[test]
    fn top_growth_requires_both_accounting_views_and_never_treats_missing_as_added() {
        let native = key(MetricSection::Summary, "Native Heap", "PSS");
        let graphics = key(MetricSection::Summary, "Graphics", "PSS");
        let new_vendor = key(MetricSection::Summary, "New vendor row", "PSS");
        let mut device = series(vec![sample(
            2_000,
            2_100,
            &[
                (native.clone(), 15),
                (graphics.clone(), 40),
                (new_vendor, 900),
            ],
        )]);
        device.baseline = Some(sample(
            0,
            100,
            &[(native.clone(), 10), (graphics.clone(), 20)],
        ));
        let top = top_growth(&device, MetricSection::Summary, 5);
        assert_eq!(
            top.iter()
                .map(|row| (&row.key, row.delta))
                .collect::<Vec<_>>(),
            vec![(&graphics, 20), (&native, 5)]
        );
        assert!(top_growth(&device, MetricSection::Detail, 5).is_empty());
        device.samples.back_mut().unwrap().accounting = BTreeSet::new();
        assert!(top_growth(&device, MetricSection::Summary, 5).is_empty());
    }

    #[test]
    fn expired_selection_does_not_silently_become_the_live_window() {
        let mut session = make_session(vec![]);
        let selected = TimeRange {
            start: Duration::from_secs(1),
            end: Duration::from_secs(2),
        };
        session.analysis.selection = Some(selected);
        assert_eq!(session.display_range(Duration::from_secs(200)), selected);
        session.analysis.selection = None;
        assert_eq!(
            session.display_range(Duration::from_secs(200)),
            TimeRange {
                start: Duration::from_secs(80),
                end: Duration::from_secs(200)
            }
        );
    }
}
