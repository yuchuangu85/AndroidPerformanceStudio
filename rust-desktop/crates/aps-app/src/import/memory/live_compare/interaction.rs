//! Pure chart hit-testing and keyboard-equivalent interval actions.
use super::super::analysis::TimeRange;
use std::{collections::BTreeSet, time::Duration};

pub(super) fn pointer_time(
    position: f32,
    origin: f32,
    width: f32,
    range: TimeRange,
) -> Option<Duration> {
    let x = position - origin;
    if !position.is_finite()
        || !origin.is_finite()
        || !width.is_finite()
        || width <= 0.0
        || !(0.0..=width).contains(&x)
        || range.end < range.start
    {
        return None;
    }
    Some(
        range.start
            + range
                .end
                .saturating_sub(range.start)
                .mul_f64((x / width) as f64),
    )
}

pub(super) fn selected_interval(a: Duration, b: Duration) -> Option<TimeRange> {
    let range = TimeRange {
        start: a.min(b),
        end: a.max(b),
    };
    (range.end - range.start >= Duration::from_millis(10)).then_some(range)
}

pub(super) fn interval_at_cursor(range: TimeRange, cursor: Duration, start: bool) -> TimeRange {
    let (a, b) = if start {
        (cursor, range.end)
    } else {
        (range.start, cursor)
    };
    TimeRange {
        start: a.min(b),
        end: a.max(b),
    }
}

pub(super) fn cursor_step(
    times: impl Iterator<Item = Duration>,
    cursor: Option<Duration>,
    forward: bool,
    range: TimeRange,
) -> Option<Duration> {
    let times: BTreeSet<_> = times.filter(|time| range.contains(*time)).collect();
    match (cursor, forward) {
        (None, true) => times.first().copied(),
        (None, false) => times.last().copied(),
        (Some(cursor), true) => times.into_iter().find(|time| *time > cursor),
        (Some(cursor), false) => times.into_iter().rev().find(|time| *time < cursor),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(value: u64) -> Duration {
        Duration::from_secs(value)
    }
    fn range() -> TimeRange {
        TimeRange {
            start: secs(10),
            end: secs(20),
        }
    }

    #[test]
    fn pointer_mapping_uses_plot_bounds_and_actual_shared_time() {
        assert_eq!(
            pointer_time(150.0, 100.0, 200.0, range()),
            Some(Duration::from_millis(12_500))
        );
        assert_eq!(pointer_time(100.0, 100.0, 200.0, range()), Some(secs(10)));
        assert_eq!(pointer_time(300.0, 100.0, 200.0, range()), Some(secs(20)));
        for (x, width) in [
            (99.0, 200.0),
            (301.0, 200.0),
            (100.0, 0.0),
            (f32::NAN, 200.0),
        ] {
            assert_eq!(pointer_time(x, 100.0, width, range()), None);
        }
    }

    #[test]
    fn reversed_drag_and_button_selection_have_the_same_ordered_interval() {
        let drag = selected_interval(secs(18), secs(12)).unwrap();
        assert_eq!((drag.start, drag.end), (secs(12), secs(18)));
        assert_eq!(selected_interval(secs(12), secs(12)), None);
        let start = interval_at_cursor(range(), secs(12), true);
        let end = interval_at_cursor(start, secs(18), false);
        assert_eq!((end.start, end.end), (drag.start, drag.end));
    }

    #[test]
    fn previous_next_choose_real_observations_not_interpolated_values() {
        let times = [secs(5), secs(10), secs(12), secs(12), secs(18), secs(21)];
        assert_eq!(
            cursor_step(times.into_iter(), None, false, range()),
            Some(secs(18))
        );
        assert_eq!(
            cursor_step(times.into_iter(), None, true, range()),
            Some(secs(10))
        );
        assert_eq!(
            cursor_step(times.into_iter(), Some(secs(12)), true, range()),
            Some(secs(18))
        );
        assert_eq!(
            cursor_step(times.into_iter(), Some(secs(12)), false, range()),
            Some(secs(10))
        );
        assert_eq!(
            cursor_step(times.into_iter(), Some(secs(18)), true, range()),
            None
        );
    }
}
