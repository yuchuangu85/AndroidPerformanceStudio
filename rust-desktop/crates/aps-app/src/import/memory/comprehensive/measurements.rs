use super::super::live_compare::meminfo::{MetricKey, MetricSection, MetricUnit, parse_meminfo};
use super::*;

#[derive(Default)]
pub(super) struct Measurements {
    pub(super) metrics: Vec<(MetricKey, u64)>,
}

impl Measurements {
    pub(super) fn load(session: &ComprehensiveSession, root: &Path) -> Self {
        // A validated meminfo report contains the complete per-process report,
        // even when its receipt is associated with a particular source.
        let mut receipts = session
            .channels
            .iter()
            .flat_map(|row| &row.artifacts)
            .filter(|receipt| receipt.relative_path.ends_with(".txt"))
            .collect::<Vec<_>>();
        receipts.sort_by_key(|receipt| receipt.interval.start_ms);
        for receipt in receipts.into_iter().take(256) {
            if receipt.size_bytes > 4 * 1024 * 1024 {
                continue;
            }
            let path = root.join(&receipt.relative_path);
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            let Ok(file) = fs::File::open(path) else {
                continue;
            };
            let mut text = String::new();
            if file
                .take(4 * 1024 * 1024 + 1)
                .read_to_string(&mut text)
                .is_err()
            {
                continue;
            }
            if text.len() > 4 * 1024 * 1024 {
                continue;
            }
            if let Ok(sample) =
                parse_meminfo(&text, session.process.pid, &session.process.process_name)
            {
                return Self {
                    metrics: sample.metrics.into_iter().collect(),
                };
            }
        }
        Self::default()
    }

    pub(super) fn pss(
        &self,
        channel: MemoryChannel,
        session: &ComprehensiveSession,
    ) -> Option<u64> {
        if channel == MemoryChannel::MapsSmaps {
            return session.accounting.as_ref().and_then(|value| value.pss_kib);
        }
        let category = match channel {
            MemoryChannel::Java => "Java Heap",
            MemoryChannel::Native => "Native Heap",
            MemoryChannel::Graphics => "Graphics",
            MemoryChannel::Threads => "Stack",
            _ => return None,
        };
        self.metrics
            .iter()
            .find(|(key, _)| {
                key.section == MetricSection::Summary
                    && key.category == category
                    && key.measure == "PSS"
                    && key.unit == MetricUnit::Kib
            })
            .map(|(_, value)| *value)
    }

    pub(super) fn rows(&self, channel: MemoryChannel) -> Vec<(String, String, String)> {
        self.metrics
            .iter()
            .filter(|(key, _)| match channel {
                MemoryChannel::Java => key.category == "Java Heap" || key.category == "Dalvik Heap",
                MemoryChannel::Native => key.category == "Native Heap",
                MemoryChannel::Graphics => {
                    key.category == "Graphics"
                        || key.category.contains("EGL")
                        || key.category.contains("GL mtrack")
                }
                MemoryChannel::Art => {
                    key.category.contains(".art")
                        || key.category.contains("JIT")
                        || key.category.contains("Dalvik Other")
                }
                MemoryChannel::Threads => key.category == "Stack",
                MemoryChannel::Sqlite => key.section == MetricSection::Sql,
                MemoryChannel::WebView => {
                    key.section == MetricSection::Objects
                        && key.category.to_ascii_lowercase().contains("webview")
                }
                _ => false,
            })
            .map(|(key, value)| {
                let scope = match key.section {
                    MetricSection::Summary => "App Summary",
                    MetricSection::Detail => "Detail",
                    MetricSection::Objects => "Objects",
                    MetricSection::Sql => "SQL",
                    MetricSection::Budget => "Budget",
                };
                (
                    format!("{} / {} ({scope})", key.category, key.measure),
                    value.to_string(),
                    match key.unit {
                        MetricUnit::Kib => "KiB",
                        MetricUnit::Count => "count",
                    }
                    .to_owned(),
                )
            })
            .collect()
    }
}

pub(super) fn memory_size(value: Option<u64>, language: Language) -> String {
    match value {
        None => localized(language, "Unknown", "未知").into(),
        Some(value) if value >= 1024 => format!("{:.2} MiB", value as f64 / 1024.),
        Some(value) => format!("{value} KiB"),
    }
}

pub(super) fn table(headers: &[&str], rows: Vec<Vec<String>>, colors: &StudioColors) -> Div {
    let mut result = div().flex().flex_col().min_w_0().w_full();
    for (index, cells) in std::iter::once(
        headers
            .iter()
            .map(|value| value.to_string())
            .collect::<Vec<_>>(),
    )
    .chain(rows)
    .enumerate()
    {
        let mut row = div()
            .flex()
            .min_w_0()
            .min_h(px(28.))
            .border_b_1()
            .border_color(colors.border);
        if index == 0 {
            row = row
                .bg(colors.section_background)
                .font_weight(FontWeight::SEMIBOLD);
        }
        for (column, text) in cells.into_iter().enumerate() {
            let cell = div().px(px(8.)).py(px(5.)).min_w_0().child(text);
            row = row.child(if column == 0 {
                cell.flex_1()
            } else {
                cell.w(px(if column == 1 { 132. } else { 88. }))
                    .flex_shrink_0()
            });
        }
        result = result.child(row);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn measured_zero_and_missing_are_distinct() {
        assert_eq!(memory_size(Some(0), Language::English), "0 KiB");
        assert_eq!(memory_size(None, Language::English), "Unknown");
        assert_eq!(memory_size(Some(2048), Language::English), "2.00 MiB");
    }
    #[::core::prelude::v1::test]
    fn sizes_use_only_summary_pss_and_source_rows_are_filtered() {
        let values = Measurements {
            metrics: vec![
                (
                    MetricKey {
                        section: MetricSection::Summary,
                        category: "Java Heap".into(),
                        measure: "PSS".into(),
                        unit: MetricUnit::Kib,
                    },
                    2048,
                ),
                (
                    MetricKey {
                        section: MetricSection::Summary,
                        category: "Native Heap".into(),
                        measure: "PSS".into(),
                        unit: MetricUnit::Kib,
                    },
                    0,
                ),
            ],
        };
        assert_eq!(values.rows(MemoryChannel::Java).len(), 1);
        assert_eq!(values.rows(MemoryChannel::Native)[0].1, "0");
        assert!(values.rows(MemoryChannel::Bitmap).is_empty());
    }
}
