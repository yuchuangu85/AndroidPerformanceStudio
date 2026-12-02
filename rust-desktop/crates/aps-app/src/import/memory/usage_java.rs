//! High-occupancy evidence from the selected HPROF, not a leak detector.
use super::ImportWorkspace;
use super::comparison::{DrilldownSnapshot, display_class_name, format_bytes, format_count};
use super::state::{InspectorTab, MemoryViewMode};
use super::widgets::toolbar_button;
use crate::studio::{self, StudioColors};
use aps_memory::{
    ClassStats, ClassifierColumn, ClassifierRow, InstanceRow, MemoryFilter, MemorySnapshot,
    SortDirection,
};
use aps_ui_foundation::Language;
use gpui_kit::{prelude::*, *};
use std::{cmp::Reverse, collections::BinaryHeap};

const TOP_CLASSES: usize = 4;

#[derive(Clone, PartialEq, Eq)]
enum Scope {
    App,
    SelectedHeap(String),
    WholeSnapshot,
}

impl Scope {
    fn choose(snapshot: &MemorySnapshot, selected: Option<&str>) -> Self {
        match selected {
            Some(heap) => Self::SelectedHeap(heap.to_owned()),
            None if snapshot.per_heap_classes.contains_key("App") => Self::App,
            None => Self::WholeSnapshot,
        }
    }

    fn heap(&self) -> Option<&str> {
        match self {
            Self::App => Some("App"),
            Self::SelectedHeap(heap) => Some(heap),
            Self::WholeSnapshot => None,
        }
    }

    fn classes<'a>(&self, snapshot: &'a MemorySnapshot) -> &'a [ClassStats] {
        match self.heap() {
            Some(heap) => snapshot
                .per_heap_classes
                .get(heap)
                .map_or(&[], Vec::as_slice),
            None => &snapshot.classes,
        }
    }
}

fn localized(language: Language, en: &'static str, zh: &'static str) -> &'static str {
    if language.resolved() == Language::SimplifiedChinese {
        zh
    } else {
        en
    }
}

/// Use shallow bytes for owned size. Retained sizes overlap between objects
/// and are investigated via the dominator tree, never ranked as class totals.
fn top_classes(classes: &[ClassStats]) -> Vec<&ClassStats> {
    // Bound the work set and sort by a deterministic metric/name pair. The
    // projection is displayed in Classes, which can render on each query edit.
    let mut top = BinaryHeap::with_capacity(TOP_CLASSES + 1);
    for (index, row) in classes
        .iter()
        .enumerate()
        .filter(|(_, r)| r.shallow_size > 0)
    {
        top.push((Reverse(row.shallow_size), row.class_name.as_str(), index));
        if top.len() > TOP_CLASSES {
            top.pop();
        }
    }
    top.into_sorted_vec()
        .into_iter()
        .map(|(_, _, index)| &classes[index])
        .collect()
}

fn largest_page_instance(rows: &[InstanceRow]) -> Option<&InstanceRow> {
    rows.iter()
        .filter(|row| row.shallow_size_known && row.shallow_size > 0)
        .min_by_key(|row| (Reverse(row.shallow_size), row.object_id))
}

fn exact_classifier(scope: &Scope, stats: &ClassStats) -> ClassifierRow {
    ClassifierRow {
        id: match scope.heap() {
            Some(heap) => format!("heap:{heap}/class:{}", stats.class_name),
            None => format!("class:{}", stats.class_name),
        },
        label: display_class_name(stats),
        class_name: Some(stats.class_name.clone()),
        total_count: stats.total_count.unwrap_or(stats.instance_count),
        shallow_size: stats.shallow_size,
        retained_size: stats.retained_size,
        heap_name: scope.heap().map(str::to_owned),
        // A root heap node is a disclosure action; this is its concrete child.
        depth: u32::from(scope.heap().is_some()),
        ..Default::default()
    }
}

impl ImportWorkspace {
    fn java_usage_allowed(&self, binding: &DrilldownSnapshot) -> bool {
        self.memory_state.view_mode == MemoryViewMode::Classes
            && !self.busy
            && !self.export_busy
            && !self.memory_capture.in_progress
            && !self.memory_state.loading
            && self
                .memory_snapshot_id
                .zip(self.memory_state.snapshot.as_deref())
                .is_some_and(|(tab, snapshot)| binding.matches(tab, snapshot))
    }

