//! Display-only axes and paths; persisted observations remain KiB and milliseconds.
use crate::studio::StudioColors;
use aps_memory::diagnosis::DiagnosisSession;
use gpui_kit::{prelude::*, *};

#[derive(Debug)]
struct Scale {
    end_ms: u64,
    max_mib: f64,
}

impl Scale {
    fn new(end_ms: u64, points: &[(u64, Option<u64>)]) -> Self {
        let max = points
            .iter()
            .filter_map(|(_, value)| *value)
            .max()
            .unwrap_or(0);
        Self {
            end_ms,
            // A non-degenerate axis for zero/missing series, without inventing observations.
            max_mib: if max == 0 { 1. } else { max as f64 / 1024. },
        }
    }

    fn position(&self, plot: Bounds<Pixels>, ms: u64, kib: u64) -> Point<Pixels> {
        point(
            plot.origin.x + plot.size.width * (ms as f64 / self.end_ms.max(1) as f64) as f32,
            plot.origin.y + plot.size.height * (1. - kib as f64 / 1024. / self.max_mib) as f32,
        )
    }

    fn observations<'a>(
        &'a self,
        plot: Bounds<Pixels>,
        points: &'a [(u64, Option<u64>)],
    ) -> impl Iterator<Item = Point<Pixels>> + 'a {
        points
            .iter()
            .filter_map(move |&(ms, value)| value.map(|kib| self.position(plot, ms, kib)))
    }

    fn labels(&self) -> [String; 6] {
        [
            number(self.max_mib),
            number(self.max_mib / 2.),
            "0".into(),
            "0 s".into(),
            format!("{} s", number(self.end_ms as f64 / 2000.)),
            format!("{} s", number(self.end_ms as f64 / 1000.)),
        ]
    }
}

fn number(value: f64) -> String {
    if value == 0. {
        return "0".into();
    }
    if value >= 1_000_000. {
        return format!("{value:.3e}");
    }
    let decimals = (3. - value.log10().floor()).clamp(0., 6.) as usize;
    let text = format!("{value:.decimals$}");
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}

fn plot_bounds(bounds: Bounds<Pixels>, y_width: Pixels, end_width: Pixels) -> Bounds<Pixels> {
    let left = y_width + px(10.);
    let right = end_width / 2. + px(5.);
    Bounds::new(
        point(bounds.origin.x + left, bounds.origin.y + px(22.)),
        size(
            (bounds.size.width - left - right).max(px(1.)),
            bounds.size.height - px(46.),
        ),
    )
}

fn connects(
    a: (u64, Option<u64>),
    b: (u64, Option<u64>),
    max_gap: u64,
    heaps: &[(u64, u64)],
    stage_boundaries: &[u64],
) -> bool {
    a.1.is_some()
        && b.1.is_some()
        && b.0 >= a.0
        && b.0 - a.0 <= max_gap
        && !heaps.iter().any(|&(start, end)| start < b.0 && a.0 < end)
        && !stage_boundaries.iter().any(|&at| a.0 <= at && at <= b.0)
}

