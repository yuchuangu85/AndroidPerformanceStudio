use super::super::live_compare::meminfo::{MetricKey, MetricSection, MetricUnit, parse_meminfo};
use super::*;

pub(super) fn is_graphics_metric(key: &MetricKey) -> bool {
    matches!(key.section, MetricSection::Summary | MetricSection::Detail)
        && (key.category == "Gfx dev"
            || key.category.contains("Graphics")
            || key.category.contains("EGL")
            || key.category.contains("GL mtrack"))
}

#[derive(Default)]
pub(super) struct Measurements {
    pub(super) metrics: Vec<(MetricKey, u64)>,
    pub(super) process_stack_virtual_kib: Option<u64>,
}

impl Measurements {
    pub(super) fn load(session: &ComprehensiveSession, root: &Path) -> Self {
        let process_stack_virtual_kib = load_process_stack_virtual_kib(session, root);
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
                    process_stack_virtual_kib,
                };
            }
        }
        Self {
            process_stack_virtual_kib,
            ..Self::default()
        }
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
                MemoryChannel::Graphics => is_graphics_metric(key),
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
                    match key.unit {
                        MetricUnit::Kib => mib_value(*value),
                        MetricUnit::Count => value.to_string(),
                    },
                    match key.unit {
                        MetricUnit::Kib => "MiB",
                        MetricUnit::Count => "count",
                    }
                    .to_owned(),
                )
            })
            .collect()
    }
}

/// VmStk belongs to the process status source, independently of task metadata.
pub(super) fn load_process_stack_virtual_kib(
    session: &ComprehensiveSession,
    root: &Path,
) -> Option<u64> {
    const MAX_STATUS_BYTES: u64 = 64 * 1024;
    let mut sources = session
        .observations
        .iter()
        .filter_map(|row| row.strip_suffix(": source proc_status"));
    let relative = sources.next()?;
    if sources.next().is_some()
        || relative.is_empty()
        || !Path::new(relative)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        return None;
    }
    let mut receipts = session
        .channels
        .iter()
        .flat_map(|row| &row.artifacts)
        .filter(|receipt| receipt.relative_path == relative);
    let receipt = receipts.next()?;
    if receipts.next().is_some() || receipt.size_bytes > MAX_STATUS_BYTES {
        return None;
    }
    let path = root.join(relative);
    let metadata = fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file()
        || metadata.len() != receipt.size_bytes
        || !path
            .canonicalize()
            .ok()?
            .starts_with(root.canonicalize().ok()?)
    {
        return None;
    }
    let file = fs::File::open(&path).ok()?;
    let opened = file.metadata().ok()?;
    if !opened.is_file() || opened.len() != receipt.size_bytes {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_STATUS_BYTES).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != receipt.size_bytes
        || aps_contracts::SourceDigest::hash_reader(bytes.as_slice(), MAX_STATUS_BYTES).ok()?
            != aps_contracts::SourceDigest::from_hex(&receipt.sha256).ok()?
    {
        return None;
    }
    let thread = model::parse_thread_status(std::str::from_utf8(&bytes).ok()?).ok()?;
    if thread.tid != session.process.pid || thread.tgid != session.process.pid {
        return None;
    }
    thread.stack_virtual_kib
}

pub(super) fn mib_value(kib: u64) -> String {
    let mib = kib as f64 / 1024.;
    if mib > 0. && mib < 0.01 {
        format!("{mib:.4}")
    } else {
        format!("{mib:.2}")
    }
}

pub(super) fn memory_size(value: Option<u64>, language: Language) -> String {
    match value {
        None => localized(language, "Unknown", "未知").into(),
        Some(value) => format!("{} MiB", mib_value(value)),
    }
}

#[derive(Clone, Copy)]
pub(super) enum TableLayout {
    Metrics,
    Threads,
}

