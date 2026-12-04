//! Shared CPU/allocation flame presentation; no profiler weights or identities.
use super::call_tree::{FirefoxChartCategory, firefox_chart_category, firefox_chart_color_values};
use super::*;

pub(crate) const ROW_HEIGHT: f32 = 16.;
pub(crate) const FONT_SIZE: f32 = 10.;
pub(crate) const MIN_LABEL_WIDTH: f32 = 32.;

/// Official Firefox Profiler foreground and background values.
pub(crate) fn background(dark: bool) -> Rgba {
    if dark { rgb(0x18181a) } else { rgb(0xffffff) }
}

pub(crate) fn foreground(dark: bool) -> Rgba {
    if dark { rgb(0xededf0) } else { rgb(0x000000) }
}

/// Selected stack-chart text follows the category style, not the app accent:
/// yellow keeps dark text, the opaque orange/green/blue fills use white.
pub(crate) fn text_color(dark: bool, label: &str, resource: &str, highlighted: bool) -> Rgba {
    if !highlighted {
        return foreground(dark);
    }
    match firefox_chart_category(label, resource) {
        FirefoxChartCategory::UserOrNative => foreground(dark),
        _ => rgb(0xffffff),
    }
}

/// CPU Photon fill, shared without changing each profiler's evidence semantics.
pub(crate) fn function_color(dark: bool, label: &str, resource: &str, highlighted: bool) -> Rgba {
    let (hex, alpha, highlighted_hex) =
        firefox_chart_color_values(dark, label, resource, highlighted);
    if highlighted {
        rgb(highlighted_hex)
    } else {
        rgb(hex).alpha(alpha)
    }
}

/// Bottom-up CPU flame geometry with even device-pixel X edges, a 0.8-device-
/// pixel right inset and a one-device-pixel row gap. Input remains unsnapped.
pub(crate) fn box_rect(
    block: Bounds<f32>,
    frame_width: f32,
    display_width: f32,
    display_height: f32,
    graph_height: f32,
    scale: f32,
) -> (f32, f32, f32, f32) {
    let left = block.origin.x / frame_width * display_width;
    let right = (block.origin.x + block.size.width) / frame_width * display_width;
    let top_offset = (display_height - graph_height).max(0.);
    let top = top_offset + graph_height - block.origin.y - block.size.height;
    let bottom = top + block.size.height;
    let scale = scale.max(1.);
    let left = (left * scale / 2.).round() * 2.;
    let right = (((right * scale / 2.).round()) * 2. - 0.8).max(left);
    let top = (top * scale).round();
    let bottom = ((bottom * scale).round() - 1.).max(top);
    (
        left / scale,
        top / scale,
        (right - left).max(0.) / scale,
        (bottom - top).max(1.) / scale,
    )
}

pub(crate) fn content_size(viewport: Size<Pixels>, graph_height: f32) -> Size<Pixels> {
    size(
        viewport.width.max(px(1.)),
        px(f32::from(viewport.height)
            .max(graph_height)
            .clamp(48., 4000.)),
    )
}

pub(crate) fn initial_offset(content: Size<Pixels>, viewport: Size<Pixels>) -> Point<Pixels> {
    point(px(0.), -(content.height - viewport.height).max(px(0.)))
}

pub(crate) fn label(text: impl Into<SharedString>, rect: (f32, f32, f32, f32), color: Rgba) -> Div {
    let (left, top, width, height) = rect;
    div()
        .absolute()
        .left(px(left + 3.))
        .top(px(top + 1.))
        .w(px((width - 6.).max(1.)))
        .h(px((height - 2.).max(1.)))
        .overflow_hidden()
        .text_size(px(FONT_SIZE))
        .text_color(color)
        .whitespace_nowrap()
        .text_ellipsis()
        .child(selectable(text.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn normalized_allocation_widths_use_the_same_cpu_pixel_geometry() {
        for scale in [1., 2., 3.] {
            let normalized = Bounds::new(point(0.25, 16.), size(0.5, ROW_HEIGHT));
            let packet = Bounds::new(point(256., 16.), size(512., ROW_HEIGHT));
            let actual = box_rect(normalized, 1., 900., 500., 64., scale);
            assert_eq!(actual, box_rect(packet, 1024., 900., 500., 64., scale));
            assert!((actual.1 - 468.).abs() < 0.001);
            assert!((actual.3 - (16. - 1. / scale)).abs() < 0.001);
        }
    }

    #[::core::prelude::v1::test]
    fn category_fills_and_text_follow_cpu_not_depth_or_application_accent() {
        assert_eq!(
            function_color(false, "malloc", "libc.so", false),
            rgb(0xffe900).alpha(0x70 as f32 / 255.)
        );
        assert_eq!(
            function_color(false, "malloc", "libc.so", true),
            rgb(0xffe129)
        );
        assert_eq!(
            function_color(true, "malloc", "libc.so", true),
            rgb(0xbe9b00)
        );
        assert_eq!(text_color(false, "malloc", "libc.so", true), rgb(0x000000));
        assert_eq!(text_color(true, "malloc", "libc.so", true), rgb(0xededf0));
        assert_eq!(
            function_color(false, "draw", "boot.oat", true),
            rgb(0x12bc00)
        );
        assert_eq!(text_color(false, "draw", "boot.oat", true), rgb(0xffffff));
        assert_eq!(background(false), rgb(0xffffff));
        assert_eq!(background(true), rgb(0x18181a));
    }

    #[::core::prelude::v1::test]
    fn labels_and_initial_scroll_keep_cpu_spacing_and_bottom_alignment() {
        assert_eq!(FONT_SIZE, 10.);
        let mut element = label("malloc", (20., 30., 100., ROW_HEIGHT), rgb(0));
        let style = element.style();
        assert_eq!(style.inset.left, Some(px(23.).into()));
        assert_eq!(style.inset.top, Some(px(31.).into()));
        assert_eq!(style.size.width, Some(px(94.).into()));
        assert_eq!(style.size.height, Some(px(14.).into()));
        let viewport = size(px(600.), px(200.));
        for graph_height in [32., 1280., 2048.] {
            let content = content_size(viewport, graph_height);
            let offset = initial_offset(content, viewport);
            assert_eq!(content.height + offset.y, viewport.height);
        }
    }
}
