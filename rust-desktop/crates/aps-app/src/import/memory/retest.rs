//! Opt-in retest attachments are kept separately from diagnosis and AI receipts.
use super::{ImportWorkspace, diagnosis, widgets::toolbar_button};
use crate::studio::{self, StudioColors};
use aps_contracts::SourceDigest;
use aps_memory::diagnosis::{
    DiagnosisSession, MetricComparison,
    retest::{self, ImageQuality, IssueKind, RetestComparison, RoundEvidence, TraceEvidence},
};
use aps_ui_foundation::Language;
use gpui_kit::{prelude::*, *};
use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
};

const MAX_RECEIPT_BYTES: usize = 64 * 1024;
const VERIFY_COMPARE_BYTES: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Default)]
pub(super) struct RetestUi {
    pub issue: Option<IssueKind>,
    pub comparison: Option<RetestComparison>,
    pub saved: Option<(String, RoundEvidence)>,
    pub busy: bool,
    pub ignored_attachments: usize,
}

impl RetestUi {
    pub fn issue(&self) -> IssueKind {
        self.issue.unwrap_or(IssueKind::Cache)
    }
}

fn local(lang: Language, en: &'static str, zh: &'static str) -> &'static str {
    if lang.resolved() == Language::SimplifiedChinese {
        zh
    } else {
        en
    }
}

fn receipt_path(root: &Path, id: &str) -> Result<PathBuf, String> {
    if id.is_empty()
        || id.len() > 120
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        return Err("Invalid retest session identity".into());
    }
    Ok(root.join(format!("retest-{id}.json")))
}

pub(super) fn load_round(root: &Path, id: &str) -> Result<RoundEvidence, String> {
    let path = receipt_path(root, id)?;
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RoundEvidence::default());
        }
        Ok(meta) if meta.is_file() && meta.len() <= MAX_RECEIPT_BYTES as u64 => (),
        _ => return Err("Cannot read bounded retest receipt".into()),
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .map_err(|error| error.to_string())?
        .take(MAX_RECEIPT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() > MAX_RECEIPT_BYTES {
        return Err("Retest receipt exceeds size limit".into());
    }
    let mut value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|err| err.to_string())?;
    let object = value.as_object_mut().ok_or("Invalid retest receipt")?;
    if object.len() != 3
        || object.get("schema").and_then(|schema| schema.as_str()) != Some("aps-memory-retest-v1")
        || object.get("run").and_then(|run| run.as_str()) != Some(id)
    {
        return Err("Retest receipt identity does not match its run".into());
    }
    let evidence: RoundEvidence =
        serde_json::from_value(object.remove("evidence").ok_or("Missing retest evidence")?)
            .map_err(|err| err.to_string())?;
    evidence.validate()?;
    Ok(evidence)
}

fn save_round(root: &Path, id: &str, evidence: &RoundEvidence) -> Result<(), String> {
    evidence.validate()?;
    let bytes = serde_json::to_vec(&serde_json::json!({
        "schema": "aps-memory-retest-v1",
        "run": id,
        "evidence": evidence,
    }))
    .map_err(|error| error.to_string())?;
    if bytes.len() > MAX_RECEIPT_BYTES {
        return Err("Retest receipt exceeds size limit".into());
    }
    aps_platform::atomic_write(&receipt_path(root, id)?, &bytes).map_err(|error| error.to_string())
}

fn checked_trace(id: &str, trace: &TraceEvidence, budget: &mut u64) -> Result<(), String> {
    let digest = SourceDigest::from_hex(&trace.digest)?;
    let path =
        super::advanced::retest_archive_root(id)?.join(format!("{}.pftrace", digest.to_hex()));
    let meta = std::fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
    if !meta.is_file() || meta.len() > *budget || meta.len() > aps_perfetto::MAX_TRACE_BYTES {
        return Err("Retest trace missing or outside the verification budget".into());
    }
    *budget -= meta.len();
    if digest != SourceDigest::hash_file(&path, meta.len())? {
        return Err("Retest trace bytes changed".into());
    }
    Ok(())
}