pub(in crate::import::memory) fn render(
    run: &DiagnosisSession,
    points: Vec<(u64, Option<u64>)>,
    category: bool,
    id: String,
    colors: &StudioColors,
) -> AnyElement {
    let scale = Scale::new(run.last_ms(), &points);
    let labels = scale.labels();
    let markers: Vec<_> = run.markers.iter().skip(1).map(|mark| mark.at_ms).collect();
    let heaps: Vec<_> = run
        .heaps
        .iter()
        .map(|heap| (heap.start_ms, heap.end_ms))
        .collect();
    let gap = run
        .sample_interval_ms
        .saturating_mul(if category { 2 } else { 3 });
    let border = colors.border;
    let accent = colors.accent;
    let text_color = colors.secondary_text;
    // Keep all three X ticks readable even when the surrounding panel is narrow.
    div()
        .id(SharedString::from(id))
        .w_full()
        .min_w_0()
        .overflow_x_scroll()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    let font = window.text_style().font();
                    let shape = |text: String| {
                        let len = text.len();
                        window.text_system().shape_line(
                            text.into(),
                            px(11.),
                            &[TextRun {
                                len,
                                font: font.clone(),
                                color: text_color.into(),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            }],
                            None,
                        )
                    };
                    let lines = labels.iter().cloned().map(&shape).collect::<Vec<_>>();
                    let unit = shape("MiB".into());
                    let y_width = lines[..3]
                        .iter()
                        .map(|line| line.width())
                        .fold(unit.width(), Pixels::max);
                    let plot = plot_bounds(bounds, y_width, lines[5].width());
                    window.paint_quad(fill(plot, border.alpha(0.15)));
                    for fraction in [0., 0.5, 1.] {
                        let y = plot.origin.y + plot.size.height * fraction;
                        window.paint_quad(fill(
                            Bounds::new(point(plot.origin.x, y), size(plot.size.width, px(1.))),
                            border,
                        ));
                        let x = plot.origin.x + plot.size.width * fraction;
                        window.paint_quad(fill(
                            Bounds::new(point(x, plot.origin.y), size(px(1.), plot.size.height)),
                            border.alpha(0.5),
                        ));
                    }
                    for &ms in &markers {
                        let x = scale.position(plot, ms, 0).x;
                        window.paint_quad(fill(
                            Bounds::new(point(x, plot.origin.y), size(px(1.), plot.size.height)),
                            border,
                        ));
                    }
                    let boundaries = if category { markers.as_slice() } else { &[] };
                    for pair in points.windows(2) {
                        if connects(pair[0], pair[1], gap, &heaps, boundaries) {
                            let mut path = PathBuilder::stroke(px(1.));
                            path.move_to(scale.position(plot, pair[0].0, pair[0].1.unwrap()));
                            path.line_to(scale.position(plot, pair[1].0, pair[1].1.unwrap()));
                            if let Ok(path) = path.build() {
                                window.paint_path(path, accent);
                            }
                        }
                    }
                    // Every valid observation is visible, including zero and isolated points.
                    for p in scale.observations(plot, &points) {
                        window.paint_quad(fill(
                            Bounds::new(point(p.x - px(1.5), p.y - px(1.5)), size(px(3.), px(3.))),
                            accent,
                        ));
                    }
                    let _ = unit.paint(
                        point(plot.origin.x - unit.width() - px(8.), bounds.origin.y),
                        px(14.),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                    for (index, line) in lines.iter().enumerate() {
                        let origin = if index < 3 {
                            point(
                                plot.origin.x - line.width() - px(8.),
                                plot.origin.y + plot.size.height * (index as f32 / 2.) - px(7.),
                            )
                        } else {
                            point(
                                plot.origin.x + plot.size.width * ((index - 3) as f32 / 2.)
                                    - line.width() / 2.,
                                plot.origin.y + plot.size.height + px(6.),
                            )
                        };
                        let _ = line.paint(origin, px(14.), TextAlign::Left, None, window, cx);
                    }
                },
            )
            .w_full()
            .min_w(px(300.))
            .h(px(110.)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Scale, connects, plot_bounds};
    use gpui_kit::{Bounds, point, px, size};

    #[test]
    fn mib_ticks_and_positions_share_the_same_scale_and_gutters() {
        let scale = Scale::new(
            4000,
            &[(0, Some(0)), (2000, Some(1024)), (4000, Some(2048))],
        );
        assert_eq!(scale.labels(), ["2", "1", "0", "0 s", "2 s", "4 s"]);
        let bounds = Bounds::new(point(px(17.), px(31.)), size(px(300.), px(110.)));
        let plot = plot_bounds(bounds, px(40.), px(30.));
        assert_eq!(
            scale.position(plot, 0, 0),
            point(plot.origin.x, plot.origin.y + plot.size.height)
        );
        assert_eq!(
            scale.position(plot, 4000, 2048),
            point(plot.origin.x + plot.size.width, plot.origin.y)
        );
        assert_eq!(
            scale.position(plot, 2000, 1024),
            point(
                plot.origin.x + plot.size.width / 2.,
                plot.origin.y + plot.size.height / 2.
            )
        );
        assert!(plot.origin.x - bounds.origin.x >= px(48.));
        assert!(plot.origin.x + plot.size.width + px(15.) < bounds.origin.x + bounds.size.width);
    }

    #[test]
    fn tiny_large_zero_and_missing_values_keep_readable_non_degenerate_axes() {
        for max in [1, 1024, u64::MAX] {
            let scale = Scale::new(1, &[(1, Some(max))]);
            let labels = scale.labels();
            let upper: f64 = labels[0].parse().unwrap();
            let middle: f64 = labels[1].parse().unwrap();
            assert!(middle > 0. && middle < upper);
            assert!((upper / scale.max_mib - 1.).abs() < 0.001);
            assert_eq!(labels[4], "0.0005 s");
            assert_eq!(labels[5], "0.001 s");
        }
        for points in [vec![(0, Some(0))], vec![(0, None)], vec![]] {
            let scale = Scale::new(0, &points);
            assert_eq!(scale.max_mib, 1.);
            assert!(scale.max_mib.is_finite());
            assert_eq!(scale.labels(), ["1", "0.5", "0", "0 s", "0 s", "0 s"]);
        }
    }

    #[test]
    fn isolated_observations_are_drawn_without_filling_missing_values() {
        let points = [
            (0, Some(0)),
            (1000, None),
            (2000, Some(1024)),
            (9000, Some(512)),
        ];
        let scale = Scale::new(9000, &points);
        let plot = plot_bounds(
            Bounds::new(point(px(0.), px(0.)), size(px(300.), px(110.))),
            px(40.),
            px(30.),
        );
        let dots = scale.observations(plot, &points).collect::<Vec<_>>();
        assert_eq!(dots.len(), 3);
        assert_eq!(dots[0], scale.position(plot, 0, 0));
        assert_eq!(dots[1], scale.position(plot, 2000, 1024));
        assert_eq!(dots[2], scale.position(plot, 9000, 512));
        assert!(
            points
                .windows(2)
                .all(|pair| !connects(pair[0], pair[1], 6000, &[], &[]))
        );
    }

    #[test]
    fn zero_is_an_observation_but_missing_gaps_heaps_and_category_stages_break_paths() {
        let a = (2000, Some(0));
        let b = (6000, Some(1024));
        assert!(connects(a, b, 4000, &[], &[]));
        assert!(!connects(a, (6000, None), 6000, &[], &[]));
        assert!(!connects((2000, None), b, 6000, &[], &[]));
        assert!(!connects(a, b, 3999, &[], &[]));
        assert!(!connects(a, b, 6000, &[(3000, 4000)], &[]));
        assert!(connects(a, b, 6000, &[(6000, 7000)], &[]));
        assert!(!connects(a, b, 4000, &[], &[4000]));
        assert!(!connects(a, b, 4000, &[], &[2000]));
        assert!(!connects(a, b, 4000, &[], &[6000]));
        let later = (7000, Some(2));
        assert!(connects(a, later, 2000 * 3, &[], &[]));
        assert!(!connects(a, later, 2000 * 2, &[], &[]));
    }
}