    fn java_usage_open_class(
        &mut self,
        binding: &DrilldownSnapshot,
        scope: &Scope,
        class_name: &str,
        cx: &mut Context<Self>,
    ) {
        if !self.java_usage_allowed(binding) {
            return;
        }
        let Some(snapshot) = self.memory_state.snapshot.as_deref() else {
            return;
        };
        if Scope::choose(snapshot, self.memory_state.filter.heap.as_deref()) != *scope {
            return;
        }
        let mut candidates = scope
            .classes(snapshot)
            .iter()
            .filter(|row| row.class_name == class_name);
        let Some(stats) = candidates.next() else {
            return;
        };
        if candidates.next().is_some() {
            return;
        }
        let row = exact_classifier(scope, stats);
        let filter = MemoryFilter {
            heap: scope.heap().map(str::to_owned),
            ..Default::default()
        };
        self.memory_apply_filter(filter, cx);
        self.memory_state.sort_column = ClassifierColumn::ShallowSize;
        self.memory_state.sort_direction = SortDirection::Descending;
        self.memory_state.refresh_presenter();
        self.memory_select_classifier(row, cx);
    }

    pub(super) fn render_java_usage(
        &self,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (tab, snapshot) = self
            .memory_snapshot_id
            .zip(self.memory_state.snapshot.as_deref())?;
        let l = |en, zh| localized(self.language, en, zh);
        let scope = Scope::choose(snapshot, self.memory_state.filter.heap.as_deref());
        let classes = scope.classes(snapshot);
        let binding = DrilldownSnapshot::new(tab, snapshot);
        let enabled = self.java_usage_allowed(&binding);
        let dominator_binding = binding.clone();

        let heap_scope = scope
            .heap()
            .unwrap_or_else(|| l("All HPROF heaps", "全部 HPROF 堆"));
        let mut pane = studio::card(colors)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .child(studio::section_title(l("Top Java classes by shallow size", "Java 堆浅层占用排行"), colors))
                    .child(studio::supporting(heap_scope.to_owned(), colors))
                    .child(
                        toolbar_button("memory-java-usage-dominators", l("Find retained owners", "查找主要持有者"), enabled, false, colors)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.java_usage_allowed(&dominator_binding) { return; }
                                // Do not carry a previous class-search or leak-only filter
                                // into the whole-snapshot dominator tree.
                                this.memory_apply_filter(MemoryFilter::default(), cx);
                                this.memory_set_view_mode(MemoryViewMode::Dominators, cx);
                            })),
                    )
            )
            .child(studio::supporting(
                l(
                    "Ranks published class rows by object bytes, not PSS, retained bytes or leaks. Choose a class, then an instance's GC-root path; source requires verified build evidence.",
                    "按已发布的类行自身字节排序，不等于 PSS、保留大小或泄漏。选类后可查实例的 GC Root 路径；源码需校验构建证据。",
                ),
                colors
            ));
        let top = top_classes(classes);
        if top.is_empty() {
            pane = pane.child(studio::supporting(
                l(
                    "No positive shallow-size rows were published in this heap scope.",
                    "该堆范围没有已发布且大于零的浅层大小记录。",
                ),
                colors,
            ));
        }
        let mut actions = div().w_full().flex().items_center().gap_2().flex_wrap();
        for (rank, stats) in top.into_iter().enumerate() {
            let name = stats.class_name.clone();
            let bound = binding.clone();
            let scoped = scope.clone();
            let title = format!(
                "{}. {} · {} · {} {}",
                rank + 1,
                display_class_name(stats),
                format_bytes(stats.shallow_size),
                format_count(stats.instance_count),
                l("instances", "实例"),
            );
            actions = actions.child(
                toolbar_button(
                    ("memory-java-usage-class", rank),
                    title,
                    enabled,
                    false,
                    colors,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.java_usage_open_class(&bound, &scoped, &name, cx);
                })),
            );
        }
        Some(pane.child(actions))
    }

    pub(super) fn render_java_usage_instance(
        &self,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::component::button::Button> {
        if self.memory_state.instances_loading {
            return None;
        }
        let (tab, snapshot) = self
            .memory_snapshot_id
            .zip(self.memory_state.snapshot.as_deref())?;
        let origin = DrilldownSnapshot::new(tab, snapshot);
        let row = largest_page_instance(self.memory_state.selected_class_instances())?;
        let id = row.object_id;
        let selection = self.memory_state.selection_generation;
        let label = localized(
            self.language,
            "Largest on this page → GC Root",
            "本页最大对象 → GC Root",
        );
        Some(
            toolbar_button(
                "memory-java-largest-page-instance",
                label,
                self.java_usage_allowed(&origin),
                false,
                colors,
            )
            .tooltip(format!("{label} · {}", format_bytes(row.shallow_size)))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.java_usage_allowed(&origin)
                    && !this.memory_state.instances_loading
                    && this.memory_state.selection_generation == selection
                    && this.drilldown_instance_is_current(&origin, id)
                {
                    this.memory_select_instance(id, cx);
                    this.memory_set_inspector_tab(InspectorTab::References, cx);
                    this.memory_set_nearest_root_only(true, cx);
                }
            })),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(name: &str, shallow_size: u64, retained_size: u64) -> ClassStats {
        ClassStats {
            class_name: name.into(),
            shallow_size,
            retained_size: Some(retained_size),
            ..Default::default()
        }
    }

    // Minimal encoded heap, independent of the engine's fixture builders: an
    // ordinary rooted cache holds two byte arrays. It contains no Activity
    // lifecycle marker or special meaning for a diagnostic engine.
    fn cache_hprof() -> Vec<u8> {
        fn record(out: &mut Vec<u8>, tag: u8, body: &[u8]) {
            out.push(tag);
            out.extend(0u32.to_be_bytes());
            out.extend((body.len() as u32).to_be_bytes());
            out.extend(body);
        }
        let mut out = b"JAVA PROFILE 1.0.3\0".to_vec();
        out.extend(4u32.to_be_bytes());
        out.extend(0u64.to_be_bytes());
        for (id, text) in [
            (10u32, "example/ImageCache"),
            (11, "small"),
            (12, "big"),
            (13, "App"),
        ] {
            let mut body = id.to_be_bytes().to_vec();
            body.extend(text.as_bytes());
            record(&mut out, 1, &body);
        }
        let mut cls = Vec::new();
        cls.extend(1u32.to_be_bytes());
        cls.extend(2u32.to_be_bytes());
        cls.extend(0u32.to_be_bytes());
        cls.extend(10u32.to_be_bytes());
        record(&mut out, 2, &cls);
        let mut heap = vec![0xfe]; // app heap
        heap.extend(1u32.to_be_bytes());
        heap.extend(13u32.to_be_bytes());
        heap.push(0x20); // class dump
        heap.extend(2u32.to_be_bytes());
        heap.extend([0; 4 + 6 * 4]);
        heap.extend(32u32.to_be_bytes());
        heap.extend([0; 4]);
        heap.extend(2u16.to_be_bytes());
        for id in [11u32, 12] {
            heap.extend(id.to_be_bytes());
            heap.push(2);
        }
        heap.push(0xff); // root object (unknown root kind)
        heap.extend(100u32.to_be_bytes());
        heap.push(0x21);
        heap.extend(100u32.to_be_bytes());
        heap.extend(0u32.to_be_bytes());
        heap.extend(2u32.to_be_bytes());
        heap.extend(8u32.to_be_bytes());
        heap.extend(101u32.to_be_bytes());
        heap.extend(102u32.to_be_bytes());
        for (id, size) in [(101u32, 256u32), (102, 65_536)] {
            heap.push(0x23); // primitive array of bytes
            heap.extend(id.to_be_bytes());
            heap.extend(0u32.to_be_bytes());
            heap.extend(size.to_be_bytes());
            heap.push(8);
            heap.resize(heap.len() + size as usize, 0);
        }
        record(&mut out, 0x1c, &heap);
        out
    }

    #[::core::prelude::v1::test]
    #[ignore = "requires the built aps-memory-worker; synthetic cache HPROF, no device"]
    fn cache_bytes_drill_to_observed_holding_field_without_leak_assumption() {
        use aps_contracts::SourceDigest;
        use aps_memory::MemorySession;
        use aps_platform::{CancellationToken, TempWorkspace};
        let worker = std::env::var_os("APS_TEST_MEMORY_WORKER")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../target/debug")
                    .join(if cfg!(target_os = "windows") {
                        "aps-memory-worker.exe"
                    } else {
                        "aps-memory-worker"
                    })
            });
        let temp = TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let path = temp.path().join("cache.hprof");
        std::fs::write(&path, cache_hprof()).unwrap();
        let fingerprint = SourceDigest::hash_file(&path, aps_memory::MAX_INPUT_BYTES)
            .unwrap()
            .to_hex();
        let cancel = CancellationToken::new();
        let mut session = MemorySession::open(&worker, &path, &fingerprint, &cancel).unwrap();
        let snapshot = session.snapshot(&cancel).unwrap();
        let scope = Scope::choose(&snapshot, None);
        assert_eq!(scope.heap(), Some("App"));
        let top = top_classes(scope.classes(&snapshot));
        assert_eq!(top[0].class_name, "byte[]");
        assert!(top[0].shallow_size >= 65_536 + 256);
        let selected = exact_classifier(&scope, top[0]);
        let page = session
            .instances_page(
                &[selected.class_name.unwrap()],
                selected.heap_name.as_deref(),
                0,
                32,
                &cancel,
            )
            .unwrap();
        let instance = largest_page_instance(&page.rows).unwrap();
        assert_eq!(instance.object_id, 102);
        let detail = session
            .detail_page(instance.object_id, 0, 16, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(detail.object_id, 102);
        assert_eq!(detail.reference_chain.first().unwrap().object_id, 100);
        let edge = detail.reference_chain.last().unwrap();
        assert_eq!(
            edge.declaring_class_name.as_deref(),
            Some("example.ImageCache")
        );
        assert_eq!(edge.field_name.as_deref(), Some("big"));
        assert_eq!(snapshot.findings.activities.total, 0);
    }

    #[::core::prelude::v1::test]
    fn shallow_rank_does_not_treat_cache_or_retained_size_as_owned_bytes() {
        let classes = [
            class("B", 90, 1_000_000),
            class("Cache", 110, 1),
            class("A", 90, 2),
            class("Small", 1, 2),
            class("Smaller", 1, 2),
            class("Zero", 0, 2),
        ];
        let actual = top_classes(&classes)
            .into_iter()
            .map(|class| class.class_name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(actual, ["Cache", "A", "B", "Small"]);
    }

    #[::core::prelude::v1::test]
    fn preserves_selected_heap_and_never_falls_back_on_missing_heap_rows() {
        let mut snapshot = MemorySnapshot {
            classes: vec![class("Zygote", 500, 2)],
            ..Default::default()
        };
        snapshot
            .per_heap_classes
            .insert("App".into(), vec![class("Cache", 120, 2)]);
        let scope = Scope::choose(&snapshot, None);
        assert_eq!(scope.heap(), Some("App"));
        let action = exact_classifier(&scope, &scope.classes(&snapshot)[0]);
        assert_eq!(action.id, "heap:App/class:Cache");
        assert_eq!(action.heap_name.as_deref(), Some("App"));
        assert!(
            Scope::choose(&snapshot, Some("Unknown"))
                .classes(&snapshot)
                .is_empty()
        );
        snapshot.per_heap_classes.clear();
        assert_eq!(
            Scope::choose(&snapshot, None).classes(&snapshot)[0].class_name,
            "Zygote"
        );
    }

    #[::core::prelude::v1::test]
    fn largest_page_instance_ignores_unknown_sizes() {
        let row = |object_id, shallow_size, shallow_size_known| InstanceRow {
            object_id,
            shallow_size,
            shallow_size_known,
            ..Default::default()
        };
        let rows = [
            row(1, u64::MAX, false),
            row(5, 100, true),
            row(3, 100, true),
        ];
        assert_eq!(largest_page_instance(&rows).unwrap().object_id, 3);
        assert!(largest_page_instance(&rows[..1]).is_none());
    }
}