pub(super) fn compare_selected(
    root: &Path,
    before: &[String],
    after: &[String],
    issue: IssueKind,
) -> Result<(RetestComparison, usize), String> {
    let mut evidence = BTreeMap::new();
    let mut budget = VERIFY_COMPARE_BYTES;
    let mut unavailable = 0;
    for id in before.iter().chain(after) {
        match load_round(root, id) {
            Ok(round) => {
                evidence.insert(id.clone(), round);
            }
            Err(_) => unavailable += 1,
        }
    }
    // Let the comparison reject every copy of a repeated digest, even if
    // one copy was moved/tampered with or exceeds the rehash budget.
    let mut copies = BTreeMap::new();
    for trace in evidence.values().filter_map(|round| round.trace.as_ref()) {
        *copies.entry(trace.digest.clone()).or_insert(0usize) += 1;
    }
    for (id, round) in &mut evidence {
        if round.trace.as_ref().is_some_and(|trace| {
            copies[&trace.digest] == 1 && checked_trace(id, trace, &mut budget).is_err()
        }) {
            unavailable += 1;
            round.trace = None;
        }
    }
    Ok((
        retest::compare(root, before, after, issue, &evidence)?,
        unavailable,
    ))
}

pub(super) enum ReviewUpdate {
    Quality(Option<ImageQuality>),
    Trace(Option<TraceEvidence>),
}

impl ImportWorkspace {
    pub(super) fn diagnosis_update_retest(
        &mut self,
        run: std::sync::Arc<DiagnosisSession>,
        update: ReviewUpdate,
        cx: &mut Context<Self>,
    ) {
        self.diagnosis_retest_task(run, move || Ok(update), cx);
    }

