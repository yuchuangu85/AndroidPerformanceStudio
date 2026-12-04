//! Offline HTML snapshot of the retained live-memory comparison history.

use super::analysis::{
    DisplayMode, PairIssue, TimeRange, metric_summary, metric_value, pair_difference, point_at,
    pss_breakdown, top_growth,
};
use super::axis::SignedAxisScale;
use super::detail;
use super::{
    HISTORY_WINDOW, MetricKey, MetricSection, Series, Session, TimedSample, meminfo::MetricUnit,
};
use crate::import::export::MAX_EXPORT_BYTES;
use aps_ui_foundation::{Language, TextKey};
use std::{
    collections::BTreeSet,
    fmt::{self, Write as _},
    ops::RangeInclusive,
    time::Duration,
};

const RAW_PREVIEW_BYTES: usize = 16 * 1024;
const SECTIONS: [(MetricSection, &str, TextKey); 5] = [
    (
        MetricSection::Summary,
        "summary",
        TextKey::MemoryCompareSummary,
    ),
    (
        MetricSection::Detail,
        "detail",
        TextKey::MemoryCompareDetail,
    ),
    (
        MetricSection::Objects,
        "objects",
        TextKey::MemoryCompareObjects,
    ),
    (MetricSection::Sql, "sql", TextKey::MemoryCompareSql),
    (
        MetricSection::Budget,
        "budget",
        TextKey::MemoryCompareBudget,
    ),
];

/// Render a captured session using the elapsed time at the moment of capture.
pub(super) fn render_html(
    session: &Session,
    elapsed: Duration,
    language: Language,
) -> Result<String, String> {
    let language = language.resolved();
    let mut html = BoundedHtml(String::new());
    render(&mut html, session, elapsed, language).map_err(|_| {
        format!(
            "{} ({MAX_EXPORT_BYTES} bytes)",
            language.text(TextKey::MemoryCompareReportSizeLimit)
        )
    })?;
    Ok(html.0)
}

struct BoundedHtml(String);

impl fmt::Write for BoundedHtml {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if text.len() > MAX_EXPORT_BYTES - self.0.len() {
            return Err(fmt::Error);
        }
        self.0.push_str(text);
        Ok(())
    }
}

fn render(
    html: &mut BoundedHtml,
    session: &Session,
    elapsed: Duration,
    language: Language,
) -> fmt::Result {
    let title = Esc(language.text(TextKey::MemoryCompareReportTitle));
    let raw = Esc(language.text(TextKey::MemoryCompareReportRaw));
    let state = language.text(if session.running() {
        TextKey::MemoryCompareRunning
    } else {
        TextKey::MemoryCompareStopped
    });
    let unavailable = language.text(TextKey::MemoryCompareUnavailable);
    write!(
        html,
        r#"<!doctype html><html lang="{}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'"><title>{}</title><style>{CSS}</style></head><body><div class="report-shell">"#,
        language.locale(),
        title,
    )?;
    write!(
        html,
        r##"<nav class="report-nav" aria-label="{}"><a id="nav-capture" href="#capture">{}</a>"##,
        Esc(language.text(TextKey::MemoryCompareReportSkipTo)),
        Esc(language.text(TextKey::MemoryCompareCapture))
    )?;
    for (_, id, label) in SECTIONS {
        write!(
            html,
            r##"<a id="nav-{id}" href="#{id}">{}</a>"##,
            Esc(language.text(label))
        )?;
        if id == "summary" {
            write!(
                html,
                r##"<a id="nav-growth" href="#growth">{}</a>"##,
                Esc(language.text(TextKey::MemoryCompareGrowthAnalysis))
            )?;
        }
    }
    write!(
        html,
        r##"<a id="nav-app-info" href="#app-info">{}</a><a id="nav-notes" href="#notes">{}</a><a id="nav-raw" href="#raw">{raw}</a></nav><main class="report-content" id="report-content" tabindex="0"><header><h1>{}</h1><dl><dt>{}</dt><dd>{}</dd></dl></header>"##,
        Esc(language.text(TextKey::MemoryCompareAppInfo)),
        Esc(language.text(TextKey::MemoryCompareNotes)),
        title,
        Esc(language.text(TextKey::MemoryCompareReportSessionId)),
        session.id,
    )?;
    render_overall(html, session, language)?;
    let first = elapsed.saturating_sub(HISTORY_WINDOW);
    let window = first..=elapsed;
    let statistics_range = session.display_range(elapsed);
    render_analysis_context(html, session, statistics_range, &window, language)?;
    write!(
        html,
        r#"<section id="capture" class="report-panel"><h2>{}</h2>"#,
        Esc(language.text(TextKey::MemoryCompareCapture))
    )?;
    render_devices(html, session, language)?;
    html.write_str("</section>")?;

    let mut metrics = BTreeSet::new();
    for key in session
        .series
        .iter()
        .flat_map(|s| window_samples(s, &window))
        .filter_map(|s| s.metrics.as_ref())
        .flat_map(|m| m.keys())
    {
        metrics.insert(key);
        // Each distinct metric requires at least its enclosing article tags.
        if metrics.len() > MAX_EXPORT_BYTES / "<article></article>".len() {
            return Err(fmt::Error);
        }
    }
    for (section, id, label) in SECTIONS {
        write!(
            html,
            r#"<section id="{id}" class="report-panel"><h2>{}</h2>"#,
            Esc(language.text(label))
        )?;
        if section == MetricSection::Summary {
            render_accounting(html, session, section, language)?;
        }
        let keys: Vec<_> = metrics
            .iter()
            .copied()
            .filter(|key| key.section == section)
            .collect();
        if keys.is_empty() {
            write!(html, "<p>{}</p>", Esc(unavailable))?;
        } else if section == MetricSection::Objects {
            render_objects_table(
                html,
                session,
                &keys,
                &window,
                statistics_range,
                elapsed,
                language,
            )?;
        } else if section == MetricSection::Summary {
            for key in keys {
                write!(
                    html,
                    "<article><h3>{} / {}</h3>",
                    Esc(&key.category),
                    Esc(&key.measure)
                )?;
                render_metric_analysis(html, session, key, statistics_range, elapsed, language)?;
                html.write_str("</article>")?;
            }
        } else if section == MetricSection::Detail {
            for group in detail::grouped(&keys, None) {
                write!(
                    html,
                    "<div class=\"detail-group\" data-group=\"{}\"><h3>{}</h3>",
                    group.kind.class(),
                    Esc(language.text(group.kind.label()))
                )?;
                for source in group.sources {
                    html.write_str("<div class=\"detail-source\">")?;
                    if let Some(name) = source.name {
                        write!(html, "<h4 class=\"detail-source-label\">{}</h4>", Esc(name))?;
                    }
                    write!(
                        html,
                        "<div class=\"metric-grid\" style=\"--metric-min-width:{}px\">",
                        194 + session.series.len() * 144
                    )?;
                    for key in source.keys {
                        render_metric(
                            html,
                            session,
                            key,
                            &window,
                            statistics_range,
                            elapsed,
                            language,
                        )?;
                    }
                    html.write_str("</div></div>")?;
                }
                html.write_str("</div>")?;
            }
        } else {
            write!(
                html,
                "<div class=\"metric-grid\" style=\"--metric-min-width:{}px\">",
                194 + session.series.len() * 144
            )?;
            for key in keys {
                render_metric(
                    html,
                    session,
                    key,
                    &window,
                    statistics_range,
                    elapsed,
                    language,
                )?;
            }
            html.write_str("</div>")?;
        }
        html.write_str("</section>")?;
        if section == MetricSection::Summary {
            write!(
                html,
                r#"<section id="growth" class="report-panel"><h2>{}</h2>"#,
                Esc(language.text(TextKey::MemoryCompareGrowthAnalysis))
            )?;
            render_growth(html, session, language)?;
            html.write_str("</section>")?;
        }
    }
    render_app_info(html, session, language)?;
    write!(
        html,
        "<section id=\"notes\" class=\"report-panel\"><h2>{}</h2><article class=\"notes-card\"><ol>",
        Esc(language.text(TextKey::MemoryCompareNotes))
    )?;
    for key in [
        TextKey::MemoryCompareIntro,
        TextKey::MemoryCompareSelectedDevices,
        TextKey::MemoryCompareMetricNote,
        TextKey::MemoryCompareObservationNote,
        TextKey::MemoryCompareTimingNote,
    ] {
        let text = if key == TextKey::MemoryCompareSelectedDevices {
            language.format(key, &[("count", &session.series.len())])
        } else {
            language.text(key).to_owned()
        };
        write!(html, "<li>{}</li>", Esc(&text))?;
    }
    html.write_str("</ol></article></section>")?;
    write!(
        html,
        r#"<section id="raw" class="report-panel"><h2>{raw}</h2><div class="raw-comparison"><div class="raw-grid">"#
    )?;
    for (index, series) in session.series.iter().enumerate() {
        write!(
            html,
            "<details class=\"raw-device\" open><summary>{}{} · PID {}</summary><p class=\"raw-process\">{}</p>",
            Swatch(index),
            Esc(device_name(series)),
            series.target.pid,
            Esc(&series.target.process_name),
        )?;
        if let Some(raw) = &series.latest_raw {
            let preview = raw.floor_char_boundary(RAW_PREVIEW_BYTES.min(raw.len()));
            // Keep the report bounded while retaining a browser-readable preview.
            write!(html, "<pre>\n{}</pre>", Esc(&raw[..preview]))?;
            if preview < raw.len() {
                write!(
                    html,
                    "<p>{}</p>",
                    Esc(language.text(TextKey::MemoryCompareReportRawTruncated))
                )?;
            }
        } else {
            write!(html, "<p>{}</p>", Esc(unavailable))?;
        }
        html.write_str("</details>")?;
    }
    html.write_str("</div></div>")?;
    for (index, series) in session.series.iter().enumerate() {
        render_attempts(html, index, series, language)?;
    }
    write!(
        html,
        "</section></main><footer class=\"report-status\">{} · {}</footer></div></body></html>",
        Esc(state),
        Esc(&language.format(
            TextKey::MemoryCompareElapsed,
            &[
                ("time", &format!("{:.3}", elapsed.as_secs_f64())),
                ("window", &HISTORY_WINDOW.as_secs())
            ],
        ))
    )
}

fn device_name(series: &Series) -> &str {
    let suffix = format!(" ({})", series.target.serial);
    series
        .target
        .device_name
        .strip_suffix(&suffix)
        .unwrap_or(&series.target.device_name)
}

fn comparison_start(
    html: &mut BoundedHtml,
    session: &Session,
    class: &str,
    language: Language,
) -> fmt::Result {
    write!(
        html,
        "<div class=\"table {class}\"><table class=\"comparison-table\" style=\"--columns:{}\"><thead><tr><th scope=\"col\">{}</th>",
        session.series.len() + 1,
        Esc(language.text(TextKey::MemoryCompareName))
    )?;
    for (index, series) in session.series.iter().enumerate() {
        write!(
            html,
            "<th scope=\"col\"><span class=\"device-name\" style=\"color:{}\">{}{}</span></th>",
            Color(index),
            Swatch(index),
            Esc(device_name(series))
        )?;
    }
    html.write_str("</tr></thead><tbody>")
}

fn comparison_row(
    html: &mut BoundedHtml,
    title: &str,
    values: impl IntoIterator<Item = Option<String>>,
) -> fmt::Result {
    write!(html, "<tr><th scope=\"row\">{}</th>", Esc(title))?;
    for value in values {
        html.write_str("<td>")?;
        if let Some(value) = value {
            write!(html, "{}", Esc(&value))?;
        } else {
            html.write_str("&mdash;")?;
        }
        html.write_str("</td>")?;
    }
    html.write_str("</tr>")
}

