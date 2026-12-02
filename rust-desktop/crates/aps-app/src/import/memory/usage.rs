//! Classified PSS identifies where to investigate; specialist evidence remains separate.
use super::{
    ImportWorkspace, MemoryViewMode, advanced::AdvancedMemoryKind, widgets::toolbar_button,
};
use crate::studio::{self, StudioColors};
use aps_memory::diagnosis::{
    DiagnosisComparison, DiagnosisSession, DiagnosisStage, MetricComparison,
    usage::{self, CategoryUsage, MemoryCategory, StageUsage, UsageFinding, UsagePoint},
};
use aps_ui_foundation::Language;
use gpui_kit::{prelude::*, *};

fn local(lang: Language, en: &'static str, zh: &'static str) -> &'static str {
    if lang.resolved() == Language::SimplifiedChinese {
        zh
    } else {
        en
    }
}

pub(super) fn category_label(lang: Language, category: MemoryCategory) -> &'static str {
    let (en, zh) = match category {
        MemoryCategory::JavaHeap => ("Java heap", "Java 堆"),
        MemoryCategory::NativeHeap => ("Native heap", "Native 堆"),
        MemoryCategory::Graphics => ("Graphics", "图形"),
        MemoryCategory::Code => ("Code", "代码"),
        MemoryCategory::Stack => ("Stack", "栈"),
        MemoryCategory::PrivateOther => ("Private other", "其他私有"),
        MemoryCategory::System => ("System", "系统"),
    };
    local(lang, en, zh)
}

fn sorted_usage(run: &DiagnosisSession) -> Vec<CategoryUsage> {
    let mut categories = usage::summarize(run);
    categories.sort_by_key(|row| {
        let priority = match row.finding() {
            Some(UsageFinding::PeakResources) => 0,
            Some(UsageFinding::CooldownAboveBaseline) => 1,
            Some(UsageFinding::PeakCooldownUnverified) => 2,
            None => 3,
        };
        (
            priority,
            std::cmp::Reverse(row.reproduction_peak.map(|p| p.kib)),
        )
    });
    categories
}

fn finding_label(lang: Language, finding: UsageFinding) -> &'static str {
    match finding {
        UsageFinding::PeakResources => local(lang, "Peak resources", "峰值资源"),
        UsageFinding::CooldownAboveBaseline => local(lang, "Elevated cooldown", "冷却仍偏高"),
        UsageFinding::PeakCooldownUnverified => local(lang, "Check cooldown", "待验证冷却"),
    }
}

fn format_point(value: Option<UsagePoint>) -> String {
    value.map_or_else(
        || "—".into(),
        |p| format!("{} KiB @ {:.2}s", p.kib, p.at_ms as f64 / 1000.),
    )
}

fn coverage(stage: StageUsage) -> String {
    format!("{}/{}", stage.observed, stage.attempted)
}