    pub(super) fn diagnosis_retest_task(
        &mut self,
        run: std::sync::Arc<DiagnosisSession>,
        operation: impl FnOnce() -> Result<ReviewUpdate, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self
            .completed_retest_run()
            .is_none_or(|current| !std::sync::Arc::ptr_eq(&current, &run))
        {
            return;
        }
        self.memory_diagnosis.retest.busy = true;
        self.memory_diagnosis.retest.comparison = None;
        let id = run.id.clone();
        let target = id.clone();
        let task = cx.background_executor().spawn(async move {
            let root = diagnosis::root()?;
            let mut evidence = load_round(&root, &target)?;
            match operation()? {
                ReviewUpdate::Quality(quality) => evidence.image_quality = quality,
                ReviewUpdate::Trace(trace) => evidence.trace = trace,
            }
            save_round(&root, &target, &evidence)?;
            Ok::<_, String>(evidence)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.memory_diagnosis;
                ui.retest.busy = false;
                match result {
                    Ok(evidence) => {
                        ui.retest.saved = Some((id, evidence));
                        ui.error = None;
                    }
                    Err(error) => ui.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_retest_setup(
        &self,
        run: Option<&std::sync::Arc<DiagnosisSession>>,
        ready: bool,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = self.language;
        let l = |en, zh| local(lang, en, zh);
        let ui = &self.memory_diagnosis.retest;
        let mut tabs = div().flex().flex_wrap().gap_2();
        for (index, (issue, title)) in [
            (IssueKind::Cache, l("Large cache", "大缓存")),
            (IssueKind::ImageOrBuffer, l("Image / buffer", "大图／缓冲")),
            (IssueKind::Churn, l("Frequent creation", "频繁创建")),
        ]
        .into_iter()
        .enumerate()
        {
            tabs = tabs.child(
                toolbar_button(
                    ("memory-retest-issue", index),
                    title,
                    ready,
                    ui.issue() == issue,
                    colors,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.memory_diagnosis.retest.issue = Some(issue);
                    this.memory_diagnosis.retest.comparison = None;
                    cx.notify();
                })),
            );
        }
        let help = match ui.issue() {
            IssueKind::Cache => l(
                "Primary: stable classified PSS. Also check frame duration.",
                "主要看稳定平台的分类 PSS，同步核对帧耗时。",
            ),
            IssueKind::ImageOrBuffer => l(
                "Primary: scene peak classified PSS. Check visual quality and frame duration separately.",
                "主要看场景峰值分类 PSS，另行核对画质与帧耗时。",
            ),
            IssueKind::Churn => l(
                "Review sampled allocation rate, process GC, and actual FrameTimeline duration separately.",
                "分别看采样分配速率、进程 GC 和实际 FrameTimeline 帧耗时。",
            ),
        };
        let mut out = div().flex().flex_col().gap_2()
            .child(tabs)
            .child(studio::supporting(help, colors))
            .child(studio::supporting(l(
                "For trace guardrails, attach the matching trace below and save the selected process/window with the same collection profile for each round.",
                "在下方附加本轮轨迹，使用相同采集方案、对应操作时间窗和进程，逐轮保存复测证据。"
            ), colors));
        if let Some(run) = run {
            let saved = ui
                .saved
                .as_ref()
                .filter(|(id, _)| id == &run.id)
                .map(|(_, round)| round);
            if let Some(trace) = saved.and_then(|round| round.trace.as_ref()) {
                out = out.child(studio::supporting(
                    format!(
                        "{} · {} · UPID {} · [{}, {}) ns",
                        l(
                            "Saved trace window (operator aligned)",
                            "已保存轨迹时间窗（人工对齐）"
                        ),
                        trace.protocol,
                        trace.upid,
                        trace.window_start_ns,
                        trace.window_start_ns + trace.window_duration_ns as i64,
                    ),
                    colors,
                ));
                let run = (*run).clone();
                out = out.child(
                    toolbar_button(
                        "memory-retest-remove-window",
                        l("Remove retest window", "移除复测窗口"),
                        ready,
                        false,
                        colors,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.diagnosis_update_retest(run.clone(), ReviewUpdate::Trace(None), cx)
                    })),
                );
            }
            if ui.issue() == IssueKind::ImageOrBuffer {
                out = out.child(studio::supporting(l(
                    "Review the same scene against the agreed visual reference at the same output scale. Mark the result only after checking detail, cropping and artifacts.",
                    "按同一场景、同一输出比例与约定参考画面对照；核查细节、裁切和伪影后再标记。"
                ), colors));
                let mut row = div().flex().flex_wrap().gap_2();
                for (index, (quality, label)) in [
                    (None, l("Not reviewed", "未核对")),
                    (
                        Some(ImageQuality::Acceptable),
                        l("Quality acceptable", "画质符合要求"),
                    ),
                    (
                        Some(ImageQuality::Degraded),
                        l("Quality degraded", "画质退化"),
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    let run = (*run).clone();
                    let active = saved.and_then(|round| round.image_quality) == quality;
                    row = row.child(
                        toolbar_button(
                            ("memory-retest-quality", index),
                            label,
                            ready,
                            active,
                            colors,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.diagnosis_update_retest(
                                run.clone(),
                                ReviewUpdate::Quality(quality),
                                cx,
                            )
                        })),
                    );
                }
                out = out.child(row);
            }
        }
        out
    }
}

