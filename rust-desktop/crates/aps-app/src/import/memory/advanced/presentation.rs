//! Native-only presentation. Never derives totals from the paginated hotspot list.
use super::*;
use aps_perfetto::heap_profile::AllocationMetrics;

fn luminance(color: Rgba) -> f32 {
    let linear = |value: f32| {
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
}

fn action_colors(
    enabled: bool,
    primary: bool,
    colors: &studio::StudioColors,
) -> (Rgba, Rgba, Rgba) {
    if !enabled {
        (
            colors.panel,
            colors.muted_text.alpha(0.55),
            colors.border.alpha(0.5),
        )
    } else if primary {
        let foreground = if luminance(colors.panel.blend(colors.accent)) > 0.179 {
            rgb(0x000000)
        } else {
            colors.accent_text
        };
        (colors.accent, foreground, colors.accent)
    } else {
        (colors.panel, colors.text, colors.border)
    }
}

/// Restyle an existing control without replacing its identity, focus or handlers.
pub(super) fn action(
    button: Button,
    enabled: bool,
    primary: bool,
    colors: &studio::StudioColors,
) -> Button {
    let (background, foreground, border) = action_colors(enabled, primary, colors);
    button
        .bg(background)
        .text_color(foreground)
        .border_color(border)
}

/// Bound the context, not the analysis viewport, on the supported 600px window.
pub(super) fn context_max_height(window_height: f32) -> f32 {
    (window_height * 0.42).clamp(160., 320.)
}

fn metric_values(metrics: &AllocationMetrics) -> [(TextKey, String); 5] {
    [
        (
            TextKey::MemoryAllocationBytes,
            super::super::auxiliary::memory_bytes(metrics.allocated_bytes),
        ),
        (
            TextKey::MemoryAllocationNet,
            callstack::allocation_bytes(metrics.net_bytes),
        ),
        (
            TextKey::MemoryAllocationCount,
            metrics.allocated_count.to_string(),
        ),
        (
            TextKey::MemoryAllocationSamples,
            metrics.sample_records.to_string(),
        ),
        (
            TextKey::MemoryAllocationCallsites,
            metrics.callsites.to_string(),
        ),
    ]
}

pub(super) fn summary(
    metrics: &AllocationMetrics,
    language: Language,
    colors: &studio::StudioColors,
) -> Stateful<Div> {
    div()
        .id("native-allocation-summary")
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(studio::supporting(
            language.text(TextKey::MemoryAllocationScopeSummary),
            colors,
        ))
        .child(
            div()
                .flex()
                .flex_wrap()
                .bg(colors.panel)
                .border_1()
                .border_color(colors.border)
                .rounded(px(6.))
                .children(metric_values(metrics).into_iter().map(|(label, value)| {
                    div()
                        .flex_1()
                        .min_w(px(124.))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .px(px(12.))
                        .py(px(8.))
                        .child(studio::supporting(language.text(label), colors))
                        .child(
                            div()
                                .text_size(px(studio::FONT_TITLE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(studio::selectable(value)),
                        )
                })),
        )
}

pub(super) fn empty(
    language: Language,
    colors: &studio::StudioColors,
    loading: bool,
) -> Stateful<Div> {
    div()
        .id("native-allocation-empty")
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .bg(colors.panel)
        .border_1()
        .border_color(colors.border)
        .rounded(px(6.))
        .child(
            div()
                .h(px(32.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .px(px(12.))
                .child(studio::section_title(
                    language.text(TextKey::MemoryAllocationHotspots),
                    colors,
                )),
        )
        .child(studio::divider(colors))
        .child(
            div()
                .id("native-allocation-empty-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .p(px(24.))
                .child(
                    svg()
                        .data(include_bytes!(
                            "../../../../assets/navigation/ic_nav_memory_profiler.svg"
                        ))
                        .size(px(28.))
                        .text_color(colors.muted_text),
                )
                .child(
                    div()
                        .text_size(px(studio::FONT_TITLE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_center()
                        .child(language.text(if loading {
                            TextKey::MemoryAllocationLoading
                        } else {
                            TextKey::MemoryAllocationEmptyTitle
                        })),
                )
                .children((!loading).then(|| {
                    studio::supporting(language.text(TextKey::MemoryPageNativeHeapEmpty), colors)
                        .text_center()
                        .max_w(px(480.))
                }))
                .children((!loading).then(|| {
                    studio::supporting(language.text(TextKey::MemoryLiveNoSamples), colors)
                        .text_center()
                        .max_w(px(560.))
                })),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn short_windows_reserve_space_for_actual_analysis_rows() {
        for height in [600., 720., 861., 1200.] {
            // Shell/title/navigation/footer and analysis tabs/paging/gaps.
            let fixed_chrome = 230.;
            assert!(height - fixed_chrome - context_max_height(height) >= 110.);
        }
        let page = include_str!("../advanced.rs");
        assert!(page.contains("native-allocation-context"));
        assert!(page.contains("presentation::context_max_height("));
    }

    #[::core::prelude::v1::test]
    fn idle_actions_are_neutral_and_only_enabled_primary_actions_use_accent() {
        for dark in [false, true] {
            for accent in [
                rgb(0x0969da),
                rgb(0xffdf80),
                rgb(0xffffff),
                rgb(0x000000),
                rgb(0x777777),
            ] {
                let colors = studio::StudioColors::for_mode_with_accent(dark, accent);
                assert_eq!(
                    action_colors(true, false, &colors),
                    (colors.panel, colors.text, colors.border)
                );
                let (background, foreground, border) = action_colors(true, true, &colors);
                assert_eq!(background, accent);
                assert_eq!(border, accent);
                let a = luminance(colors.panel.blend(background));
                let b = luminance(foreground);
                assert!((a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5);
                assert_eq!(
                    action_colors(false, true, &colors),
                    action_colors(false, false, &colors)
                );
            }
        }
    }

    #[::core::prelude::v1::test]
    fn full_filter_summary_keeps_signed_net_and_independent_site_and_record_counts() {
        let values = metric_values(&AllocationMetrics {
            allocated_bytes: 2048,
            allocated_count: 31,
            net_bytes: -1024,
            net_count: -1,
            sample_records: 121,
            callsites: 107,
        });
        assert_eq!(
            values.map(|(_, value)| value),
            ["2.0 KiB", "-1.0 KiB", "31", "121", "107"]
        );
    }

    #[::core::prelude::v1::test]
    fn empty_surface_never_publishes_fake_metrics_or_adds_another_capture_slot() {
        let source = include_str!("presentation.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let empty = source.split_once("pub(super) fn empty(").unwrap().1;
        assert!(empty.contains("native-allocation-empty-scroll"));
        assert!(!empty.contains("metric_values("));
        assert!(!empty.contains("capture_action("));
        assert!(empty.contains("MemoryLiveNoSamples"));
    }
}