fn comparison_end(html: &mut BoundedHtml) -> fmt::Result {
    html.write_str("</tbody></table></div>")
}

fn metric_text(
    value: Option<i128>,
    unit: MetricUnit,
    signed: bool,
    language: Language,
) -> Option<String> {
    value.map(|value| {
        let number = match (unit, signed) {
            (MetricUnit::Kib, true) => format!("{:+.2}", value as f64 / 1024.),
            (MetricUnit::Kib, false) => format!("{:.2}", value as f64 / 1024.),
            (MetricUnit::Count, true) => format!("{value:+}"),
            (MetricUnit::Count, false) => value.to_string(),
        };
        format!(
            "{number} {}",
            language.text(match unit {
                MetricUnit::Kib => TextKey::MemoryCompareMegabyte,
                MetricUnit::Count => TextKey::MemoryCompareCount,
            })
        )
    })
}

fn render_overall(html: &mut BoundedHtml, session: &Session, language: Language) -> fmt::Result {
    comparison_start(html, session, "overall-values", language)?;
    for measure in ["PSS", "RSS", "Swap PSS"] {
        let key = MetricKey {
            section: MetricSection::Summary,
            category: "Total".into(),
            measure: measure.into(),
            unit: MetricUnit::Kib,
        };
        comparison_row(
            html,
            &format!("Total {measure}"),
            session.series.iter().map(|series| {
                Some(
                    metric_text(
                        series.current_value(&key).map(i128::from),
                        key.unit,
                        false,
                        language,
                    )
                    .unwrap_or_else(|| "-".to_owned()),
                )
            }),
        )?;
    }
    comparison_end(html)
}

fn render_app_info(html: &mut BoundedHtml, session: &Session, language: Language) -> fmt::Result {
    write!(
        html,
        "<section id=\"app-info\" class=\"report-panel\"><h2>{}</h2><p>{}</p>",
        Esc(language.text(TextKey::MemoryCompareAppInfo)),
        Esc(language.text(TextKey::MemoryCompareAppInfoNote))
    )?;
    comparison_start(html, session, "app-info-comparison", language)?;
    for (label, values) in super::app_info::comparison_rows(&session.series, language) {
        comparison_row(html, language.text(label), values.into_iter().map(Some))?;
    }
    comparison_end(html)?;
    html.write_str("</section>")
}

fn render_devices(html: &mut BoundedHtml, session: &Session, language: Language) -> fmt::Result {
    write!(
        html,
        "<section id=\"devices\"><h3>{}</h3>",
        Esc(language.text(TextKey::MemoryCompareReportDevices))
    )?;
    comparison_start(html, session, "device-comparison", language)?;
    comparison_row(
        html,
        "PID",
        session
            .series
            .iter()
            .map(|series| Some(series.target.pid.to_string())),
    )?;
    comparison_row(
        html,
        language.text(TextKey::MemoryCompareReportProcess),
        session
            .series
            .iter()
            .map(|series| Some(series.target.process_name.clone())),
    )?;
    comparison_row(
        html,
        "serial",
        session
            .series
            .iter()
            .map(|series| Some(series.target.serial.clone())),
    )?;
    comparison_row(
        html,
        language.text(TextKey::MemoryCompareReportRetainedSamples),
        session.series.iter().map(|series| {
            Some(format!(
                "{} / {}",
                series
                    .samples
                    .iter()
                    .filter(|sample| sample.metrics.is_some())
                    .count(),
                series.samples.len()
            ))
        }),
    )?;
    comparison_row(
        html,
        language.text(TextKey::MemoryCompareReportLastAttemptElapsed),
        session.series.iter().map(|series| {
            series
                .samples
                .back()
                .map(|sample| Time(sample.elapsed).to_string())
        }),
    )?;
    comparison_row(
        html,
        language.text(TextKey::MemoryCompareReportLatestError),
        session.series.iter().map(|series| series.error.clone()),
    )?;
    comparison_end(html)?;
    html.write_str("</section>")
}

fn render_analysis_context(
    html: &mut BoundedHtml,
    session: &Session,
    statistics_range: TimeRange,
    window: &RangeInclusive<Duration>,
    language: Language,
) -> fmt::Result {
    write!(
        html,
        "<div class=\"analysis-context\"><p class=\"analysis-mode\">{}</p><p>{}</p>",
        Esc(language.text(match session.analysis.mode {
            DisplayMode::Absolute => TextKey::MemoryCompareAbsolute,
            DisplayMode::Delta => TextKey::MemoryCompareDeltaMode,
        })),
        Esc(&language.format(
            TextKey::MemoryCompareSelectedRange,
            &[
                (
                    "start",
                    &format!("{:.3}", statistics_range.start.as_secs_f64())
                ),
                ("end", &format!("{:.3}", statistics_range.end.as_secs_f64()))
            ]
        ))
    )?;
    if let Some(cursor) = session.analysis.cursor {
        write!(
            html,
            "<p>{}</p>",
            Esc(&language.format(
                TextKey::MemoryCompareCursor,
                &[("time", &format!("{:.3}", cursor.as_secs_f64()))]
            ))
        )?;
    }
    write!(
        html,
        "<p>{} {} &ndash; {}. {}</p></div>",
        Esc(language.text(TextKey::MemoryCompareReportChartWindow)),
        Time(*window.start()),
        Time(*window.end()),
        Esc(language.text(TextKey::MemoryCompareReportWindowNote))
    )
}

/// Keep each device's actual observation interval; shared chart positions are
/// not a claim that separate devices were sampled simultaneously.
fn render_attempts(
    html: &mut BoundedHtml,
    index: usize,
    series: &Series,
    language: Language,
) -> fmt::Result {
    write!(
        html,
        "<details class=\"attempt-evidence\"><summary>{}{} · {}</summary>",
        Swatch(index),
        Esc(device_name(series)),
        Esc(language.text(TextKey::MemoryCompareReportAttempts)),
    )?;
    match &series.identity {
        Some(identity) => write!(
            html,
            "<dl><dt>{}</dt><dd>{}</dd><dt>PID</dt><dd>{}</dd><dt>boot_id</dt><dd>{}</dd><dt>start_ticks</dt><dd>{}</dd></dl>",
            Esc(language.text(TextKey::MemoryCompareReportDevice)),
            Esc(&identity.serial),
            identity.pid,
            Esc(&identity.boot_id),
            identity.start_ticks,
        )?,
        None => write!(
            html,
            "<p>{}</p>",
            Esc(language.text(TextKey::MemoryCompareIdentityUnverified))
        )?,
    }
    if let Some(baseline) = &series.baseline {
        write!(
            html,
            "<p>{}</p>",
            Esc(&language.format(
                TextKey::MemoryCompareBaselineAt,
                &[
                    ("start", &format!("{:.3}", baseline.started.as_secs_f64())),
                    ("end", &format!("{:.3}", baseline.elapsed.as_secs_f64())),
                ]
            ))
        )?;
    }
    if series.ended {
        write!(
            html,
            "<p>{}</p>",
            Esc(language.text(TextKey::MemoryCompareSegmentEnded))
        )?;
    }
    if !series.samples.is_empty() {
        write!(
            html,
            "<div class=\"table\"><table><thead><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr></thead><tbody>",
            Esc(language.text(TextKey::MemoryCompareReportAttemptStart)),
            Esc(language.text(TextKey::MemoryCompareReportAttemptEnd)),
            Esc(language.text(TextKey::MemoryCompareReportAttemptDuration)),
            Esc(language.text(TextKey::MemoryCompareReportAttemptError)),
        )?;
        for sample in &series.samples {
            write!(
                html,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                Time(sample.started),
                Time(sample.elapsed),
                Time(sample.duration()),
                Esc(sample.error.as_deref().unwrap_or("—")),
            )?;
        }
        html.write_str("</tbody></table></div>")?;
    }
    html.write_str("</details>")
}

fn window_samples<'a>(
    series: &'a Series,
    window: &'a RangeInclusive<Duration>,
) -> impl DoubleEndedIterator<Item = &'a TimedSample> {
    series
        .samples
        .iter()
        .filter(|s| window.contains(&s.elapsed))
}

fn render_objects_table(
    html: &mut BoundedHtml,
    session: &Session,
    keys: &[&MetricKey],
    window: &RangeInclusive<Duration>,
    statistics_range: TimeRange,
    elapsed: Duration,
    language: Language,
) -> fmt::Result {
    html.write_str("<article class=\"objects-table\">")?;
    comparison_start(html, session, "object-values", language)?;
    for key in keys {
        comparison_row(
            html,
            &format!("{} / {}", key.category, key.measure),
            session.series.iter().map(|device| {
                let value = device
                    .error
                    .is_none()
                    .then(|| {
                        window_samples(device, window)
                            .next_back()
                            .and_then(|sample| {
                                metric_value(device, key, sample, session.analysis.mode)
                            })
                    })
                    .flatten();
                metric_text(
                    value,
                    key.unit,
                    session.analysis.mode == DisplayMode::Delta,
                    language,
                )
            }),
        )?;
    }
    comparison_end(html)?;
    for key in keys {
        write!(
            html,
            "<h3>{} / {}</h3>",
            Esc(&key.category),
            Esc(&key.measure)
        )?;
        render_metric_analysis(html, session, key, statistics_range, elapsed, language)?;
    }
    html.write_str("</article>")
}

fn plot_x(time: Duration, first: Duration, last: Duration) -> u32 {
    let span = last.saturating_sub(first).as_secs_f64();
    if span == 0.0 {
        190
    } else {
        190 + (554.0 * time.saturating_sub(first).as_secs_f64() / span).round() as u32
    }
}