pub(super) fn render_comparison(
    report: &RetestComparison,
    rejected: usize,
    lang: Language,
    colors: &StudioColors,
) -> Div {
    let issue = report.issue;
    let l = |en, zh| local(lang, en, zh);
    let mut pane = studio::card(colors)
        .child(studio::section_title(l("Retest by problem type", "按问题类型复测"), colors))
        .child(studio::supporting(l(
            "Optimize only against the selected metric and its guardrails. PSS, heap object size, sampled allocation bytes and GPU estimates are separate; never add or substitute them.",
            "按主指标及副作用证据判断收益。PSS、堆对象大小、采样分配字节和 GPU 估算各自独立，不能相加或互相替代。"
        ), colors));
    let metric = |label: String, value: Option<&MetricComparison>, unit, scale: f64| {
        let display = |value: i128| {
            if scale == 1.0 {
                value.to_string()
            } else {
                format!("{:.3}", value as f64 / scale)
            }
        };
        let text = value.map_or_else(
            || l("Unavailable in one or both groups", "一侧或两侧证据不足").to_owned(),
            |m| {
                format!(
                    "{} [{}, {}] · {}/{} → {} [{}, {}] · {}/{} {unit}",
                    display(m.before_median),
                    display(m.before_min),
                    display(m.before_max),
                    m.before_samples,
                    report.before_rounds,
                    display(m.after_median),
                    display(m.after_min),
                    display(m.after_max),
                    m.after_samples,
                    report.after_rounds,
                )
            },
        );
        studio::selectable(format!("{label} · {text}"))
    };
    if matches!(issue, IssueKind::Cache | IssueKind::ImageOrBuffer) {
        let title = if issue == IssueKind::Cache {
            l("Stable PSS", "稳定平台 PSS")
        } else {
            l("Observed peak PSS", "观测峰值 PSS")
        };
        for row in &report.pss {
            if row.absolute_kib.is_none() {
                continue;
            }
            let name = super::usage::category_label(lang, row.category);
            pane = pane.child(metric(
                format!("{title} · {name}"),
                row.absolute_kib.as_ref(),
                "KiB",
                1.0,
            ));
            if let Some(value) = &row.minus_baseline_kib {
                pane = pane.child(metric(
                    format!("{} · {name}", l("Above own baseline", "减去本轮基线")),
                    Some(value),
                    "KiB",
                    1.0,
                ));
            }
        }
        if report.pss.iter().all(|row| row.absolute_kib.is_none()) {
            pane = pane.child(metric(title.into(), None, "KiB", 1.0));
        }
    }
    if issue == IssueKind::Churn {
        if report.allocations.is_empty() {
            pane = pane.child(metric(
                l("Sampled allocation rate", "采样分配速率").into(),
                None,
                "KiB/s",
                1024.0,
            ));
        }
        for row in &report.allocations {
            pane = pane.child(metric(
                format!(
                    "{} · {}",
                    l("Sampled allocation rate", "采样分配速率"),
                    row.heap
                ),
                row.bytes_per_second.as_ref(),
                "KiB/s",
                1024.0,
            ));
        }
        pane = pane
            .child(metric(
                l("Observed GC events / window", "观测 GC 次数／窗口").into(),
                report.gc_events.as_ref(),
                "",
                1.0,
            ))
            .child(metric(
                l("Union of GC intervals / window", "GC 区间合计／窗口").into(),
                report.gc_duration_ns.as_ref(),
                "ms",
                1e6,
            ))
            .child(studio::supporting(
                l(
                    "GC interval union is not stop-the-world time.",
                    "GC 区间合计不是 Stop-the-world 暂停耗时。",
                ),
                colors,
            ));
    }
    if report.frames.is_empty() {
        pane = pane.child(metric(
            l("Actual frame duration P95", "实际帧耗时 P95").into(),
            None,
            "ms",
            1e6,
        ));
    }
    for row in &report.frames {
        pane = pane
            .child(metric(
                format!(
                    "{} · {}",
                    l("Actual frame duration P95", "实际帧耗时 P95"),
                    row.layer
                ),
                row.p95_duration_ns.as_ref(),
                "ms",
                1e6,
            ))
            .child(metric(
                format!(
                    "{} · {}",
                    l("Observed dropped frames", "观测丢帧"),
                    row.layer
                ),
                row.dropped_per_thousand.as_ref(),
                "‰",
                1.0,
            ));
    }
    let complete = |value: Option<&MetricComparison>| {
        value.is_some_and(|m| {
            m.before_samples == report.before_rounds && m.after_samples == report.after_rounds
        })
    };
    let worsens =
        |value: Option<&MetricComparison>| value.is_some_and(|m| m.after_median > m.before_median);
    if report.frames.iter().any(|row| {
        worsens(row.p95_duration_ns.as_ref()) || worsens(row.dropped_per_thousand.as_ref())
    }) {
        pane = pane.child(studio::supporting(l(
            "Check for regression: the median per-round frame P95 or observed drop rate increased.",
            "需要检查帧退化：逐轮帧 P95 或观测丢帧率的中位数升高。",
        ), colors));
    } else if report.frames.is_empty()
        || report.frames.iter().any(|row| {
            !complete(row.p95_duration_ns.as_ref()) || !complete(row.dropped_per_thousand.as_ref())
        })
    {
        pane = pane.child(studio::supporting(
            l(
                "No-regression frame check remains incomplete.",
                "帧指标无退化检查尚未完成。",
            ),
            colors,
        ));
    }
    pane = pane.child(studio::supporting(l(
        "Read per-run frame P95 ranges and eligible runs; a missing or worse frame result cannot confirm no regression.",
        "核对逐轮帧耗时 P95 的范围与有效轮次；缺少帧证据或出现退化，不能确认帧耗时无退化。"
    ), colors));
    if issue == IssueKind::ImageOrBuffer {
        let q = &report.image_quality;
        pane = pane.child(studio::supporting(
            format!(
                "{} · {}/{}/{} → {}/{}/{}",
                l(
                    "Manual image review (acceptable/degraded/unreviewed)",
                    "人工画质核对（符合／退化／未核对）"
                ),
                q.before.acceptable,
                q.before.degraded,
                q.before.unreviewed,
                q.after.acceptable,
                q.after.degraded,
                q.after.unreviewed,
            ),
            colors,
        ));
        if q.after.degraded > 0 || q.before.degraded > 0 {
            pane = pane.child(studio::supporting(l(
                "Visual degradation was recorded; do not accept the memory change on size alone.",
                "已记录画质退化，不能仅凭内存下降验收。",
            ), colors));
        } else if q.before.unreviewed > 0 || q.after.unreviewed > 0 {
            pane = pane.child(studio::supporting(
                l(
                    "Visual non-regression has not been confirmed for all rounds.",
                    "仍有轮次未核对，不能确认画质无退化。",
                ),
                colors,
            ));
        }
    }
    if rejected > 0 {
        pane = pane.child(studio::supporting(
            format!(
                "{}: {rejected}",
                l(
                    "Attachments unavailable or failed verification",
                    "附件不可用或校验失败"
                )
            ),
            colors,
        ));
    }
    if report.incompatible_trace_settings || report.duplicate_trace_rounds > 0 {
        pane = pane.child(studio::supporting(l(
            "Unequal collection profile/window or repeated trace: affected trace evidence is not comparable.",
            "采集方案、窗口长度不同，或重复使用同一轨迹；受影响的轨迹证据不参与比较。"
        ), colors));
    }
    pane
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn optional_review_receipts_roundtrip_without_mutating_diagnosis() {
        let temp = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let root = temp.path();
        assert_eq!(
            load_round(root, "before").unwrap(),
            RoundEvidence::default()
        );
        let report = RoundEvidence {
            image_quality: Some(ImageQuality::Degraded),
            trace: None,
        };
        save_round(root, "before", &report).unwrap();
        assert_eq!(load_round(root, "before").unwrap(), report);
        assert!(load_round(root, "../before").is_err());
        assert!(!root.join("run-before.json").exists());

        let old = receipt_path(root, "before").unwrap();
        let new = receipt_path(root, "after").unwrap();
        std::fs::rename(old, new).unwrap();
        assert!(load_round(root, "after").is_err());
    }
}