impl ImportWorkspace {
    pub(super) fn render_classified_usage(
        &self,
        run: &DiagnosisSession,
        selected: Option<MemoryCategory>,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = self.language;
        let l = |en, zh| local(lang, en, zh);
        let rows = sorted_usage(run);
        let mut panel = studio::card(colors)
            .child(studio::section_title(l("Scenario memory usage · classified PSS", "场景内存用量 · 分类 PSS"), colors))
            .child(studio::supporting(l(
                "Android App Summary PSS only. Categories with follow-up signals appear first. Short spikes may be missed. PSS is not object bytes, sampled allocation bytes, or GPU residency.",
                "仅使用 Android App Summary PSS，有排查提示的分类排在前面。短时峰值可能漏采；PSS 不是对象大小、采样分配量或 GPU 驻留量。",
            ), colors))
            .child(studio::supporting(l(
                "For sampled allocation rates, analyze a heapprofd trace in Trace system impact below.",
                "如有 heapprofd 分配采样，可在下方「轨迹系统影响」分析并单独查看分配速率。",
            ), colors));
        if rows
            .iter()
            .all(|r| r.baseline.observed + r.reproduce.observed + r.cooldown.observed == 0)
        {
            return panel.child(studio::supporting(l(
                "No classified observations in this session. Older captures and unsupported devices may not report them.",
                "本会话没有分类观测。旧会话或未上报分类的设备不会补零。",
            ), colors));
        }
        let Some(category) = selected.or_else(|| {
            rows.iter()
                .find(|row| {
                    row.reproduce.observed > 0
                        || row.baseline.observed > 0
                        || row.cooldown.observed > 0
                })
                .map(|row| row.category)
        }) else {
            return panel;
        };
        let mut tabs = div().w_full().flex().flex_wrap().gap_2();
        for row in &rows {
            let key = row.category;
            let mut caption = format!(
                "{} · {}",
                category_label(lang, key),
                row.reproduction_peak
                    .map_or_else(|| "—".into(), |p| format!("{} KiB", p.kib))
            );
            if let Some(finding) = row.finding() {
                caption.push_str(" · ");
                caption.push_str(finding_label(lang, finding));
            }
            tabs =
                tabs.child(
                    toolbar_button(
                        ("memory-usage-category", key as usize),
                        caption,
                        true,
                        key == category,
                        colors,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.diagnosis_select_usage_category(key, cx)
                    })),
                );
        }
        panel = panel.child(tabs);
        if let Some(row) = rows.iter().find(|row| row.category == category) {
            panel = panel
                .child(studio::selectable(format!(
                    "{} {}  ·  {} {}  ·  {} {}  ·  {} {}",
                    l("Baseline:", "基线："),
                    format_point(row.baseline_endpoint),
                    l("Observed peak:", "已观测峰值："),
                    format_point(row.reproduction_peak),
                    l("Stable platform:", "稳定平台："),
                    format_point(row.reproduction_platform),
                    l("Cooldown:", "退出冷却："),
                    format_point(row.cooldown_endpoint),
                )))
                .child(studio::supporting(
                    format!(
                        "{} {} / {} / {} · {}",
                        l("Observed/attempted by stage:", "各阶段观测/尝试："),
                        coverage(row.baseline),
                        coverage(row.reproduce),
                        coverage(row.cooldown),
                        if row.reproduce.continuous {
                            l(
                                "Reproduction meets sampling coverage gate",
                                "复现阶段满足采样覆盖门槛",
                            )
                        } else {
                            l(
                                "Reproduction coverage incomplete; peak is descriptive only",
                                "复现覆盖不足，峰值仅作观察",
                            )
                        }
                    ),
                    colors,
                ))
                .child(category_trend(run, row.category, colors));
            if let Some(finding) = row.finding() {
                let message = match finding {
                    UsageFinding::PeakResources if row.category == MemoryCategory::Graphics => l(
                        "Graphics rose during the scene and the cooldown sample returned near or below baseline. Investigate peak resources first (e.g. large bitmaps, surfaces, or buffers); this PSS pattern is not a leak finding.",
                        "图形 PSS 在场景中冲高，冷却样本已回到基线附近或更低。优先排查峰值资源（如大位图、Surface 或缓冲区）；这不是泄漏结论。",
                    ),
                    UsageFinding::PeakResources => l(
                        "The cooldown sample returned near or below baseline. Investigate resources loaded at the observed peak first; this PSS pattern is not a leak finding.",
                        "冷却样本已回到基线附近或更低。优先排查观测峰值时加载的资源；这不是泄漏结论。",
                    ),
                    UsageFinding::CooldownAboveBaseline => l(
                        "Cooldown remains above baseline. Repeat the scene and check cache, allocator behavior, or retained objects before drawing a leak conclusion.",
                        "冷却仍高于基线。请复跑场景并核对缓存、分配器行为或对象保留证据，不凭 PSS 判定泄漏。",
                    ),
                    UsageFinding::PeakCooldownUnverified => l(
                        "A peak was observed, but there is no comparable cooldown sample. Record or repeat cooldown before assessing recovery.",
                        "已观测到峰值，但没有可比较的冷却样本。请记录或复测退出冷却后再判断是否回落。",
                    ),
                };
                panel = panel.child(studio::supporting(message, colors));
            }
        }
        panel.child(self.classified_usage_actions(run, category, colors, cx))
    }

    fn classified_usage_actions(
        &self,
        run: &DiagnosisSession,
        category: MemoryCategory,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> Div {
        let l = |en, zh| local(self.language, en, zh);
        let mut row = div().w_full().flex().flex_col().gap_2();
        let mut buttons = div().w_full().flex().flex_wrap().gap_2();
        let ready = !self.busy && !self.export_busy && self.diagnosis_usage_actions_ready();
        let button = |id, title, enable| toolbar_button(id, title, ready && enable, false, colors);
        let boundary = match category {
            MemoryCategory::JavaHeap => {
                let heap = run
                    .heaps
                    .iter()
                    .rfind(|h| h.stage == DiagnosisStage::Reproduce)
                    .or_else(|| run.heaps.last())
                    .cloned();
                if let Some(heap) = heap {
                    let stage = match heap.stage {
                        DiagnosisStage::Baseline => l("baseline", "基线"),
                        DiagnosisStage::Reproduce => l("reproduction", "复现"),
                        DiagnosisStage::Cooldown => l("cooldown", "退出冷却"),
                    };
                    buttons = buttons.child(
                        toolbar_button(
                            "memory-usage-java-heap",
                            format!(
                                "{} · {stage} · {}",
                                l("Open heap → Top Java classes", "打开堆 → Java 大户"),
                                &heap.sha256[..12]
                            ),
                            ready,
                            false,
                            colors,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.diagnosis_open_heap(heap.clone(), cx)
                        })),
                    );
                }
                buttons = buttons.child(
                    button(
                        "memory-usage-art",
                        l("Open ART allocations", "打开 ART 分配"),
                        true,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.memory_set_view_mode(MemoryViewMode::SampledArt, cx)
                    })),
                );
                l(
                    "Open a specific archived snapshot for object bytes or review an ART allocation trace. Neither is the process's Java PSS.",
                    "从指定归档堆查看对象用量，或查看 ART 分配轨迹；二者均不等于进程的 Java PSS。",
                )
            }
            MemoryCategory::NativeHeap => {
                buttons = buttons
                    .child(
                        button(
                            "memory-usage-native-view",
                            l("Open Native heap analysis", "打开 Native 堆分析"),
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.memory_set_view_mode(MemoryViewMode::NativeHeap, cx)
                        })),
                    )
                    .child(
                        button(
                            "memory-usage-native-import",
                            l("Import Native heap trace", "导入 Native 堆轨迹"),
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.import_advanced_memory(AdvancedMemoryKind::Native, cx)
                        })),
                    );
                l(
                    "Compare matching process and scenario in the trace before attributing bytes. Native allocation samples do not cover all Native PSS.",
                    "先在轨迹中核对进程和场景，再按栈分析；Native 分配采样不覆盖全部 Native PSS。",
                )
            }
            MemoryCategory::Graphics => {
                buttons = buttons
                    .child(
                        button(
                            "memory-usage-bitmap-view",
                            l("Open Bitmap evidence", "打开 Bitmap 证据"),
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.memory_set_view_mode(MemoryViewMode::BitmapDump, cx)
                        })),
                    )
                    .child(
                        button(
                            "memory-usage-graphics-trace",
                            l("Import SurfaceFlinger evidence", "导入 SurfaceFlinger 证据"),
                            !self.diagnosis_impact_busy(),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.import_memory_impact(cx))),
                    );
                l(
                    "Compare Bitmap sizes or inspect SurfaceFlinger observations in Trace system impact below. Check the owner and trace window separately. No app source or GPU byte ownership is inferred.",
                    "查看 Bitmap 大小，或到下方「轨迹系统影响」看 SurfaceFlinger；另行核对所有者和轨迹时间窗。不推断业务源码或 GPU 字节归属。",
                )
            }
            _ => l(
                "These rows are Android's reported categories. Use the retained raw meminfo/trace for context; no automatic source attribution.",
                "这些是 Android 上报的分类。请结合原始 meminfo 或轨迹核对，本页不自动归因到源码。",
            ),
        };
        row = row
            .child(buttons)
            .child(studio::supporting(boundary, colors));
        row
    }
}

