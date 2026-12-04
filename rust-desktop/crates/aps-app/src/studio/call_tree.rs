//! CPU call-tree presentation shared with allocation sampling. Evidence and
//! expansion/selection remain owned by each profiler, not by these primitives.
use super::*;

pub(crate) const ROW_HEIGHT: f32 = 16.;
pub(crate) const HEADER_HEIGHT: f32 = 28.;
pub(crate) const COLUMN_WIDTHS: [f32; 4] = [95., 70., 70., 64.];
pub(crate) const CATEGORY_SWATCH_SIZE: f32 = 10.;
pub(crate) const CATEGORY_SWATCH_MARGIN: f32 = 2.;

pub(crate) fn row(colors: &StudioColors, index: usize, selected: bool) -> Div {
    div()
        .h(px(ROW_HEIGHT))
        .flex_shrink_0()
        .w_full()
        .flex()
        .items_center()
        .bg(if selected {
            colors.accent
        } else if index % 2 == 1 {
            colors.panel.blend(colors.toolbar.alpha(0.62))
        } else {
            colors.panel
        })
        .cursor_pointer()
}

pub(crate) fn value(text: impl Into<SharedString>, width: f32, color: Rgba) -> Div {
    div()
        .w(px(width))
        .flex_shrink_0()
        .px(px(5.))
        .text_size(px(FONT_SUPPORTING))
        .text_color(color)
        .whitespace_nowrap()
        .text_ellipsis()
        .child(selectable(text.into()))
}

pub(crate) fn function(depth: usize) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(2.))
        .flex_1()
        .min_w_0()
        .pl(px(depth.saturating_mul(10).min(400) as f32))
}

pub(crate) fn header(labels: [SharedString; 5], colors: &StudioColors) -> Div {
    let [total, inclusive, own, count, function] = labels;
    table_header_row(colors)
        .child(table_header_cell(Some(COLUMN_WIDTHS[0]), total, colors))
        .child(table_header_cell(Some(COLUMN_WIDTHS[1]), inclusive, colors))
        .child(table_header_cell(Some(COLUMN_WIDTHS[2]), own, colors))
        .child(table_header_cell(Some(COLUMN_WIDTHS[3]), count, colors))
        .child(table_header_cell(None, function, colors))
}

pub(crate) fn panel(colors: &StudioColors) -> Div {
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .bg(colors.panel)
        .border_1()
        .border_color(colors.border)
        .rounded(px(metrics::PANEL_RADIUS))
        .overflow_hidden()
}

/// Overestimate supporting-font width so deep/long labels remain reachable.
pub(crate) fn row_content_width(depth: usize, name_chars: usize, resource_chars: usize) -> f32 {
    COLUMN_WIDTHS.iter().sum::<f32>()
        + depth.saturating_mul(10).min(400) as f32
        + 18.
        + CATEGORY_SWATCH_SIZE
        + 2. * CATEGORY_SWATCH_MARGIN
        + 2.
        + 10.
        + 8.
        + 40.
        + (name_chars + resource_chars) as f32 * 8.
}

pub(crate) fn category_swatch(dark: bool, name: &str, resource: &str) -> Div {
    let (_, _, hex) = firefox_chart_color_values(dark, name, resource, true);
    div()
        .size(px(CATEGORY_SWATCH_SIZE))
        .flex_shrink_0()
        .mx(px(CATEGORY_SWATCH_MARGIN))
        .rounded(px(1.))
        .bg(rgb(hex))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FirefoxChartCategory {
    UserOrNative,
    Kernel,
    Runtime,
    OffCpu,
}

/// Match the category identity used by the bundled Firefox Profiler exporter:
/// User/Native is yellow, Kernel is orange, DEX/OAT/JIT is green, and the
/// scheduler pseudo-frame is Off-CPU blue.
pub(crate) fn firefox_chart_category(label: &str, resource: &str) -> FirefoxChartCategory {
    if (resource.contains("kallsyms") || resource.ends_with(".ko"))
        && (label == "__schedule" || label.starts_with("__schedule "))
    {
        FirefoxChartCategory::OffCpu
    } else if resource.contains("kallsyms") || resource.ends_with(".ko") {
        FirefoxChartCategory::Kernel
    } else if resource.ends_with(".vdex")
        || resource.ends_with(".oat")
        || resource == "[JIT app cache]"
    {
        FirefoxChartCategory::Runtime
    } else {
        FirefoxChartCategory::UserOrNative
    }
}

/// Return Firefox Profiler's Photon fill values as (normal RGB, normal alpha,
/// highlighted RGB). These values mirror `utils/colors.ts` and
/// `res/css/categories.css` in the bundled profiler.
pub(crate) fn firefox_chart_color_values(
    dark: bool,
    label: &str,
    resource: &str,
    highlighted: bool,
) -> (u32, f32, u32) {
    let category = firefox_chart_category(label, resource);
    let (light, dark_hex, normal_alpha, highlighted_light, highlighted_dark) = match category {
        FirefoxChartCategory::UserOrNative => {
            (0xffe900, 0xbe9b00, (0x70u8, 0x85u8), 0xffe129, 0xbe9b00)
        }
        FirefoxChartCategory::Kernel => (0xff9400, 0xd76e00, (0x60, 0x60), 0xff9400, 0xd76e00),
        FirefoxChartCategory::Runtime => (0x12bc00, 0x058b00, (0x60, 0x60), 0x12bc00, 0x058b00),
        FirefoxChartCategory::OffCpu => (0x0060df, 0x0060df, (0x60, 0x60), 0x0060df, 0x0060df),
    };
    let alpha = if highlighted {
        1.0
    } else {
        f32::from(if dark { normal_alpha.1 } else { normal_alpha.0 }) / 255.0
    };
    (
        if dark { dark_hex } else { light },
        alpha,
        if dark {
            highlighted_dark
        } else {
            highlighted_light
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn rows_keep_cpu_density_stripes_and_selection_in_both_themes() {
        for dark in [false, true] {
            let colors = StudioColors::for_mode_with_accent(dark, rgb(0x2478de));
            for (index, selected, expected) in [
                (0, false, colors.panel),
                (1, false, colors.panel.blend(colors.toolbar.alpha(0.62))),
                (1, true, colors.accent),
            ] {
                let mut element = row(&colors, index, selected);
                let style = element.style();
                assert_eq!(style.size.height, Some(px(16.).into()));
                assert_eq!(style.flex_shrink, Some(0.));
                assert_eq!(style.background, Some(expected.into()));
            }
        }
    }

    #[::core::prelude::v1::test]
    fn metric_columns_and_indentation_use_the_cpu_geometry() {
        for width in COLUMN_WIDTHS {
            let mut element = value("1.5 MiB", width, rgb(0xffffff));
            let style = element.style();
            assert_eq!(style.size.width, Some(px(width).into()));
            assert_eq!(style.flex_shrink, Some(0.));
            assert_eq!(style.padding.left, Some(px(5.).into()));
            assert_eq!(style.padding.right, Some(px(5.).into()));
        }
        for (depth, indent) in [(0, 0.), (4, 40.), (40, 400.), (usize::MAX, 400.)] {
            let mut element = function(depth);
            assert_eq!(element.style().padding.left, Some(px(indent).into()));
        }
        assert_eq!(
            row_content_width(4, 10, 20) - row_content_width(0, 10, 20),
            40.
        );
        assert_eq!(
            row_content_width(4, 11, 20) - row_content_width(4, 10, 20),
            8.
        );
        assert_eq!(
            row_content_width(usize::MAX, 10, 20),
            row_content_width(40, 10, 20)
        );
    }
}