fn render_metric(
    html: &mut BoundedHtml,
    session: &Session,
    key: &MetricKey,
    window: &RangeInclusive<Duration>,
    statistics_range: TimeRange,
    elapsed: Duration,
    language: Language,
) -> fmt::Result {
    let series = &session.series;
    let (first, last) = (*window.start(), *window.end());
    let unit = language.text(match key.unit {
        MetricUnit::Kib => TextKey::MemoryCompareMegabyte,
        MetricUnit::Count => TextKey::MemoryCompareCount,
    });
    let values = series
        .iter()
        .flat_map(|device| {
            window_samples(device, window)
                .filter_map(|point| metric_value(device, key, point, session.analysis.mode))
        })
        .collect::<Vec<_>>();
    let minimum = values.iter().copied().min().unwrap_or(0).min(0);
    let maximum = values.iter().copied().max().unwrap_or(0).max(0);
    let scale = SignedAxisScale::new(minimum, maximum, key.unit);
    write!(
        html,
        r#"<article><h3>{} / {} <small>({})</small></h3><div class="chart-viewport"><svg viewBox="0 0 760 210" role="img"><title>{} / {} · {}</title><text class="axis-unit" x="182" y="12" text-anchor="end">{}</text><path class="axis" d="M190 24V168H744"/>"#,
        Esc(&key.category),
        Esc(&key.measure),
        Esc(unit),
        Esc(&key.category),
        Esc(&key.measure),
        Esc(unit),
        Esc(unit),
    )?;
    if let Some(selection) = session.analysis.selection {
        let left = selection.start.max(first);
        let right = selection.end.min(last);
        if left <= right {
            let x = plot_x(left, first, last);
            let width = plot_x(right, first, last).saturating_sub(x);
            write!(
                html,
                r#"<rect class="selected-range" x="{x}" y="24" width="{width}" height="144"/>"#
            )?;
        }
    }
    for (fraction, label) in scale.ticks() {
        let y = 24. + 144. * fraction;
        write!(
            html,
            r#"<path class="grid" d="M190 {y}H744"/><path class="axis" d="M184 {y}H190"/><text class="y-tick" x="178" y="{y}" dy="0.35em" text-anchor="end">{}</text>"#,
            Esc(&label),
        )?;
    }
    if minimum < 0 {
        let zero = 168. - 144. * scale.fraction(0);
        write!(html, r#"<path class="zero-axis" d="M190 {zero}H744"/>"#)?;
    }
    for (time, x, anchor) in [
        (first, 190, "start"),
        (first + last.saturating_sub(first) / 2, 467, "middle"),
        (last, 744, "end"),
    ] {
        write!(
            html,
            r#"<path class="axis" d="M{x} 168v6"/><text class="x-tick" x="{x}" y="197" text-anchor="{anchor}">{}</text>"#,
            Time(time),
        )?;
    }
    for (index, device) in series.iter().enumerate() {
        if !window_samples(device, window)
            .any(|point| metric_value(device, key, point, session.analysis.mode).is_some())
        {
            continue;
        }
        write!(
            html,
            r#"<path class="series" stroke="{}" d=""#,
            Color(index)
        )?;
        let mut in_run = false;
        for point in window_samples(device, window) {
            let Some(value) = metric_value(device, key, point, session.analysis.mode) else {
                in_run = false;
                continue;
            };
            let x = plot_x(point.elapsed, first, last);
            let y = 168 - (144. * scale.fraction(value)).round() as u32;
            if in_run {
                write!(html, " {x} {y}")?;
            } else {
                write!(html, "M{x} {y}h.01M{x} {y}")?;
                in_run = true;
            }
        }
        html.write_str("\"/>")?;
    }
    if let Some(cursor) = session
        .analysis
        .cursor
        .filter(|cursor| window.contains(cursor))
    {
        let x = plot_x(cursor, first, last);
        write!(html, r#"<path class="shared-cursor" d="M{x} 24V168"/>"#)?;
    }
    html.write_str("</svg></div>")?;
    render_metric_analysis(html, session, key, statistics_range, elapsed, language)?;
    html.write_str("</article>")
}

fn render_metric_analysis(
    html: &mut BoundedHtml,
    session: &Session,
    key: &MetricKey,
    range: TimeRange,
    elapsed: Duration,
    language: Language,
) -> fmt::Result {
    comparison_start(html, session, "metric-analysis", language)?;
    let summaries: Vec<_> = session
        .series
        .iter()
        .map(|device| metric_summary(device, key, range))
        .collect();
    for label in [
        TextKey::MemoryCompareCurrent,
        TextKey::MemoryCompareBaseline,
        TextKey::MemoryCompareDelta,
        TextKey::MemoryComparePeak,
        TextKey::MemoryCompareMinimum,
    ] {
        comparison_row(
            html,
            language.text(label),
            summaries.iter().map(|summary| {
                let value = match label {
                    TextKey::MemoryCompareCurrent => summary.current.map(i128::from),
                    TextKey::MemoryCompareBaseline => summary.baseline.map(i128::from),
                    TextKey::MemoryCompareDelta => summary.delta,
                    TextKey::MemoryComparePeak => summary.peak.map(i128::from),
                    TextKey::MemoryCompareMinimum => summary.minimum.map(i128::from),
                    _ => unreachable!(),
                };
                metric_text(
                    value,
                    key.unit,
                    label == TextKey::MemoryCompareDelta,
                    language,
                )
            }),
        )?;
    }
    comparison_row(
        html,
        language.text(TextKey::MemoryCompareMean),
        summaries.iter().map(|summary| {
            summary.mean.map(|value| {
                let value = if key.unit == MetricUnit::Kib {
                    value / 1024.
                } else {
                    value
                };
                format!(
                    "{value:.2} {}",
                    language.text(match key.unit {
                        MetricUnit::Kib => TextKey::MemoryCompareMegabyte,
                        MetricUnit::Count => TextKey::MemoryCompareCount,
                    })
                )
            })
        }),
    )?;
    comparison_row(
        html,
        language.text(TextKey::MemoryCompareSampleCoverage),
        summaries
            .iter()
            .map(|summary| Some(format!("{} / {}", summary.observed, summary.attempts))),
    )?;
    let window = elapsed.saturating_sub(HISTORY_WINDOW)..=elapsed;
    let latest: Vec<_> = session
        .series
        .iter()
        .map(|series| {
            window_samples(series, &window).rev().find_map(|point| {
                metric_value(series, key, point, session.analysis.mode).map(|value| (point, value))
            })
        })
        .collect();
    comparison_row(
        html,
        language.text(TextKey::MemoryCompareLatestValid),
        latest.iter().map(|latest| {
            latest.and_then(|(_, value)| {
                metric_text(
                    Some(value),
                    key.unit,
                    session.analysis.mode == DisplayMode::Delta,
                    language,
                )
            })
        }),
    )?;
    comparison_row(
        html,
        language.text(TextKey::MemoryCompareLatestValidInterval),
        latest.iter().map(|latest| {
            latest.map(|(point, _)| format!("{}–{}", Time(point.started), Time(point.elapsed)))
        }),
    )?;
    if session
        .series
        .iter()
        .any(|series| series.baseline.is_some())
    {
        comparison_row(
            html,
            language.text(TextKey::MemoryCompareBaselineInterval),
            session.series.iter().map(|series| {
                series
                    .baseline
                    .as_ref()
                    .map(|point| format!("{}–{}", Time(point.started), Time(point.elapsed)))
            }),
        )?;
    }
    let reference = session.analysis.cursor.unwrap_or(elapsed);
    if let Some(cursor) = session.analysis.cursor {
        comparison_row(
            html,
            language.text(TextKey::MemoryCompareCursorValue),
            session.series.iter().map(|series| {
                metric_text(
                    point_at(series, cursor)
                        .and_then(|point| metric_value(series, key, point, session.analysis.mode)),
                    key.unit,
                    session.analysis.mode == DisplayMode::Delta,
                    language,
                )
            }),
        )?;
        comparison_row(
            html,
            language.text(TextKey::MemoryCompareCursorInterval),
            session.series.iter().map(|series| {
                point_at(series, cursor)
                    .map(|point| format!("{}–{}", Time(point.started), Time(point.elapsed)))
            }),
        )?;
    }
    comparison_end(html)?;
    if let Some(cursor) = session.analysis.cursor {
        write!(
            html,
            "<div class=\"cursor-evidence\"><p>{}</p></div>",
            Esc(&language.format(
                TextKey::MemoryCompareCursor,
                &[("time", &format!("{:.3}", cursor.as_secs_f64()))]
            ))
        )?;
    }
    if let Some(first) = session.series.first().filter(|_| session.series.len() > 1) {
        html.write_str("<div class=\"instant-differences\">")?;
        for other in session.series.iter().skip(1) {
            let value = match pair_difference(first, other, key, reference) {
                Ok(value) => metric_text(Some(value), key.unit, true, language).unwrap(),
                Err(PairIssue::TimeSkew) => {
                    language.text(TextKey::MemoryCompareTimeSkew).to_owned()
                }
                Err(PairIssue::Unavailable) => {
                    language.text(TextKey::MemoryCompareUnavailable).to_owned()
                }
                Err(PairIssue::Incompatible) => {
                    language.text(TextKey::MemoryCompareIncompatible).to_owned()
                }
            };
            write!(
                html,
                "<p>{}</p>",
                Esc(&language.format(
                    TextKey::MemoryCompareInstantDifference,
                    &[
                        ("left", &device_name(first)),
                        ("right", &device_name(other)),
                        ("value", &value)
                    ]
                ))
            )?;
        }
        html.write_str("</div>")?;
    }
    Ok(())
}

fn render_accounting(
    html: &mut BoundedHtml,
    session: &Session,
    section: MetricSection,
    language: Language,
) -> fmt::Result {
    let parts: Vec<_> = session
        .series
        .iter()
        .map(|device| pss_breakdown(device, section))
        .collect();
    let keys: BTreeSet<_> = parts
        .iter()
        .flatten()
        .flat_map(|parts| &parts.rows)
        .map(|row| &row.key)
        .collect();
    write!(
        html,
        "<article class=\"pss-accounting\"><h3>{}</h3><p>{}</p><div class=\"table\"><table class=\"comparison-table\" style=\"--columns:{}\"><thead><tr><th scope=\"col\" rowspan=\"2\">{}</th>",
        Esc(language.text(TextKey::MemoryCompareShare)),
        Esc(language.text(TextKey::MemoryCompareAccountingNote)),
        session.series.len() * 2 + 1,
        Esc(language.text(TextKey::MemoryCompareName))
    )?;
    for (index, series) in session.series.iter().enumerate() {
        write!(
            html,
            "<th scope=\"colgroup\" colspan=\"2\"><span class=\"device-name\" style=\"color:{}\">{}{}</span></th>",
            Color(index),
            Swatch(index),
            Esc(device_name(series))
        )?;
    }
    html.write_str("</tr><tr>")?;
    for _ in &session.series {
        write!(
            html,
            "<th scope=\"col\">{}</th><th scope=\"col\">{}</th>",
            Esc(language.text(TextKey::MemoryComparePssValue)),
            Esc(language.text(TextKey::MemoryComparePercentage))
        )?;
    }
    html.write_str("</tr></thead><tbody>")?;
    comparison_row(
        html,
        language.text(TextKey::MemoryCompareTotalPss),
        parts.iter().flat_map(|parts| {
            let parts = parts.as_ref();
            [
                metric_text(
                    parts.map(|parts| parts.total.into()),
                    MetricUnit::Kib,
                    false,
                    language,
                ),
                parts.and_then(|parts| (parts.total != 0).then_some("100.00%".to_owned())),
            ]
        }),
    )?;
    for key in keys {
        comparison_row(
            html,
            &key.category,
            parts.iter().flat_map(|parts| {
                let row = parts
                    .as_ref()
                    .and_then(|parts| parts.rows.iter().find(|row| row.key == *key));
                [
                    metric_text(
                        row.map(|row| row.value.into()),
                        MetricUnit::Kib,
                        false,
                        language,
                    ),
                    row.and_then(|row| row.percent.map(|percent| format!("{percent:.2}%"))),
                ]
            }),
        )?;
    }
    comparison_row(
        html,
        language.text(TextKey::MemoryCompareAccountingDifference),
        parts.iter().flat_map(|parts| {
            let parts = parts.as_ref();
            [
                metric_text(
                    parts.map(|parts| parts.difference),
                    MetricUnit::Kib,
                    true,
                    language,
                ),
                parts.and_then(|parts| {
                    (parts.total != 0).then(|| {
                        format!(
                            "{:+.2}%",
                            parts.difference as f64 * 100. / parts.total as f64
                        )
                    })
                }),
            ]
        }),
    )?;
    comparison_end(html)?;
    html.write_str("</article>")
}

fn render_growth(html: &mut BoundedHtml, session: &Session, language: Language) -> fmt::Result {
    html.write_str("<article class=\"baseline-context\">")?;
    comparison_start(html, session, "baseline-comparison", language)?;
    comparison_row(
        html,
        language.text(TextKey::MemoryCompareBaselineInterval),
        session.series.iter().map(|series| {
            series
                .baseline
                .as_ref()
                .map(|point| format!("{}–{}", Time(point.started), Time(point.elapsed)))
        }),
    )?;
    comparison_end(html)?;
    html.write_str("</article>")?;
    let growth: Vec<_> = session
        .series
        .iter()
        .map(|series| top_growth(series, MetricSection::Summary, 5))
        .collect();
    let keys: BTreeSet<_> = growth.iter().flatten().map(|row| &row.key).collect();
    if !keys.is_empty() {
        write!(
            html,
            "<article class=\"top-growth\"><h3>{}</h3>",
            Esc(language.text(TextKey::MemoryCompareTopGrowth))
        )?;
        comparison_start(html, session, "growth-comparison", language)?;
        for key in keys {
            comparison_row(
                html,
                &key.category,
                session.series.iter().map(|series| {
                    // Ranking selects rows, not whether another device has data.
                    let delta = series
                        .samples
                        .back()
                        .zip(series.baseline.as_ref())
                        .filter(|(current, baseline)| {
                            series.error.is_none()
                                && current.accounting.contains(key)
                                && baseline.accounting.contains(key)
                        })
                        .and_then(|(current, _)| {
                            metric_value(series, key, current, DisplayMode::Delta)
                        });
                    metric_text(delta, key.unit, true, language)
                }),
            )?;
        }
        comparison_end(html)?;
        html.write_str("</article>")?;
    }
    Ok(())
}

struct Time(Duration);
impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{:03} s", self.0.as_secs(), self.0.subsec_millis())
    }
}

