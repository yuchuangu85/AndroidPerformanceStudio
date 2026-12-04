//! Display-only grouping of detail metrics; original identities stay intact.

use super::{MetricKey, MetricSection};
use aps_ui_foundation::TextKey;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DetailGroup {
    Heap,
    Mappings,
    Dalvik,
    Other,
}

impl DetailGroup {
    pub(super) const ALL: [Self; 4] = [Self::Heap, Self::Mappings, Self::Dalvik, Self::Other];

    pub(super) fn label(self) -> TextKey {
        match self {
            Self::Heap => TextKey::MemoryCompareDetailHeap,
            Self::Mappings => TextKey::MemoryCompareDetailMappings,
            Self::Dalvik => TextKey::MemoryCompareDetailDalvik,
            Self::Other => TextKey::MemoryCompareDetailOther,
        }
    }

    pub(super) fn class(self) -> &'static str {
        match self {
            Self::Heap => "heap",
            Self::Mappings => "mappings",
            Self::Dalvik => "dalvik",
            Self::Other => "other",
        }
    }
}

pub(super) struct DetailGroupKeys<'a> {
    pub(super) kind: DetailGroup,
    pub(super) sources: Vec<DetailSource<'a>>,
}

pub(super) struct DetailSource<'a> {
    pub(super) name: Option<&'a str>,
    pub(super) keys: Vec<&'a MetricKey>,
}

pub(super) fn source_name(key: &MetricKey) -> Option<&str> {
    let (source, _) = key.category.split_once(" / ")?;
    source.ends_with(" Details").then_some(source)
}

pub(super) fn group_for(key: &MetricKey) -> DetailGroup {
    // A child row belongs to its actual source, even if its name contains mmap/Heap.
    if let Some(source) = source_name(key) {
        return if source == "Dalvik Details" {
            DetailGroup::Dalvik
        } else {
            DetailGroup::Other
        };
    }
    if key.category.ends_with(" mmap") {
        DetailGroup::Mappings
    } else if key.category.ends_with(" Heap") || key.measure.starts_with("Heap ") {
        DetailGroup::Heap
    } else {
        DetailGroup::Other
    }
}

pub(super) fn grouped<'a>(
    keys: &[&'a MetricKey],
    filter: Option<DetailGroup>,
) -> Vec<DetailGroupKeys<'a>> {
    DetailGroup::ALL
        .into_iter()
        .filter(|kind| filter.is_none_or(|filter| *kind == filter))
        .filter_map(|kind| {
            let mut sources = BTreeMap::<Option<&str>, Vec<&MetricKey>>::new();
            for key in keys
                .iter()
                .copied()
                .filter(|key| key.section == MetricSection::Detail && group_for(key) == kind)
            {
                sources.entry(source_name(key)).or_default().push(key);
            }
            (!sources.is_empty()).then(|| DetailGroupKeys {
                kind,
                sources: sources
                    .into_iter()
                    .map(|(name, keys)| DetailSource { name, keys })
                    .collect(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::memory::live_compare::meminfo::MetricUnit;

    fn key(category: &str, measure: &str) -> MetricKey {
        MetricKey {
            section: MetricSection::Detail,
            category: category.into(),
            measure: measure.into(),
            unit: MetricUnit::Kib,
        }
    }

    #[test]
    fn sources_take_precedence_over_heap_and_mapping_child_names() {
        for (category, measure, group, source) in [
            ("Native Heap", "PSS", DetailGroup::Heap, None),
            ("Dalvik Heap", "Heap Alloc", DetailGroup::Heap, None),
            ("Vendor", "Heap Free", DetailGroup::Heap, None),
            (".apk mmap", "PSS", DetailGroup::Mappings, None),
            (".custom mmap", "Heap Alloc", DetailGroup::Mappings, None),
            (
                "Dalvik Details / .Heap",
                "PSS",
                DetailGroup::Dalvik,
                Some("Dalvik Details"),
            ),
            (
                "Dalvik Details / .Boot vdex mmap",
                "RSS",
                DetailGroup::Dalvik,
                Some("Dalvik Details"),
            ),
            (
                "Other Details / .Heap",
                "Heap Alloc",
                DetailGroup::Other,
                Some("Other Details"),
            ),
            (
                "Vendor Details / .custom mmap",
                "PSS",
                DetailGroup::Other,
                Some("Vendor Details"),
            ),
            ("Total", "PSS", DetailGroup::Other, None),
            ("Stack", "RSS", DetailGroup::Other, None),
            ("Unknown", "PSS", DetailGroup::Other, None),
            ("Vendor / label", "PSS", DetailGroup::Other, None),
        ] {
            let key = key(category, measure);
            assert_eq!(group_for(&key), group, "{category} / {measure}");
            assert_eq!(source_name(&key), source);
        }
    }

    #[test]
    fn grouping_preserves_every_detail_identity_once_and_keeps_sources_separate() {
        let keys = [
            key("Native Heap", "PSS"),
            key("Native Heap", "Heap Alloc"),
            key(".apk mmap", "PSS"),
            key("Dalvik Details / Vendor", "PSS"),
            key("Other Details / Vendor", "PSS"),
            key("Vendor Details / Vendor", "PSS"),
            key("Total", "PSS"),
            key("Vendor", "PSS"),
        ];
        let refs: Vec<_> = keys.iter().collect();
        let groups = grouped(&refs, None);
        assert_eq!(
            groups.iter().map(|group| group.kind).collect::<Vec<_>>(),
            DetailGroup::ALL
        );
        let flattened: Vec<_> = groups
            .iter()
            .flat_map(|group| &group.sources)
            .flat_map(|source| &source.keys)
            .copied()
            .collect();
        assert_eq!(flattened.len(), keys.len());
        for original in &keys {
            assert_eq!(
                flattened
                    .iter()
                    .filter(|key| std::ptr::eq(**key, original))
                    .count(),
                1
            );
        }
        let other = &groups[3];
        assert_eq!(
            other
                .sources
                .iter()
                .map(|source| source.name)
                .collect::<Vec<_>>(),
            [None, Some("Other Details"), Some("Vendor Details")]
        );
        for kind in DetailGroup::ALL {
            let subset = grouped(&refs, Some(kind));
            assert_eq!(subset.len(), 1);
            assert_eq!(subset[0].kind, kind);
            assert_eq!(
                subset[0]
                    .sources
                    .iter()
                    .map(|source| source.keys.len())
                    .sum::<usize>(),
                keys.iter().filter(|key| group_for(key) == kind).count()
            );
        }
    }

    #[test]
    fn empty_or_non_detail_input_never_falls_back_to_another_group() {
        let heap = key("Native Heap", "PSS");
        assert!(grouped(&[], None).is_empty());
        assert!(grouped(&[&heap], Some(DetailGroup::Dalvik)).is_empty());
        let objects = MetricKey {
            section: MetricSection::Objects,
            ..heap
        };
        assert!(grouped(&[&objects], None).is_empty());
    }
}