fn category_trend(
    run: &DiagnosisSession,
    category: MemoryCategory,
    colors: &StudioColors,
) -> AnyElement {
    let end = run.last_ms().max(1);
    let samples = run
        .samples
        .iter()
        .map(|sample| {
            let value = run
                .stage_for_interval(sample.start_ms, sample.end_ms)
                .and_then(|_| category.value(&sample.breakdown));
            (sample.end_ms, value)
        })
        .collect::<Vec<_>>();
    let ceiling = samples
        .iter()
        .filter_map(|(_, v)| *v)
        .max()
        .unwrap_or(1)
        .max(1);
    let gap = run.sample_interval_ms.saturating_mul(2);
    let markers = run
        .markers
        .iter()
        .skip(1)
        .map(|marker| marker.at_ms)
        .collect::<Vec<_>>();
    let heap_windows = run
        .heaps
        .iter()
        .map(|heap| (heap.start_ms, heap.end_ms))
        .collect::<Vec<_>>();
    let border = colors.border;
    let accent = colors.accent;
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            window.paint_quad(fill(bounds, border.alpha(0.2)));
            let x = |at: u64| bounds.origin.x + bounds.size.width * (at as f64 / end as f64) as f32;
            let y = |value: u64| {
                bounds.origin.y
                    + bounds.size.height * (1.0 - (value as f64 / ceiling as f64) as f32)
            };
            for at in &markers {
                window.paint_quad(fill(
                    Bounds::new(
                        point(x(*at), bounds.origin.y),
                        size(px(1.), bounds.size.height),
                    ),
                    border,
                ));
            }
            let mut prev: Option<(u64, u64)> = None;
            for &(at, value) in &samples {
                if let Some(value) = value {
                    if let Some((before, height)) = prev
                        && at.saturating_sub(before) <= gap
                        && !markers.iter().any(|mark| before <= *mark && at >= *mark)
                        && !heap_windows
                            .iter()
                            .any(|(start, end)| *start < at && before < *end)
                    {
                        let mut path = PathBuilder::stroke(px(1.));
                        path.move_to(point(x(before), y(height)));
                        path.line_to(point(x(at), y(value)));
                        if let Ok(path) = path.build() {
                            window.paint_path(path, accent);
                        }
                    }
                    window.paint_quad(fill(
                        Bounds::new(
                            point(x(at) - px(1.), y(value) - px(1.)),
                            size(px(2.), px(2.)),
                        ),
                        accent,
                    ));
                    prev = Some((at, value));
                } else {
                    prev = None;
                }
            }
        },
    )
    .h(px(55.))
    .w_full()
    .into_any_element()
}

