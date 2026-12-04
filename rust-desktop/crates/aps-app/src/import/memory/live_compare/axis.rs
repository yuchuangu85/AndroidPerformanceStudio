//! Shared numeric Y axis for desktop charts and standalone reports.
use super::meminfo::MetricUnit;

/// A shared axis for signed baseline deltas. Zero is always visible, but a
/// missing value is still absent; the scale never supplies missing samples.
pub(super) struct SignedAxisScale {
    pub minimum: i128,
    pub maximum: i128,
    unit: MetricUnit,
}

impl SignedAxisScale {
    pub fn new(minimum: i128, maximum: i128, unit: MetricUnit) -> Self {
        let mut low = minimum.min(maximum).min(0);
        let mut high = minimum.max(maximum).max(0);
        let minimum_span = match unit {
            MetricUnit::Kib => 1024,
            MetricUnit::Count => 2,
        };
        if high.saturating_sub(low) < minimum_span {
            if low == 0 {
                high = minimum_span;
            } else if high == 0 {
                low = -minimum_span;
            } else {
                low = low.min(-minimum_span / 2);
                high = high.max(minimum_span / 2);
            }
        }
        Self {
            minimum: low,
            maximum: high,
            unit,
        }
    }

    /// Top, middle, bottom. Positions use the same axis as `fraction`.
    pub fn ticks(&self) -> [(f32, String); 3] {
        [0.0, 0.5, 1.0].map(|position| {
            let raw =
                self.maximum as f64 - (self.maximum as f64 - self.minimum as f64) * position as f64;
            let label = match self.unit {
                MetricUnit::Kib => format!("{:.2}", raw / 1024.0),
                MetricUnit::Count if raw.fract() == 0.0 => format!("{raw:.0}"),
                MetricUnit::Count => format!("{raw:.1}"),
            };
            (position, label)
        })
    }

    /// Bottom-to-top fraction, clamped only for drawing outside the scale.
    pub fn fraction(&self, value: i128) -> f32 {
        let span = self.maximum as f64 - self.minimum as f64;
        ((value as f64 - self.minimum as f64) / span).clamp(0.0, 1.0) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn memory_ticks_are_in_mib_and_span_the_same_scale_as_the_curve() {
        let scale = SignedAxisScale::new(0, 8192, MetricUnit::Kib);
        assert_eq!(scale.maximum, 8192);
        assert_eq!(
            scale.ticks(),
            [
                (0.0, "8.00".into()),
                (0.5, "4.00".into()),
                (1.0, "0.00".into())
            ]
        );
    }
    #[test]
    fn empty_small_and_count_axes_keep_distinct_ticks() {
        for max in [0, 1, 64] {
            assert_eq!(
                SignedAxisScale::new(0, max, MetricUnit::Kib)
                    .ticks()
                    .map(|(_, s)| s),
                ["1.00", "0.50", "0.00"]
            );
        }
        assert_eq!(
            SignedAxisScale::new(0, 3, MetricUnit::Count)
                .ticks()
                .map(|(_, s)| s),
            ["3", "1.5", "0"]
        );
        assert_eq!(SignedAxisScale::new(0, 0, MetricUnit::Count).maximum, 2);
    }

    #[test]
    fn signed_memory_axis_uses_negative_positive_and_zero_on_one_scale() {
        let scale = SignedAxisScale::new(-4096, 8192, MetricUnit::Kib);
        assert_eq!(scale.minimum, -4096);
        assert_eq!(scale.maximum, 8192);
        assert_eq!(
            scale.ticks(),
            [
                (0.0, "8.00".into()),
                (0.5, "2.00".into()),
                (1.0, "-4.00".into())
            ]
        );
        assert_eq!(scale.fraction(-4096), 0.0);
        assert_eq!(scale.fraction(8192), 1.0);
        assert!((scale.fraction(0) - 1.0 / 3.0).abs() < f32::EPSILON);
    }

    #[test]
    fn tiny_signed_and_one_sided_ranges_keep_legible_distinct_labels() {
        for (min, max) in [(0, 0), (1, 2), (-1, 0), (-1, 1)] {
            let scale = SignedAxisScale::new(min, max, MetricUnit::Kib);
            assert!(scale.minimum <= min.min(0));
            assert!(scale.maximum >= max.max(0));
            let labels = scale.ticks().map(|(_, text)| text);
            assert_ne!(labels[0], labels[1]);
            assert_ne!(labels[1], labels[2]);
        }
        assert_eq!(
            SignedAxisScale::new(-3, 0, MetricUnit::Count).ticks(),
            [(0.0, "0".into()), (0.5, "-1.5".into()), (1.0, "-3".into())]
        );
    }

    #[test]
    fn signed_axis_handles_full_unsigned_differences_without_integer_overflow() {
        let large = i128::from(u64::MAX);
        let scale = SignedAxisScale::new(-large, large, MetricUnit::Kib);
        assert_eq!(scale.minimum, -large);
        assert_eq!(scale.maximum, large);
        assert_eq!(scale.fraction(-large), 0.0);
        assert_eq!(scale.fraction(0), 0.5);
        assert_eq!(scale.fraction(large), 1.0);
        assert_eq!(scale.ticks()[1].1, "0.00");
    }
}