pub(super) fn table(
    headers: &[&str],
    rows: Vec<Vec<String>>,
    colors: &StudioColors,
    layout: TableLayout,
) -> Div {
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
            row = row.child(match (layout, column) {
                (TableLayout::Threads, 0) => cell.w(px(64.)).flex_shrink_0(),
                (TableLayout::Threads, _) | (TableLayout::Metrics, 0) => cell.flex_1(),
                (TableLayout::Metrics, _) => cell
                    .w(px(if column == 1 { 132. } else { 88. }))
                    .flex_shrink_0(),
            });
        }
        result = result.child(row);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    const STATUS: &str = "Name: app\nState: S\nPid: 42\nTgid: 42\nVmStk: 8192 kB\n";
    const STATUS_PATH: &str = "artifacts/proc_status.txt";

    struct ArchiveFixture {
        root: PathBuf,
        session: ComprehensiveSession,
    }
    impl ArchiveFixture {
        fn new(status: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let root = std::env::temp_dir().join(format!(
                "aps-process-stack-{}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            ));
            fs::create_dir_all(root.join("artifacts")).unwrap();
            let mut session = ComprehensiveSession::new(
                "process-stack".into(),
                aps_memory::diagnosis::DiagnosisProcess {
                    serial: "device".into(),
                    pid: 42,
                    process_name: "com.example".into(),
                    package_name: "com.example".into(),
                    boot_id: "boot".into(),
                    start_ticks: 100,
                },
                CaptureInterval {
                    start_ms: 0,
                    end_ms: 100,
                },
            )
            .unwrap();
            // A valid meminfo deliberately precedes process status.
            for (path, text, channel, start_ms) in [
                (
                    "artifacts/meminfo.txt",
                    "** MEMINFO in pid 42 [com.example] **\nApp Summary\nPss(KB)\nStack: 128\nTOTAL PSS: 128\n",
                    MemoryChannel::Java,
                    0,
                ),
                (STATUS_PATH, status, MemoryChannel::MapsSmaps, 2),
            ] {
                fs::write(root.join(path), text).unwrap();
                session
                    .add_artifact(
                        &root,
                        channel,
                        path,
                        CaptureInterval {
                            start_ms,
                            end_ms: start_ms + 1,
                        },
                    )
                    .unwrap();
            }
            session
                .observations
                .push(format!("{STATUS_PATH}: source proc_status"));
            Self { root, session }
        }
        fn load(&self) -> Measurements {
            Measurements::load(&self.session, &self.root)
        }
        fn receipt(&mut self) -> &mut model::ArtifactReceipt {
            self.session
                .channels
                .iter_mut()
                .flat_map(|row| &mut row.artifacts)
                .find(|receipt| receipt.relative_path == STATUS_PATH)
                .unwrap()
        }
    }
    impl Drop for ArchiveFixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[::core::prelude::v1::test]
    fn process_status_survives_early_meminfo_without_summing_threads() {
        for count in [55, 61] {
            let mut fixture = ArchiveFixture::new(STATUS);
            let thread = model::parse_thread_status(STATUS).unwrap();
            fixture.session.threads = (0..count)
                .map(|index| model::ThreadMetadata {
                    tid: 42 + index,
                    ..thread.clone()
                })
                .collect();
            let loaded = fixture.load();
            assert_eq!(loaded.process_stack_virtual_kib, Some(8192));
            assert_eq!(
                loaded.pss(MemoryChannel::Threads, &fixture.session),
                Some(128)
            );
            assert!(!loaded.metrics.is_empty());
            for row in &mut fixture.session.channels {
                row.artifacts
                    .retain(|r| r.relative_path != "artifacts/meminfo.txt");
            }
            let loaded = fixture.load();
            assert!(loaded.metrics.is_empty());
            assert_eq!(loaded.process_stack_virtual_kib, Some(8192));
        }
    }

    #[::core::prelude::v1::test]
    fn process_status_requires_unique_exact_source_and_receipt_without_thread_fallback() {
        for case in 0..6 {
            let mut fixture = ArchiveFixture::new(STATUS);
            fixture
                .session
                .threads
                .push(model::parse_thread_status(STATUS).unwrap());
            match case {
                0 => fixture.session.observations.clear(),
                1 => fixture.session.observations[0].push(' '),
                2 => fixture
                    .session
                    .observations
                    .push(format!("{STATUS_PATH}: source proc_status")),
                3 => {
                    fixture.session.observations[0] =
                        "artifacts/missing.txt: source proc_status".into()
                }
                4 => fixture
                    .session
                    .channels
                    .iter_mut()
                    .for_each(|row| row.artifacts.clear()),
                5 => {
                    let receipt = fixture.receipt().clone();
                    fixture.session.channels[0].artifacts.push(receipt);
                }
                _ => unreachable!(),
            }
            assert_eq!(
                fixture.load().process_stack_virtual_kib,
                None,
                "case {case}"
            );
        }
    }

    #[::core::prelude::v1::test]
    fn missing_invalid_or_wrong_process_status_remains_unknown() {
        for status in [
            STATUS.replace("VmStk: 8192 kB\n", ""),
            STATUS.replace("Pid: 42", "Pid: 43"),
            STATUS.replace("Tgid: 42", "Tgid: 43"),
            STATUS.replace("8192 kB", "invalid kB"),
            format!("{STATUS}VmStk: 1 kB\n"),
            "damaged status".into(),
            STATUS.replace("8192", "0"),
        ] {
            let fixture = ArchiveFixture::new(&status);
            let expected = if status.contains("VmStk: 0 kB") {
                Some(0)
            } else {
                None
            };
            assert_eq!(
                fixture.load().process_stack_virtual_kib,
                expected,
                "{status}"
            );
        }
    }

    #[::core::prelude::v1::test]
    fn damaged_receipt_archive_and_oversized_status_remain_unknown() {
        for case in 0..7 {
            let mut fixture = ArchiveFixture::new(STATUS);
            match case {
                0 => fixture.receipt().size_bytes += 1,
                1 => fixture.receipt().sha256 = "invalid".into(),
                2 => fixture.receipt().sha256 = "0".repeat(64),
                3 => fs::write(
                    fixture.root.join(STATUS_PATH),
                    STATUS.replace("8192", "8193"),
                )
                .unwrap(),
                4 => fs::remove_file(fixture.root.join(STATUS_PATH)).unwrap(),
                5 => {
                    fs::write(fixture.root.join(STATUS_PATH), vec![b'x'; 64 * 1024 + 1]).unwrap();
                    fixture.receipt().size_bytes = 64 * 1024 + 1;
                }
                6 => fs::write(fixture.root.join(STATUS_PATH), "short").unwrap(),
                _ => unreachable!(),
            }
            assert_eq!(
                fixture.load().process_stack_virtual_kib,
                None,
                "case {case}"
            );
        }
    }

    #[::core::prelude::v1::test]
    fn measured_zero_and_missing_are_distinct() {
        assert_eq!(memory_size(Some(0), Language::English), "0.00 MiB");
        assert_eq!(memory_size(None, Language::English), "Unknown");
        assert_eq!(memory_size(Some(2048), Language::English), "2.00 MiB");
        assert_eq!(memory_size(Some(512), Language::English), "0.50 MiB");
        assert_eq!(memory_size(Some(1), Language::English), "0.0010 MiB");
        assert_eq!(memory_size(None, Language::SimplifiedChinese), "未知");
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
                (
                    MetricKey {
                        section: MetricSection::Objects,
                        category: "WebViews".into(),
                        measure: "Count".into(),
                        unit: MetricUnit::Count,
                    },
                    3,
                ),
                (
                    MetricKey {
                        section: MetricSection::Sql,
                        category: "MEMORY_USED".into(),
                        measure: "Size".into(),
                        unit: MetricUnit::Kib,
                    },
                    512,
                ),
            ],
            ..Measurements::default()
        };
        assert_eq!(values.rows(MemoryChannel::Java).len(), 1);
        assert_eq!(values.rows(MemoryChannel::Java)[0].1, "2.00");
        assert_eq!(values.rows(MemoryChannel::Java)[0].2, "MiB");
        assert_eq!(values.rows(MemoryChannel::Native)[0].1, "0.00");
        assert_eq!(values.rows(MemoryChannel::Sqlite)[0].1, "0.50");
        assert_eq!(values.rows(MemoryChannel::Sqlite)[0].2, "MiB");
        assert_eq!(values.rows(MemoryChannel::WebView)[0].1, "3");
        assert_eq!(values.rows(MemoryChannel::WebView)[0].2, "count");
        assert!(values.rows(MemoryChannel::Bitmap).is_empty());
    }

    #[::core::prelude::v1::test]
    fn graphics_filter_keeps_vendor_labels_without_cross_section_matches() {
        let mut key = MetricKey {
            section: MetricSection::Detail,
            category: "Vendor Graphics".into(),
            measure: "PSS".into(),
            unit: MetricUnit::Kib,
        };
        assert!(is_graphics_metric(&key));
        for section in [
            MetricSection::Objects,
            MetricSection::Sql,
            MetricSection::Budget,
        ] {
            key.section = section;
            assert!(!is_graphics_metric(&key));
        }
    }

    #[::core::prelude::v1::test]
    fn graphics_rows_preserve_sources_equal_values_and_gfx_device_metrics() {
        let mut values = Measurements::default();
        for (section, category, measure, value) in [
            (MetricSection::Summary, "Graphics", "PSS", 194_504),
            (MetricSection::Summary, "Graphics", "RSS", 194_504),
            (MetricSection::Detail, "EGL mtrack", "PSS", 169_924),
            (
                MetricSection::Detail,
                "EGL mtrack",
                "Private Dirty",
                169_924,
            ),
            (MetricSection::Detail, "EGL mtrack", "RSS", 169_924),
            (MetricSection::Detail, "GL mtrack", "PSS", 24_580),
            (MetricSection::Detail, "GL mtrack", "RSS", 24_580),
            (MetricSection::Detail, "Gfx dev", "PSS", 0),
            (MetricSection::Detail, "Gfx dev", "RSS", 0),
            (MetricSection::Detail, "Native Heap", "PSS", 194_504),
            (MetricSection::Detail, "Other mtrack", "PSS", 1024),
        ] {
            values.metrics.push((
                MetricKey {
                    section,
                    category: category.into(),
                    measure: measure.into(),
                    unit: MetricUnit::Kib,
                },
                value,
            ));
        }
        let rows = values.rows(MemoryChannel::Graphics);
        assert_eq!(
            rows.len(),
            9,
            "every graphics identity remains a separate row"
        );
        for label in [
            "EGL mtrack / PSS (Detail)",
            "EGL mtrack / Private Dirty (Detail)",
            "EGL mtrack / RSS (Detail)",
        ] {
            assert!(rows.contains(&(label.into(), "165.94".into(), "MiB".into())));
        }
        assert!(rows.contains(&(
            "Graphics / PSS (App Summary)".into(),
            "189.95".into(),
            "MiB".into()
        )));
        assert!(rows.contains(&("Gfx dev / PSS (Detail)".into(), "0.00".into(), "MiB".into())));
        assert!(
            !rows.iter().any(
                |(label, _, _)| label.contains("Native Heap") || label.contains("Other mtrack")
            )
        );
        assert_eq!(
            values.metrics.len(),
            11,
            "display does not mutate the raw metrics"
        );
        let fixture = ArchiveFixture::new(STATUS);
        assert_eq!(
            values.pss(MemoryChannel::Graphics, &fixture.session),
            Some(194_504)
        );
        values
            .metrics
            .retain(|(key, _)| key.section != MetricSection::Summary);
        assert_eq!(values.pss(MemoryChannel::Graphics, &fixture.session), None);
        assert!(!values.rows(MemoryChannel::Graphics).is_empty());
    }

    #[::core::prelude::v1::test]
    fn gfx_device_only_reports_are_detected_without_inventing_a_summary() {
        let sample = parse_meminfo(
            "** MEMINFO in pid 42 [com.example] **\n\
             Pss Pss Shared Private Shared Private SwapPss Rss\n\
             Total Clean Dirty Dirty Clean Clean Dirty Total\n\
             Gfx dev 1024 0 0 512 0 256 0 2048\n",
            42,
            "com.example",
        )
        .unwrap();
        assert!(sample.metrics.keys().any(is_graphics_metric));
        let values = Measurements {
            metrics: sample.metrics.into_iter().collect(),
            ..Default::default()
        };
        let rows = values.rows(MemoryChannel::Graphics);
        assert_eq!(rows.len(), 8);
        for (measure, value) in [
            ("PSS", "1.00"),
            ("RSS", "2.00"),
            ("Private Dirty", "0.50"),
            ("Private Clean", "0.25"),
        ] {
            assert!(rows.contains(&(
                format!("Gfx dev / {measure} (Detail)"),
                value.into(),
                "MiB".into(),
            )));
        }
        let fixture = ArchiveFixture::new(STATUS);
        assert_eq!(values.pss(MemoryChannel::Graphics, &fixture.session), None);
        assert_eq!(mib_value(1024), "1.00");
        assert_eq!(mib_value(1025), "1.00");
    }
}