pub(super) fn render_usage_comparison(
    report: &DiagnosisComparison,
    lang: Language,
    colors: &StudioColors,
) -> Div {
    let l = |en, zh| local(lang, en, zh);
    let mut pane = studio::card(colors)
        .child(studio::section_title(l("Classified PSS · independent repeat runs", "分类 PSS · 独立复测"), colors))
        .child(studio::supporting(l(
            "Within each run subtract baseline first. Compare before → after medians and ranges (KiB). Missing coverage is excluded, not zero. This is not a fix verdict.",
            "先在每轮减去自身基线，再比较优化前 → 优化后的中位数和范围（KiB）。覆盖不足不纳入，不补零；不能据此自动判定优化通过。",
        ), colors));
    let mut included = false;
    for row in &report.usage {
        for (label, metric) in [
            (
                l("Peak − baseline", "峰值 − 基线"),
                &row.peak_minus_baseline,
            ),
            (
                l("Platform − baseline", "平台 − 基线"),
                &row.platform_minus_baseline,
            ),
            (
                l("Cooldown − baseline", "冷却 − 基线"),
                &row.cooldown_minus_baseline,
            ),
        ] {
            if let Some(metric) = metric {
                included = true;
                pane = pane.child(studio::selectable(format!(
                    "{} · {} · {}",
                    category_label(lang, row.category),
                    label,
                    compare_metric(metric, report)
                )));
            }
        }
    }
    if !included {
        pane = pane.child(studio::supporting(
            l(
                "No category has matching eligible samples in both groups.",
                "没有分类在两侧都具备满足条件的样本。",
            ),
            colors,
        ));
    }
    pane
}

fn compare_metric(metric: &MetricComparison, report: &DiagnosisComparison) -> String {
    format!(
        "{:+} [{:+}, {:+}] ({}/{}) → {:+} [{:+}, {:+}] ({}/{}) KiB",
        metric.before_median,
        metric.before_min,
        metric.before_max,
        metric.before_samples,
        report.before_rounds,
        metric.after_median,
        metric.after_min,
        metric.after_max,
        metric.after_samples,
        report.after_rounds
    )
}