struct Esc<'a>(&'a str);
impl fmt::Display for Esc<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut start = 0;
        for (i, c) in self.0.char_indices() {
            let replacement = match c {
                '&' => "&amp;",
                '<' => "&lt;",
                '>' => "&gt;",
                '"' => "&quot;",
                '\'' => "&#39;",
                '\0' => "�",
                _ => continue,
            };
            f.write_str(&self.0[start..i])?;
            f.write_str(replacement)?;
            start = i + c.len_utf8();
        }
        f.write_str(&self.0[start..])
    }
}

struct Color(usize);
impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hue = (0.58 + self.0 as f32 * 0.618_034).fract() * 360.0;
        write!(f, "hsl({hue:.2},62%,34%)")
    }
}

struct Swatch(usize);
impl fmt::Display for Swatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            r#"<span class="swatch" aria-hidden="true" style="background:{}"></span>"#,
            Color(self.0)
        )
    }
}

const CSS: &str = r#"
*{box-sizing:border-box}html,body{margin:0;height:100%;overflow:hidden}body{background:#f8fafc;color:#172033;font:14px system-ui,sans-serif;overflow-wrap:anywhere}
.report-shell{display:grid;grid-template-columns:220px minmax(0,1fr);grid-template-rows:minmax(0,1fr) 32px;height:100vh;height:100dvh;overflow:hidden}.report-nav{grid-row:1/-1;height:100%;overflow:hidden;display:flex;flex-direction:column;gap:6px;padding:24px 12px;border-right:1px solid #dbe3ef;background:#f4f4f5}.report-nav a{display:block;color:#174eb2;text-decoration:none;padding:12px;border-radius:6px;line-height:1.4}.report-nav a:hover{background:#dfe8f6}.report-nav a:focus-visible{outline:2px solid #174eb2;outline-offset:-2px}.report-content{min-width:0;min-height:0;overflow-y:auto;overflow-x:hidden;overscroll-behavior:contain;padding:clamp(12px,2vw,28px)}.report-status{grid-column:2;min-width:0;padding:7px 12px;border-top:1px solid #dbe3ef;background:#f4f4f5;font-size:12px;white-space:nowrap;overflow:auto}
dl{display:flex;flex-wrap:wrap;gap:8px 14px}dt,small{color:#475569}dd{margin:0 16px 0 0;font-weight:600}
.report-panel{display:none}.report-content:not(:has(.report-panel:target)) #summary{display:block}.report-content:has(.report-panel:target) .report-panel{display:none}.report-content:has(.report-panel:target) .report-panel:target{display:block}
.report-content>.analysis-context{display:none}.report-content:not(:has(.report-panel:target))>.analysis-context,.report-content:has(#summary:target,#growth:target,#detail:target,#objects:target,#sql:target,#budget:target)>.analysis-context{display:block}
body:not(:has(.report-panel:target)) #nav-summary,body:has(#capture:target) #nav-capture,body:has(#summary:target) #nav-summary,body:has(#growth:target) #nav-growth,body:has(#detail:target) #nav-detail,body:has(#objects:target) #nav-objects,body:has(#sql:target) #nav-sql,body:has(#budget:target) #nav-budget,body:has(#app-info:target) #nav-app-info,body:has(#notes:target) #nav-notes,body:has(#raw:target) #nav-raw{background:#d6e4fc;color:#123c80;font-weight:600}
@media(max-width:700px){.report-shell{grid-template-columns:140px minmax(0,1fr)}.report-nav{padding:12px 6px}.report-nav a{padding:8px 6px;font-size:12px}}@media(max-height:480px){.report-nav{padding-top:8px;gap:2px}.report-nav a{padding-top:4px;padding-bottom:4px}}
@media print{html,body{height:auto;overflow:visible}.report-shell{display:block;height:auto;overflow:visible}.report-nav{display:none}.report-content{overflow:visible}.report-content>.analysis-context{display:block}.report-content .report-panel,#summary,.report-content:has(.report-panel:target) .report-panel{display:block}}
section,article,details{margin:16px 0}article,details,.table{background:white;border:1px solid #dbe3ef;border-radius:8px}article,details{padding:12px}article h3{margin:0}article .table{border:0}.table{overflow:auto}.metric-grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,var(--metric-min-width)),1fr));gap:16px;align-items:start}.metric-grid article{min-width:0;margin:0}.objects-table{margin-top:16px}
.detail-group{min-width:0;margin-top:24px;padding-top:8px;border-top:1px solid #cbd5e1}.detail-group>h3{margin:8px 0 16px;font-size:18px}.detail-source{min-width:0;margin:16px 0}.detail-source-label{margin:0 0 12px;font-size:15px;color:#475569}
table{border-collapse:collapse;width:100%;font-variant-numeric:tabular-nums}th,td{text-align:left;padding:8px 12px;border-bottom:1px solid #e2e8f0;min-width:70px;overflow-wrap:anywhere}.comparison-table{table-layout:fixed;min-width:calc(var(--columns)*144px)}.comparison-table thead th{text-align:center;background:#f4f4f5;font-weight:600}.comparison-table tbody td{text-align:right;overflow-wrap:normal;word-break:normal}.comparison-table thead tr:first-child th:first-child,.comparison-table tbody th{width:170px}.comparison-table th,.comparison-table td{border-right:1px solid #e2e8f0}.overall-values{padding:4px}.overall-values th,.overall-values td{padding:2px 8px}.device-name{display:inline-flex;align-items:center;justify-content:center;max-width:100%}.device-name .swatch{flex-shrink:0}.notes-card li{padding-left:4px;margin:12px 0;line-height:1.6}
svg{display:block;width:100%;height:auto}.chart-viewport{max-width:100%;overflow-x:auto}.chart-viewport svg{min-width:480px}svg text{fill:#475569;font-size:18px}.y-tick{font-size:22px;font-variant-numeric:tabular-nums}.axis-unit{font-size:18px}.axis,.grid,.series{fill:none}.axis{stroke:#64748b}.grid{stroke:#e2e8f0}.selected-range{fill:#d6e4fc;fill-opacity:.45}.shared-cursor{stroke:#334155;stroke-width:1.5;stroke-dasharray:4 3;fill:none}.zero-axis{stroke:#64748b;stroke-dasharray:3 3;fill:none}.series{stroke-width:2;stroke-linejoin:round;stroke-linecap:round}.swatch{display:inline-block;width:10px;height:10px;border-radius:50%;margin-right:6px}
summary{cursor:pointer;font-weight:600}pre{white-space:pre-wrap;overflow:auto;max-height:32em;background:#f1f5f9;padding:10px}
.raw-comparison{max-width:100%;overflow-x:auto}.raw-grid{display:flex;flex-wrap:nowrap;gap:16px;align-items:start}.raw-device{flex:1 0 520px;min-width:520px;min-inline-size:520px;margin:0;overflow:hidden}.raw-device summary,.raw-process{overflow-wrap:anywhere}.raw-device pre{white-space:pre;overflow-wrap:normal;word-break:normal;tab-size:8;font:12px/1.5 ui-monospace,Consolas,monospace;overflow:auto;max-height:none;margin-bottom:0}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::memory::live_compare::{CancellationToken, Target, TimedSample};
    use std::{collections::BTreeMap, time::Instant};

    fn session(devices: usize) -> Session {
        Session {
            id: 9,
            started: Instant::now(),
            stopped_at: Some(Duration::from_secs(10)),
            cancel: CancellationToken::new(),
            analysis: Default::default(),
            series: (0..devices)
                .map(|index| {
                    Series::new(Target {
                        device_name: format!("Phone {index}<script>"),
                        serial: format!("serial-{index}"),
                        pid: 42,
                        process_name: "com.example&remote".into(),
                        package_name: "com.example&remote".into(),
                    })
                })
                .collect(),
        }
    }

    fn key(section: MetricSection, category: &str) -> MetricKey {
        MetricKey {
            section,
            category: category.into(),
            measure: "Value".into(),
            unit: MetricUnit::Kib,
        }
    }

    fn sample(seconds: u64, metrics: Option<BTreeMap<MetricKey, u64>>) -> TimedSample {
        TimedSample {
            accounting: BTreeSet::new(),
            started: Duration::from_secs(seconds),
            elapsed: Duration::from_secs(seconds),
            error: metrics.is_none().then(|| "Fixture failed attempt".into()),
            metrics,
        }
    }

    fn panel<'a>(html: &'a str, id: &str) -> &'a str {
        html.split(&format!("<section id=\"{id}\" class=\"report-panel\">"))
            .nth(1)
            .unwrap()
            .split("</section><section id=")
            .next()
            .unwrap()
    }

    fn assert_row(html: &str, label: TextKey, values: &[&str]) {
        let mut row = format!(
            "<tr><th scope=\"row\">{}</th>",
            Language::English.text(label)
        );
        for value in values {
            write!(row, "<td>{value}</td>").unwrap();
        }
        row.push_str("</tr>");
        assert!(html.contains(&row), "missing comparison row: {row}");
    }

    #[test]
    fn snapshot_contains_sections_gaps_exact_values_and_safe_text() {
        let mut session = session(2);
        let key = key(MetricSection::Detail, "Vendor <extra> \"'");
        session.series[0].samples.extend([
            sample(2, Some(BTreeMap::from([(key.clone(), 0)]))),
            sample(3, Some(BTreeMap::new())), // Omitted metric, not zero.
            sample(8, Some(BTreeMap::from([(key.clone(), u64::MAX)]))),
            sample(9, None), // Failed attempt, not the latest value.
        ]);
        session.series[0].error = Some("failed <unexpected>".into());
        session.series[1].samples.extend([
            sample(4, Some(BTreeMap::from([(key.clone(), 0)]))),
            sample(5, None),
            sample(7, Some(BTreeMap::from([(key, 1)]))),
        ]);
        session.series[1].latest_raw = Some("\n</pre><script>alert(1)</script>&".into());
        let elapsed = Duration::from_secs(10);
        let html = render_html(&session, elapsed, Language::English).unwrap();
        assert_eq!(
            html,
            render_html(&session, elapsed, Language::English).unwrap()
        );
        for (_, section, _) in SECTIONS {
            assert!(html.contains(&format!("href=\"#{section}\"")));
            assert!(html.contains(&format!("id=\"{section}\"")));
        }
        assert!(!html.contains("<script>"));
        assert!(html.contains("Vendor &lt;extra&gt; &quot;&#39;"));
        assert!(html.contains("com.example&amp;remote"));
        assert!(html.contains("failed &lt;unexpected&gt;"));
        assert!(
            html.contains("<pre>\n\n&lt;/pre&gt;&lt;script&gt;alert(1)&lt;/script&gt;&amp;</pre>")
        );
        assert_row(
            &html,
            TextKey::MemoryCompareCurrent,
            &["&mdash;", "0.00 MiB"],
        );
        assert_row(
            &html,
            TextKey::MemoryCompareLatestValid,
            &["18014398509481984.00 MiB", "0.00 MiB"],
        );
        assert_row(
            &html,
            TextKey::MemoryCompareLatestValidInterval,
            &["8.000 s–8.000 s", "7.000 s–7.000 s"],
        );
        assert!(html.contains("M301 168h.01M301 168M633 24h.01M633 24"));
        assert!(html.contains("M412 168h.01M412 168M578 168h.01M578 168"));
        assert!(html.contains(&format!("stroke=\"{}\"", Color(1))));
        assert!(html.contains(&format!("background:{}", Color(1))));
        let zh = render_html(&session, elapsed, Language::SimplifiedChinese).unwrap();
        assert!(zh.contains("lang=\"zh-CN\""));
        assert!(zh.contains("实时内存对比报告"));
    }

    #[test]
    fn running_elapsed_is_supplied_and_raw_preview_is_utf8_bounded() {
        let mut session = session(1);
        session.stopped_at = None;
        session.series[0].latest_raw = Some(format!("{}界TAIL", "x".repeat(RAW_PREVIEW_BYTES - 1)));
        let html = render_html(&session, Duration::from_millis(12_345), Language::English).unwrap();
        assert!(html.contains("12.345 s"));
        assert!(html.contains(Language::English.text(TextKey::MemoryCompareRunning)));
        assert!(html.contains("Raw meminfo preview truncated in this report."));
        assert!(!html.contains("界TAIL"));
    }

    #[test]
    fn report_keeps_bound_identity_asynchronous_intervals_and_each_attempt_error() {
        let mut session = session(2);
        session.series[0].identity = Some(aps_memory::diagnosis::DiagnosisProcess {
            serial: "bound<&serial".into(),
            pid: 42,
            process_name: "com.example".into(),
            package_name: "com.example".into(),
            boot_id: "12345678-1234-1234-1234-123456789abc".into(),
            start_ticks: 987_654,
        });
        session.series[0].samples.extend([
            TimedSample {
                accounting: BTreeSet::new(),
                started: Duration::from_millis(1_125),
                elapsed: Duration::from_millis(9_250),
                metrics: None,
                error: Some("timeout <early>".into()),
            },
            TimedSample {
                accounting: BTreeSet::new(),
                started: Duration::from_millis(9_350),
                elapsed: Duration::from_millis(9_950),
                metrics: Some(BTreeMap::new()),
                error: None,
            },
        ]);
        session.series[1].samples.push_back(TimedSample {
            accounting: BTreeSet::new(),
            started: Duration::from_millis(1_500),
            elapsed: Duration::from_millis(9_500),
            metrics: None,
            error: Some("identity changed & segment ended".into()),
        });
        session.series[1].ended = true;
        session.series[1].error = Some("identity changed & segment ended".into());
        let html = render_html(&session, Duration::from_secs(10), Language::English).unwrap();
        assert_eq!(html.matches("class=\"attempt-evidence\"").count(), 2);
        assert!(html.contains("bound&lt;&amp;serial"));
        assert!(html.contains("12345678-1234-1234-1234-123456789abc"));
        assert!(html.contains("start_ticks</dt><dd>987654"));
        assert!(html.contains(
            "<td>1.125 s</td><td>9.250 s</td><td>8.125 s</td><td>timeout &lt;early&gt;</td>"
        ));
        assert!(html.contains("<td>9.350 s</td><td>9.950 s</td><td>0.600 s</td><td>—</td>"));
        assert!(html.contains("<td>1.500 s</td><td>9.500 s</td><td>8.000 s</td><td>identity changed &amp; segment ended</td>"));
        assert!(html.contains("not synchronized device timestamps"));
        assert!(html.contains("This observation segment has ended"));
        assert!(html.contains("No verified process identity is bound."));
        assert!(!html.contains("timeout <early>"));
    }

    #[test]
    fn equal_category_names_keep_pss_rss_swap_and_heap_allocation_independent() {
        let mut session = session(2);
        let keys = ["PSS", "RSS", "Swap PSS", "Heap Alloc"].map(|measure| MetricKey {
            section: MetricSection::Summary,
            category: "Total".into(),
            measure: measure.into(),
            unit: MetricUnit::Kib,
        });
        session.series[0].samples.push_back(sample(
            1,
            Some(
                keys.iter()
                    .cloned()
                    .enumerate()
                    .map(|(i, key)| (key, (i as u64 + 1) * 1024))
                    .collect(),
            ),
        ));
        session.series[1]
            .samples
            .push_back(sample(1, Some(BTreeMap::from([(keys[0].clone(), 0)]))));
        let html = render_html(&session, Duration::from_secs(2), Language::English).unwrap();
        assert_eq!(html.matches("<svg ").count(), 0);
        for measure in ["PSS", "RSS", "Swap PSS", "Heap Alloc"] {
            assert!(html.contains(&format!("<h3>Total / {measure}</h3>")));
        }
        assert!(
            html.contains("<td>0.00 MiB</td>"),
            "reported zero stays a value"
        );
        assert!(
            html.contains("<td>&mdash;</td>"),
            "unreported measures stay unavailable"
        );
        assert!(html.contains("Do not add them together; missing fields are not zero."));
    }

    #[test]
    fn report_navigation_is_fixed_and_switches_ten_ordered_independent_panels() {
        let html = render_html(&session(2), Duration::from_secs(10), Language::English).unwrap();
        assert!(html.contains("<div class=\"report-shell\">"));
        assert!(html.contains("<nav class=\"report-nav\""));
        assert!(
            html.contains("<main class=\"report-content\" id=\"report-content\" tabindex=\"0\">")
        );
        assert_eq!(html.matches("class=\"report-panel\"").count(), 10);
        assert_eq!(html.matches("id=\"nav-").count(), 10);
        let mut previous_nav = 0;
        let mut previous_panel = 0;
        for id in [
            "capture", "summary", "growth", "detail", "objects", "sql", "budget", "app-info",
            "notes", "raw",
        ] {
            let nav = html
                .find(&format!("id=\"nav-{id}\" href=\"#{id}\""))
                .unwrap();
            let panel = html
                .find(&format!("<section id=\"{id}\" class=\"report-panel\">"))
                .unwrap();
            assert!(nav > previous_nav, "navigation order: {id}");
            assert!(panel > previous_panel, "panel order: {id}");
            previous_nav = nav;
            previous_panel = panel;
            assert!(CSS.contains(&format!("body:has(#{id}:target) #nav-{id}")));
        }
        assert!(!html.contains("href=\"#devices\""));
        assert!(
            CSS.contains(".report-content:not(:has(.report-panel:target)) #summary{display:block}")
        );
        assert!(CSS.contains("body:not(:has(.report-panel:target)) #nav-summary,"));
        assert!(!CSS.contains("body:not(:has(.report-panel:target)) #nav-capture"));
        assert!(html.contains(
            ".report-content:has(.report-panel:target) .report-panel:target{display:block}"
        ));
        assert!(html.contains("overflow-y:auto;overflow-x:hidden"));
        assert!(!html.contains("<script>"));
    }

    #[test]
    fn app_info_report_preserves_shared_columns_and_escapes_application_text() {
        let mut session = session(2);
        for (index, version) in ["1.0 <beta> & \"test\"", "2.0 'release'"]
            .into_iter()
            .enumerate()
        {
            session.series[index].app_info = Some(aps_memory::live_recording::ApplicationInfo {
                observed_unix_ms: 1_700_000_000_000,
                version_name: Some(version.into()),
                version_code: None,
                min_sdk: None,
                target_sdk: None,
                debuggable: Some(false),
                first_install_time: None,
                last_update_time: None,
                error: None,
            });
        }
        for language in [Language::English, Language::SimplifiedChinese] {
            let html = render_html(&session, Duration::from_secs(10), language).unwrap();
            let app_info = panel(&html, "app-info");
            assert_eq!(app_info.matches("class=\"device-name\"").count(), 2);
            assert!(app_info.contains("1.0 &lt;beta&gt; &amp; &quot;test&quot;"));
            assert!(app_info.contains(
                "<td>1.0 &lt;beta&gt; &amp; &quot;test&quot;</td><td>2.0 &#39;release&#39;</td>"
            ));
            assert!(!app_info.contains("<beta>"));
            assert!(app_info.contains(&format!(
                "<p>{}</p>",
                Esc(language.text(TextKey::MemoryCompareAppInfoNote))
            )));
            for (label, values) in
                super::super::app_info::comparison_rows(&session.series, language)
            {
                let mut row = format!("<tr><th scope=\"row\">{}</th>", Esc(language.text(label)));
                for value in values {
                    write!(row, "<td>{}</td>", Esc(&value)).unwrap();
                }
                row.push_str("</tr>");
                assert!(app_info.contains(&row), "missing application row: {row}");
            }
        }
        session.series[0].app_info.as_mut().unwrap().version_name =
            Some("&".repeat(MAX_EXPORT_BYTES / 3));
        assert!(render_html(&session, Duration::from_secs(10), Language::English).is_err());
    }

    #[test]
    fn app_info_report_keeps_localized_missing_values_for_each_device() {
        let session = session(2);
        for language in [Language::English, Language::SimplifiedChinese] {
            let html = render_html(&session, Duration::from_secs(10), language).unwrap();
            let app_info = panel(&html, "app-info");
            let rows = super::super::app_info::comparison_rows(&session.series, language);
            assert!(!rows.is_empty());
            for (label, values) in rows {
                assert_eq!(values.len(), 2);
                assert!(values.iter().all(|value| !value.is_empty()));
                let mut row = format!("<tr><th scope=\"row\">{}</th>", Esc(language.text(label)));
                for value in values {
                    write!(row, "<td>{}</td>", Esc(&value)).unwrap();
                }
                row.push_str("</tr>");
                assert!(
                    app_info.contains(&row),
                    "missing localized application row: {row}"
                );
            }
            assert!(app_info.contains(&format!(
                "<td>{0}</td><td>{0}</td>",
                Esc(language.text(TextKey::MemoryCompareUnavailable))
            )));
            assert!(!app_info.contains("<td>&mdash;</td>"));
        }
    }

    #[test]
    fn raw_reports_are_horizontal_open_and_keep_fixed_width_alignment() {
        for devices in [2, 3] {
            let mut session = session(devices);
            let raw = "    Pss      Rss\n    123      456\n<unsafe>&";
            for series in &mut session.series {
                series.latest_raw = Some(raw.into());
            }
            let html = render_html(&session, Duration::from_secs(10), Language::English).unwrap();
            let section = html
                .split("<section id=\"raw\" class=\"report-panel\">")
                .nth(1)
                .unwrap();
            assert!(section.contains("class=\"raw-comparison\"><div class=\"raw-grid\">"));
            assert_eq!(
                section
                    .matches("<details class=\"raw-device\" open>")
                    .count(),
                devices
            );
            assert_eq!(
                section
                    .matches("<pre>\n    Pss      Rss\n    123      456\n&lt;unsafe&gt;&amp;</pre>")
                    .count(),
                devices
            );
            assert!(section.contains("com.example&amp;remote"));
            assert!(!section.contains("<unsafe>"));
            assert!(html.contains(".raw-grid{display:flex;flex-wrap:nowrap;"));
            assert!(html.contains(".raw-device pre{white-space:pre;"));
            assert!(html.ends_with("</footer></div></body></html>"));
            assert!(section.contains("</section></main><footer class=\"report-status\">"));
        }
    }

    #[test]
    fn chart_window_excludes_stale_and_future_points_but_keeps_diagnostics() {
        let mut session = session(2);
        session.series[0].samples.push_back(sample(
            70,
            Some(BTreeMap::from([(
                key(MetricSection::Detail, "Stale metric"),
                999,
            )])),
        ));
        session.series[0].error = Some("stalled diagnostic".into());
        session.series[1].samples.extend([
            sample(
                80,
                Some(BTreeMap::from([(
                    key(MetricSection::Detail, "Visible metric"),
                    5,
                )])),
            ),
            sample(
                201,
                Some(BTreeMap::from([(
                    key(MetricSection::Detail, "Future metric"),
                    3,
                )])),
            ),
        ]);
        let html = render_html(&session, Duration::from_secs(200), Language::English).unwrap();
        assert_eq!(html.matches("<svg ").count(), 1);
        assert!(html.contains("80.000 s &ndash; 200.000 s"));
        assert!(html.contains("Visible metric"));
        assert!(!html.contains("Stale metric"));
        assert!(!html.contains("Future metric"));
        assert_row(
            &html,
            TextKey::MemoryCompareReportLastAttemptElapsed,
            &["70.000 s", "201.000 s"],
        );
        assert_row(
            &html,
            TextKey::MemoryCompareReportLatestError,
            &["stalled diagnostic", "&mdash;"],
        );
    }

    #[test]
    fn objects_compare_values_without_charts_and_memory_cards_fit_device_columns() {
        let mut session = session(2);
        let mut object_key = key(MetricSection::Objects, "Views");
        object_key.unit = MetricUnit::Count;
        let total_key = key(MetricSection::Detail, "Total");
        session.series[0].samples.push_back(sample(
            1,
            Some(BTreeMap::from([
                (object_key.clone(), 12),
                (total_key.clone(), 6400),
            ])),
        ));
        session.series[1].samples.push_back(sample(
            1,
            Some(BTreeMap::from([(object_key, 0), (total_key, 7800)])),
        ));
        let html = render_html(&session, Duration::from_secs(2), Language::English).unwrap();
        let objects = html
            .split("<section id=\"objects\" class=\"report-panel\">")
            .nth(1)
            .unwrap()
            .split("</section>")
            .next()
            .unwrap();
        assert!(objects.contains("Views"));
        assert!(objects.contains(">12 count</td>"));
        assert!(objects.contains(">0 count</td>"));
        assert!(!objects.contains("<svg"));
        assert_eq!(html.matches("<svg ").count(), 1);
        assert!(html.contains("class=\"metric-grid\" style=\"--metric-min-width:482px\""));
        assert!(html.contains(
            "grid-template-columns:repeat(auto-fit,minmax(min(100%,var(--metric-min-width)),1fr))"
        ));
        assert!(html.contains("<td>6.25 MiB</td>"));
        assert!(html.contains("<td>7.62 MiB</td>"));
    }

    #[test]
    fn exported_charts_include_three_numeric_ticks_on_both_axes_and_units() {
        let mut session = session(2);
        let key = key(MetricSection::Detail, "Total");
        session.series[0]
            .samples
            .push_back(sample(1, Some(BTreeMap::from([(key, 8192)]))));
        let html = render_html(&session, Duration::from_secs(2), Language::English).unwrap();
        assert_eq!(html.matches("class=\"y-tick\"").count(), 3);
        assert!(html.contains("text-anchor=\"end\">8.00</text>"));
        assert!(html.contains("text-anchor=\"end\">4.00</text>"));
        assert!(html.contains("text-anchor=\"end\">0.00</text>"));
        assert!(
            html.contains("class=\"axis-unit\" x=\"182\" y=\"12\" text-anchor=\"end\">MiB</text>")
        );
        assert!(html.contains("viewBox=\"0 0 760 210\""));
        assert!(html.contains("M190 24V168H744"));
        assert!(html.contains("<div class=\"chart-viewport\"><svg"));
        assert!(CSS.contains(".chart-viewport{max-width:100%;overflow-x:auto}"));
        assert!(CSS.contains(".chart-viewport svg{min-width:480px}"));
        assert_eq!(html.matches("class=\"x-tick\"").count(), 3);
        assert!(html.contains("x=\"190\" y=\"197\" text-anchor=\"start\">0.000 s</text>"));
        assert!(html.contains("x=\"467\" y=\"197\" text-anchor=\"middle\">1.000 s</text>"));
        assert!(html.contains("x=\"744\" y=\"197\" text-anchor=\"end\">2.000 s</text>"));
        for (elapsed, start, middle, end) in [
            (Duration::ZERO, "0.000 s", "0.000 s", "0.000 s"),
            (
                Duration::from_secs(300),
                "180.000 s",
                "240.000 s",
                "300.000 s",
            ),
        ] {
            let mut output = BoundedHtml(String::new());
            let key = pss_key(MetricSection::Detail, "No current data");
            render_metric(
                &mut output,
                &session,
                &key,
                &(elapsed.saturating_sub(HISTORY_WINDOW)..=elapsed),
                session.display_range(elapsed),
                elapsed,
                Language::English,
            )
            .unwrap();
            for (x, anchor, label) in [
                (190, "start", start),
                (467, "middle", middle),
                (744, "end", end),
            ] {
                assert!(output.0.contains(&format!(
                    "x=\"{x}\" y=\"197\" text-anchor=\"{anchor}\">{label}</text>"
                )));
            }
        }
    }

    #[test]
    fn overall_missing_values_use_dash_without_losing_zero_or_reusing_old_successes() {
        let mut session = session(3);
        let total = pss_key(MetricSection::Summary, "Total");
        session.series[0]
            .samples
            .push_back(sample(1, Some(BTreeMap::from([(total.clone(), 0)]))));
        session.series[1].samples.extend([
            sample(1, Some(BTreeMap::from([(total, 8192)]))),
            sample(2, None),
        ]);
        for language in [Language::English, Language::SimplifiedChinese] {
            let html = render_html(&session, Duration::from_secs(3), language).unwrap();
            let overall = html
                .split("class=\"table overall-values\"")
                .nth(1)
                .unwrap()
                .split("</table>")
                .next()
                .unwrap();
            assert!(
                overall.contains(
                    "<th scope=\"row\">Total PSS</th><td>0.00 MiB</td><td>-</td><td>-</td>"
                )
            );
            for measure in ["RSS", "Swap PSS"] {
                assert!(overall.contains(&format!(
                    "<th scope=\"row\">Total {measure}</th><td>-</td><td>-</td><td>-</td>"
                )));
            }
            assert!(!overall.contains("&mdash;"));
            assert!(!overall.contains("8.00 MiB"));
        }
    }

    fn pss_key(section: MetricSection, category: &str) -> MetricKey {
        MetricKey {
            section,
            category: category.into(),
            measure: "PSS".into(),
            unit: MetricUnit::Kib,
        }
    }

    #[test]
    fn single_device_delta_report_preserves_negative_values_and_missing_baselines() {
        let mut session = session(1);
        let pss = pss_key(MetricSection::Detail, "Total");
        let rss = MetricKey {
            measure: "RSS".into(),
            ..pss.clone()
        };
        session.series[0].baseline = Some(sample(1, Some(BTreeMap::from([(pss.clone(), 4096)]))));
        session.series[0]
            .samples
            .push_back(sample(2, Some(BTreeMap::from([(pss, 1024), (rss, 8192)]))));
        session.analysis.mode = DisplayMode::Delta;
        let html = render_html(&session, Duration::from_secs(3), Language::English).unwrap();
        assert!(html.contains("text-anchor=\"end\">-3.00</text>"));
        assert!(html.contains("<td>-3.00 MiB</td>"));
        assert_eq!(
            html.matches("<path class=\"series\"").count(),
            1,
            "unreported baseline is not zero"
        );
        assert!(html.contains("Baseline observation: 1.000–1.000 s"));
        assert!(!html.contains("class=\"instant-differences\""));
    }

    #[test]
    fn selected_statistics_do_not_replace_current_or_expand_to_the_full_history() {
        let mut session = session(1);
        let key = pss_key(MetricSection::Detail, "Total");
        for (second, value) in [(1, 1024), (2, 2048), (3, 4096), (4, 8192)] {
            session.series[0]
                .samples
                .push_back(sample(second, Some(BTreeMap::from([(key.clone(), value)]))));
        }
        session.analysis.selection = Some(TimeRange {
            start: Duration::from_secs(2),
            end: Duration::from_secs(3),
        });
        let html = render_html(&session, Duration::from_secs(4), Language::English).unwrap();
        assert!(html.contains("Statistics range: 2.000–3.000 s"));
        assert!(html.contains("class=\"selected-range\""));
        assert_row(&html, TextKey::MemoryCompareCurrent, &["8.00 MiB"]);
        assert_row(&html, TextKey::MemoryCompareBaseline, &["&mdash;"]);
        assert_row(&html, TextKey::MemoryCompareDelta, &["&mdash;"]);
        assert_row(&html, TextKey::MemoryComparePeak, &["4.00 MiB"]);
        assert_row(&html, TextKey::MemoryCompareMinimum, &["2.00 MiB"]);
        assert_row(&html, TextKey::MemoryCompareMean, &["3.00 MiB"]);
        assert_row(&html, TextKey::MemoryCompareSampleCoverage, &["2 / 2"]);
        session.analysis.selection = Some(TimeRange {
            start: Duration::ZERO,
            end: Duration::ZERO,
        });
        let html = render_html(&session, Duration::from_secs(4), Language::English).unwrap();
        assert_row(&html, TextKey::MemoryCompareSampleCoverage, &["0 / 0"]);
        assert_row(&html, TextKey::MemoryCompareCurrent, &["8.00 MiB"]);
        for label in [
            TextKey::MemoryComparePeak,
            TextKey::MemoryCompareMinimum,
            TextKey::MemoryCompareMean,
        ] {
            assert_row(&html, label, &["&mdash;"]);
        }
    }

    #[test]
    fn shared_cursor_difference_requires_time_and_semantic_compatibility() {
        let mut session = session(2);
        let key = pss_key(MetricSection::Detail, "Total");
        session.series[0].target.device_name = "Left".into();
        session.series[1].target.device_name = "Right".into();
        session.series[0]
            .samples
            .push_back(sample(2, Some(BTreeMap::from([(key.clone(), 2048)]))));
        session.series[1]
            .samples
            .push_back(sample(2, Some(BTreeMap::from([(key.clone(), 1024)]))));
        session.analysis.cursor = Some(Duration::from_secs(2));
        let html = render_html(&session, Duration::from_secs(3), Language::English).unwrap();
        assert!(html.contains("class=\"shared-cursor\""));
        assert!(html.contains("Left − Right: +1.00 MiB"));
        assert!(html.contains("2.000 s–2.000 s"));
        session.series[1].samples.push_back(sample(3, None));
        session.analysis.cursor = Some(Duration::from_secs(3));
        let html = render_html(&session, Duration::from_secs(3), Language::English).unwrap();
        assert!(html.contains("Left − Right: Unavailable"));
        session.analysis.cursor = Some(Duration::from_secs(8));
        let html = render_html(&session, Duration::from_secs(8), Language::English).unwrap();
        assert!(html.contains(Language::English.text(TextKey::MemoryCompareTimeSkew)));
        let vendor = pss_key(MetricSection::Summary, "Vendor metric");
        for device in &mut session.series {
            device.samples.clear();
            device
                .samples
                .push_back(sample(2, Some(BTreeMap::from([(vendor.clone(), 1024)]))));
        }
        session.analysis.cursor = Some(Duration::from_secs(2));
        let html = render_html(&session, Duration::from_secs(3), Language::English).unwrap();
        assert!(html.contains(Language::English.text(TextKey::MemoryCompareIncompatible)));
    }

    #[test]
    fn accounting_views_preserve_vendor_rows_and_never_add_auxiliary_or_nested_values() {
        let mut session = session(1);
        let summary_total = pss_key(MetricSection::Summary, "Total");
        let summary_java = pss_key(MetricSection::Summary, "Java Heap");
        let vendor = pss_key(MetricSection::Summary, "Vendor <row>");
        let detail_total = pss_key(MetricSection::Detail, "Total");
        let detail_dalvik = pss_key(MetricSection::Detail, "Dalvik Heap");
        let nested = pss_key(MetricSection::Detail, ".Heap");
        let aux = MetricKey {
            section: MetricSection::Objects,
            category: "Bitmap".into(),
            measure: "Size".into(),
            unit: MetricUnit::Kib,
        };
        let mut point = sample(
            2,
            Some(BTreeMap::from([
                (summary_total, 10_240),
                (summary_java.clone(), 4096),
                (vendor.clone(), 1024),
                (detail_total, 8192),
                (detail_dalvik.clone(), 3072),
                (nested, 2048),
                (aux, 1_000_000),
            ])),
        );
        point
            .accounting
            .extend([summary_java, vendor, detail_dalvik]);
        session.series[0].samples.push_back(point);
        let html = render_html(&session, Duration::from_secs(3), Language::English).unwrap();
        assert_eq!(html.matches("class=\"pss-accounting\"").count(), 1);
        let summary = panel(&html, "summary");
        assert!(summary.contains("<th scope=\"row\">Vendor &lt;row&gt;</th>"));
        assert!(summary.contains("<td>1.00 MiB</td><td>10.00%</td>"));
        assert!(summary.contains("<th scope=\"row\">Java Heap</th>"));
        assert!(summary.contains("<td>4.00 MiB</td><td>40.00%</td>"));
        assert!(summary.contains("<th scope=\"row\">Accounting difference</th>"));
        assert!(summary.contains("<td>+5.00 MiB</td>"));
        assert!(!summary.contains(".Heap"));
        assert!(!summary.contains("Bitmap"));
        assert!(!panel(&html, "detail").contains("class=\"pss-accounting\""));
    }

    #[test]
    fn report_cards_preserve_table_widths_and_adapt_to_the_content_column() {
        let mut session = session(1);
        session.series[0].samples.push_back(sample(
            1,
            Some(BTreeMap::from([(
                pss_key(MetricSection::Summary, "Total"),
                1024,
            )])),
        ));
        let html = render_html(&session, Duration::from_secs(2), Language::English).unwrap();
        assert!(html.contains("class=\"table metric-analysis\"><table class=\"comparison-table\""));
        assert!(html.contains(
            ".comparison-table{table-layout:fixed;min-width:calc(var(--columns)*144px)}"
        ));
        assert!(html.contains(".comparison-table thead th{text-align:center"));
        assert!(html.contains(".comparison-table tbody td{text-align:right"));
        assert!(html.contains(
            "grid-template-columns:repeat(auto-fit,minmax(min(100%,var(--metric-min-width)),1fr))"
        ));
        assert!(html.contains(".table{overflow:auto}"));
    }

    #[test]
    fn typical_full_history_fits_and_oversize_is_an_error() {
        let mut session = session(4);
        let keys = (0..130)
            .map(|i| {
                key(
                    SECTIONS[i % SECTIONS.len()].0,
                    &format!("Fixture metric {i:03}"),
                )
            })
            .collect::<Vec<_>>();
        for device in &mut session.series {
            device.latest_raw = Some("<&".repeat(RAW_PREVIEW_BYTES / 2));
            for tick in 0..121 {
                device.samples.push_back(sample(
                    tick,
                    Some(keys.iter().cloned().map(|key| (key, tick)).collect()),
                ));
            }
        }
        let elapsed = Duration::from_secs(120);
        let html = render_html(&session, elapsed, Language::English).unwrap();
        assert_eq!(html.matches("<svg ").count(), 78);
        assert_eq!(html.matches("<path class=\"series\"").count(), 78 * 4);
        assert!(html.len() < MAX_EXPORT_BYTES / 2, "{} bytes", html.len());
        eprintln!("Full-history fixture: {} bytes", html.len());
        session.series[0].target.process_name = "&".repeat(MAX_EXPORT_BYTES / 3);
        let error = render_html(&session, elapsed, Language::English).unwrap_err();
        assert!(error.contains("exceeds the export size limit"));
    }

    fn comparison_fixture() -> Session {
        let mut session = session(2);
        session.stopped_at = Some(Duration::from_secs(12));
        session.analysis.cursor = Some(Duration::from_secs(12));
        session.analysis.selection = Some(TimeRange {
            start: Duration::from_secs(2),
            end: Duration::from_secs(10),
        });
        for (index, device) in session.series.iter_mut().enumerate() {
            device.target.device_name = format!("T702W ({})", device.target.serial);
            device.identity = Some(aps_memory::diagnosis::DiagnosisProcess {
                serial: device.target.serial.clone(),
                pid: device.target.pid,
                process_name: device.target.process_name.clone(),
                package_name: device.target.package_name.clone(),
                boot_id: format!("fixture-boot-{index}"),
                start_ticks: 987_654 + index as u64,
            });
            for second in 1..=12 {
                if index == 1 && second == 6 {
                    device.samples.push_back(sample(second, None));
                    continue;
                }
                let mut metrics = BTreeMap::new();
                let mut accounting = BTreeSet::new();
                let value = 1024 * (20 + second + index as u64 * 4);
                for section in [MetricSection::Summary, MetricSection::Detail] {
                    let categories = if section == MetricSection::Summary {
                        [
                            "Java Heap",
                            "Native Heap",
                            if index == 0 {
                                "Graphics"
                            } else {
                                "Vendor <extra>"
                            },
                        ]
                    } else {
                        ["Dalvik Heap", "Native Heap", "Unknown"]
                    };
                    for measure in ["PSS", "RSS", "Swap PSS", "Heap Alloc"] {
                        metrics.insert(
                            MetricKey {
                                section,
                                category: "Total".into(),
                                measure: measure.into(),
                                unit: MetricUnit::Kib,
                            },
                            if measure == "Swap PSS" { 0 } else { value },
                        );
                    }
                    for category in categories {
                        let key = pss_key(section, category);
                        metrics.insert(key.clone(), value / 4);
                        accounting.insert(key);
                    }
                }
                for (section, category, measure, unit) in [
                    (MetricSection::Detail, ".so mmap", "PSS", MetricUnit::Kib),
                    (
                        MetricSection::Detail,
                        "Dalvik Details / .Heap",
                        "PSS",
                        MetricUnit::Kib,
                    ),
                    (
                        MetricSection::Detail,
                        "Dalvik Details / .Boot vdex mmap",
                        "PSS",
                        MetricUnit::Kib,
                    ),
                    (
                        MetricSection::Detail,
                        "Other Details / Vendor",
                        "PSS",
                        MetricUnit::Kib,
                    ),
                    (
                        MetricSection::Detail,
                        "Other Details / .Heap",
                        "PSS",
                        MetricUnit::Kib,
                    ),
                    (
                        MetricSection::Detail,
                        "Vendor Details / .Heap",
                        "PSS",
                        MetricUnit::Kib,
                    ),
                    (
                        MetricSection::Detail,
                        "Other Details / Total",
                        "Count",
                        MetricUnit::Count,
                    ),
                    (MetricSection::Objects, "Views", "Count", MetricUnit::Count),
                    (
                        MetricSection::Objects,
                        "Parcel memory",
                        "Size",
                        MetricUnit::Kib,
                    ),
                    (MetricSection::Sql, "MEMORY_USED", "Size", MetricUnit::Kib),
                    (
                        MetricSection::Budget,
                        "Estimate <untrusted>",
                        "Size",
                        MetricUnit::Kib,
                    ),
                ] {
                    metrics.insert(
                        MetricKey {
                            section,
                            category: category.into(),
                            measure: measure.into(),
                            unit,
                        },
                        second * 1024,
                    );
                }
                let mut point = sample(second, Some(metrics));
                point.started = point
                    .elapsed
                    .saturating_sub(Duration::from_millis(220 + index as u64 * 110));
                point.accounting = accounting;
                if second == 1 {
                    device.baseline = Some(point.clone());
                }
                device.samples.push_back(point);
            }
            device.latest_raw = Some(format!(
                "    Applications Memory Usage (in Kilobytes):\n    Uptime: 12345 Realtime: 23456\n\n    ** MEMINFO in pid {} [com.example&remote] **\n                   Pss  Private  Private  SwapPss      Rss     Heap     Heap     Heap\n                 Total    Dirty    Clean    Dirty    Total     Size    Alloc     Free\n                ------   ------   ------   ------   ------   ------   ------   ------\n    Native Heap   1234      567      123        0     4567     8901     6789     2112\n    TOTAL        32768    12345     6789        0    65536    54321    43210    11111\n    <escaped>&\n",
                device.target.pid
            ));
        }
        session
    }

    #[test]
    fn detail_report_preserves_every_card_and_source_identity_in_all_groups() {
        let session = comparison_fixture();
        let keys: BTreeSet<_> = session
            .series
            .iter()
            .flat_map(|device| &device.samples)
            .filter_map(|sample| sample.metrics.as_ref())
            .flat_map(|metrics| metrics.keys())
            .filter(|key| key.section == MetricSection::Detail)
            .collect();
        assert_eq!(keys.len(), 14);
        for language in [Language::English, Language::SimplifiedChinese] {
            let html = render_html(&session, Duration::from_secs(12), language).unwrap();
            let details = panel(&html, "detail");
            assert_eq!(details.matches("<article>").count(), keys.len());
            assert_eq!(details.matches("<svg ").count(), keys.len());
            assert_eq!(details.matches("class=\"detail-group\"").count(), 4);
            for kind in detail::DetailGroup::ALL {
                let marker = format!(
                    "<div class=\"detail-group\" data-group=\"{}\"><h3>{}</h3>",
                    kind.class(),
                    Esc(language.text(kind.label()))
                );
                let group = details
                    .split(&marker)
                    .nth(1)
                    .unwrap()
                    .split("<div class=\"detail-group\"")
                    .next()
                    .unwrap();
                let expected = keys.iter().filter(|key| detail::group_for(key) == kind);
                assert_eq!(group.matches("<article>").count(), expected.clone().count());
                for key in expected {
                    let title = format!(
                        "<article><h3>{} / {} <small>",
                        Esc(&key.category),
                        Esc(&key.measure)
                    );
                    assert_eq!(group.matches(&title).count(), 1, "{title}");
                    assert_eq!(details.matches(&title).count(), 1, "{title}");
                }
            }
            for source in ["Dalvik Details", "Other Details", "Vendor Details"] {
                let marker = format!("<h4 class=\"detail-source-label\">{source}</h4>");
                assert_eq!(details.matches(&marker).count(), 1);
                let source_html = details
                    .split(&marker)
                    .nth(1)
                    .unwrap()
                    .split("<div class=\"detail-source\">")
                    .next()
                    .unwrap();
                let expected = keys
                    .iter()
                    .filter(|key| detail::source_name(key) == Some(source));
                assert_eq!(
                    source_html.matches("<article>").count(),
                    expected.clone().count()
                );
                for key in expected {
                    assert!(source_html.contains(&format!(
                        "<article><h3>{} / {} <small>",
                        Esc(&key.category),
                        Esc(&key.measure)
                    )));
                }
            }
            let count_card = details
                .split("<article><h3>Other Details / Total / Count <small>")
                .nth(1)
                .unwrap()
                .split("</article>")
                .next()
                .unwrap();
            assert!(count_card.contains(&format!(
                "<td>12288 {}</td>",
                language.text(TextKey::MemoryCompareCount)
            )));
            assert!(!count_card.contains("MiB"));
        }
    }

    #[test]
    fn capture_exclusively_contains_device_table_and_preserves_summary_analysis() {
        let session = comparison_fixture();
        for language in [Language::English, Language::SimplifiedChinese] {
            let html = render_html(&session, Duration::from_secs(12), language).unwrap();
            let capture = panel(&html, "capture");
            assert!(capture.contains(&format!(
                "<h2>{}</h2>",
                Esc(language.text(TextKey::MemoryCompareCapture))
            )));
            assert_eq!(html.matches("id=\"devices\"").count(), 1);
            assert_eq!(html.matches("class=\"table device-comparison\"").count(), 1);
            assert!(capture.contains("id=\"devices\""));
            assert!(capture.contains("class=\"table device-comparison\""));
            for id in [
                "summary", "growth", "detail", "objects", "sql", "budget", "app-info", "notes",
                "raw",
            ] {
                assert!(!panel(&html, id).contains("id=\"devices\""), "{id}");
                assert!(!panel(&html, id).contains("device-comparison"), "{id}");
            }
            for class in ["pss-accounting", "metric-analysis"] {
                assert!(panel(&html, "summary").contains(class), "{class}");
                assert!(!capture.contains(class), "{class}");
            }
            assert_eq!(html.matches("class=\"analysis-context\"").count(), 1);
            let context = html.split("class=\"analysis-context\"").nth(1).unwrap();
            let context = context.split("</div>").next().unwrap();
            assert!(context.contains(language.text(TextKey::MemoryCompareAbsolute)));
            assert!(context.contains("2.000"));
            assert!(context.contains("10.000"));
            assert!(context.contains("12.000"));
            assert!(
                html.find("class=\"analysis-context\"").unwrap()
                    < html.find("<section id=\"capture\"").unwrap()
            );
            assert!(CSS.contains("#summary:target,#growth:target,#detail:target,#objects:target,#sql:target,#budget:target"));
            for id in [
                "capture", "summary", "growth", "detail", "objects", "sql", "budget", "app-info",
                "notes", "raw",
            ] {
                assert!(!panel(&html, id).contains("analysis-context"), "{id}");
            }
            assert!(!capture.contains("<svg"));
            for executable in ["<button", "<form", "<input", "<script"] {
                assert!(!html.contains(executable), "{executable}");
            }
        }
    }

    #[test]
    fn print_retains_shared_delta_context_regardless_of_selected_panel() {
        let mut session = comparison_fixture();
        session.analysis.mode = DisplayMode::Delta;
        let print = CSS.split("@media print{").nth(1).unwrap();
        assert!(print.contains(".report-content>.analysis-context{display:block}"));
        for (suffix, language) in [
            ("en", Language::English),
            ("zh", Language::SimplifiedChinese),
        ] {
            let html = render_html(&session, Duration::from_secs(12), language).unwrap();
            let context = html
                .split("class=\"analysis-context\"")
                .nth(1)
                .unwrap()
                .split("</div>")
                .next()
                .unwrap();
            assert!(context.contains(language.text(TextKey::MemoryCompareDeltaMode)));
            assert!(context.contains("2.000"));
            assert!(context.contains("10.000"));
            assert!(context.contains("12.000"));
            if let Some(directory) = std::env::var_os("APS_TEST_REPORT_DIR") {
                let directory = std::path::PathBuf::from(directory);
                std::fs::create_dir_all(&directory).unwrap();
                std::fs::write(directory.join(format!("report-print-{suffix}.html")), html)
                    .unwrap();
            }
        }
    }

    #[test]
    fn devices_share_tables_with_short_colored_headers_and_preserved_evidence() {
        let session = comparison_fixture();
        let elapsed = Duration::from_secs(12);
        let html = render_html(&session, elapsed, Language::English).unwrap();
        let overall = html
            .split("class=\"table overall-values\"")
            .nth(1)
            .unwrap()
            .split("</table>")
            .next()
            .unwrap();
        assert!(CSS.contains(".overall-values{padding:4px}"));
        assert!(CSS.contains(".overall-values th,.overall-values td{padding:2px 8px}"));
        assert_eq!(overall.matches("class=\"device-name\"").count(), 2);
        assert!(overall.contains("<th scope=\"col\">Name</th>"));
        assert!(
            overall
                .contains("<th scope=\"row\">Total PSS</th><td>32.00 MiB</td><td>36.00 MiB</td>")
        );
        assert!(
            overall.contains(
                "<th scope=\"row\">Total Swap PSS</th><td>0.00 MiB</td><td>0.00 MiB</td>"
            )
        );
        assert!(!html.contains("T702W (serial-"));
        for index in 0..2 {
            assert!(html.contains(&format!("color:{}", Color(index))));
            assert!(panel(&html, "capture").contains(&format!("serial-{index}")));
            assert!(panel(&html, "raw").contains(&format!("fixture-boot-{index}")));
        }
        let summary = panel(&html, "summary");
        assert!(!summary.contains("<svg"));
        assert!(!summary.contains("top-growth"));
        let growth = panel(&html, "growth");
        assert!(growth.contains("top-growth"));
        assert!(growth.contains("baseline-context"));
        assert!(growth.contains("1.000 s"));
        assert!(!growth.contains("pss-accounting"));
        assert!(!growth.contains("<svg"));
        assert_eq!(html.matches("class=\"top-growth\"").count(), 1);
        let accounting = summary
            .split("class=\"pss-accounting\"")
            .nth(1)
            .unwrap()
            .split("</article>")
            .next()
            .unwrap();
        assert_eq!(
            accounting
                .matches("scope=\"colgroup\" colspan=\"2\"")
                .count(),
            2
        );
        assert!(accounting.contains("<th scope=\"row\">Graphics</th><td>8.00 MiB</td><td>25.00%</td><td>&mdash;</td><td>&mdash;</td>"));
        assert!(accounting.contains("<th scope=\"row\">Vendor &lt;extra&gt;</th><td>&mdash;</td><td>&mdash;</td><td>9.00 MiB</td><td>25.00%</td>"));
        let details = panel(&html, "detail");
        assert!(details.contains("<svg"));
        for removed in [
            "pss-accounting",
            "id=\"devices\"",
            "analysis-context",
            "full-recording",
        ] {
            assert!(!details.contains(removed));
        }
        let notes = panel(&html, "notes");
        assert_eq!(notes.matches("<li>").count(), 5);
        assert!(notes.contains("class=\"notes-card\"><ol>"));
        assert!(!notes.contains("<svg"));
        assert!(html.contains("</main><footer class=\"report-status\">Stopped"));
        assert!(html.contains("Content-Security-Policy"));
        assert!(!html.contains("<script"));

        if let Some(directory) = std::env::var_os("APS_TEST_REPORT_DIR") {
            let directory = std::path::PathBuf::from(directory);
            std::fs::create_dir_all(&directory).unwrap();
            for (suffix, language) in [
                ("en", Language::English),
                ("zh", Language::SimplifiedChinese),
            ] {
                std::fs::write(
                    directory.join(format!("report-{suffix}.html")),
                    render_html(&session, elapsed, language).unwrap(),
                )
                .unwrap();
            }
        }
    }

    #[test]
    fn pss_comparison_preserves_zero_missing_and_negative_accounting_difference() {
        let mut session = session(3);
        let total = pss_key(MetricSection::Summary, "Total");
        let java = pss_key(MetricSection::Summary, "Java Heap");
        for (index, total_value, category_value) in [(0, 0, 0), (1, 1024, 2048)] {
            let mut point = sample(
                1,
                Some(BTreeMap::from([
                    (total.clone(), total_value),
                    (java.clone(), category_value),
                ])),
            );
            point.accounting.insert(java.clone());
            session.series[index].samples.push_back(point);
        }
        let html = render_html(&session, Duration::from_secs(2), Language::English).unwrap();
        let accounting = panel(&html, "summary")
            .split("class=\"pss-accounting\"")
            .nth(1)
            .unwrap()
            .split("</article>")
            .next()
            .unwrap();
        assert_row(
            accounting,
            TextKey::MemoryCompareTotalPss,
            &[
                "0.00 MiB", "&mdash;", "1.00 MiB", "100.00%", "&mdash;", "&mdash;",
            ],
        );
        assert!(accounting.contains("<th scope=\"row\">Java Heap</th><td>0.00 MiB</td><td>&mdash;</td><td>2.00 MiB</td><td>200.00%</td><td>&mdash;</td><td>&mdash;</td>"));
        assert_row(
            accounting,
            TextKey::MemoryCompareAccountingDifference,
            &[
                "+0.00 MiB",
                "&mdash;",
                "-1.00 MiB",
                "-100.00%",
                "&mdash;",
                "&mdash;",
            ],
        );
    }

    #[test]
    fn top_growth_rows_show_other_devices_actual_deltas_even_outside_their_top_five() {
        let mut session = session(2);
        // Growth uses the latest sample against each frozen baseline even when
        // the shared statistics selection and cursor point at older data.
        session.analysis.selection = Some(TimeRange {
            start: Duration::from_secs(1),
            end: Duration::from_secs(1),
        });
        session.analysis.cursor = Some(Duration::from_secs(1));
        for (index, device) in session.series.iter_mut().enumerate() {
            let categories = if index == 0 {
                vec![("Zero", 2), ("Negative", 2), ("Sixth", 2), ("Missing", 2)]
            } else {
                vec![
                    ("Zero", 1),
                    ("Negative", 0),
                    ("Sixth", 2),
                    ("A", 10),
                    ("B", 11),
                    ("C", 12),
                    ("D", 13),
                    ("E", 14),
                ]
            };
            let mut baseline = sample(1, Some(BTreeMap::new()));
            let mut current = sample(2, Some(BTreeMap::new()));
            for (category, value) in categories {
                let key = pss_key(MetricSection::Summary, category);
                baseline.metrics.as_mut().unwrap().insert(key.clone(), 1024);
                current
                    .metrics
                    .as_mut()
                    .unwrap()
                    .insert(key.clone(), value * 1024);
                baseline.accounting.insert(key.clone());
                current.accounting.insert(key);
            }
            device.baseline = Some(baseline);
            device.samples.push_back(current);
        }
        let html = render_html(&session, Duration::from_secs(2), Language::English).unwrap();
        assert!(!panel(&html, "summary").contains("top-growth"));
        assert_eq!(html.matches("class=\"top-growth\"").count(), 1);
        let growth = panel(&html, "growth")
            .split("class=\"top-growth\"")
            .nth(1)
            .unwrap()
            .split("</article>")
            .next()
            .unwrap();
        for (category, other) in [
            ("Zero", "+0.00 MiB"),
            ("Negative", "-1.00 MiB"),
            ("Sixth", "+1.00 MiB"),
            ("Missing", "&mdash;"),
        ] {
            assert!(growth.contains(&format!(
                "<tr><th scope=\"row\">{category}</th><td>+1.00 MiB</td><td>{other}</td></tr>"
            )));
        }
    }
}
