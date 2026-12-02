//! Local, explicitly selected production evidence. No provider or device access.
use super::ImportWorkspace;
use super::widgets::toolbar_button;
use crate::studio::{self, StudioColors};
use aps_memory::history::{ExitHistory, HistoryData, HistoryReport, PlayHistory, load_history};
use aps_ui_foundation::{Language, TextKey};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{prelude::*, *};
use std::{fs::File, io::Read, path::Path, sync::Arc};

const PAGE: usize = 30;
const MAX_CONTEXT_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Default)]
pub(in crate::import) struct HistoryUi {
    play: Option<Arc<HistoryReport>>,
    exits: Option<Arc<HistoryReport>>,
    context: Option<ContextArtifact>,
    scope: Scope,
    filter: Option<(Entity<InputState>, Subscription)>,
    page: usize,
    busy: bool,
    error: Option<String>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Scope {
    #[default]
    Play,
    Exits,
}

#[derive(Clone, Copy)]
enum Pick {
    Report,
    Context,
}

struct ContextArtifact {
    kind: &'static str,
    digest: String,
    size: u64,
}

enum Imported {
    Report(Arc<HistoryReport>),
    Context(ContextArtifact),
}

fn local(language: Language, en: &'static str, zh: &'static str) -> &'static str {
    if language.resolved() == Language::SimplifiedChinese {
        zh
    } else {
        en
    }
}

impl ImportWorkspace {
    fn pick_memory_history(&mut self, kind: Pick, cx: &mut Context<Self>) {
        let state = &mut self.memory_history;
        if state.busy || matches!(kind, Pick::Context) && state.exits.is_none() {
            return;
        }
        state.busy = true;
        state.error = None;
        let prompt = match kind {
            Pick::Report => local(
                self.language,
                "Open an APS production history JSON",
                "打开 APS 线上历史 JSON",
            ),
            Pick::Context => local(
                self.language,
                "Attach a local log or bugreport as a fingerprint only",
                "选择本地日志或 bugreport，仅记录指纹",
            ),
        };
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            let result = match picker.await {
                Ok(Ok(Some(paths))) if paths.len() == 1 => {
                    let path = paths.into_iter().next().expect("one selected path");
                    Some(
                        cx.background_executor()
                            .spawn(async move {
                                match kind {
                                    Pick::Report => load_history(&path)
                                        .map(|report| Imported::Report(Arc::new(report))),
                                    Pick::Context => context_artifact(&path).map(Imported::Context),
                                }
                            })
                            .await,
                    )
                }
                Ok(Err(_)) => Some(Err("Cannot select the local history file.".into())),
                _ => None,
            };
            let _ = this.update(cx, |this, cx| {
                let state = &mut this.memory_history;
                state.busy = false;
                match result {
                    Some(Ok(Imported::Report(report))) => {
                        let scope = match &report.data {
                            HistoryData::Play(_) => {
                                state.play = Some(report);
                                Scope::Play
                            }
                            HistoryData::Exits(_) => {
                                state.exits = Some(report);
                                state.context = None;
                                Scope::Exits
                            }
                        };
                        state.scope = scope;
                        state.page = 0;
                        // A previous filter must not hide newly imported evidence.
                        state.filter = None;
                    }
                    Some(Ok(Imported::Context(context))) => state.context = Some(context),
                    Some(Err(error)) => state.error = Some(error),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_memory_history(
        &mut self,
        window: &mut Window,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let language = self.language;
        let l = |en, zh| local(language, en, zh);
        let state = &mut self.memory_history;
        let (filter, _) = state.filter.get_or_insert_with(|| {
            let filter = cx.new(|cx| {
                InputState::new(window, cx).placeholder(l(
                    "Filter date, version, model, or exit reason",
                    "筛选日期、版本、机型或退出原因",
                ))
            });
            let subscription = cx.subscribe(&filter, |this, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.memory_history.page = 0;
                    cx.notify();
                }
            });
            (filter, subscription)
        });
        let filter = filter.clone();
        let key = filter.read(cx).value().trim().to_ascii_lowercase();
        let scope = state.scope;
        let mut header = studio::card(colors)
            .child(studio::section_title(language.text(TextKey::MemoryHistoryTitle), colors))
            .child(studio::supporting(l(
                "Import locally. Play trends locate cohorts; app exits are separate observations. Neither is a heap graph or a source location.",
                "仅在本地导入。Play 趋势用于缩小复现范围，应用退出是独立观测；二者都不提供对象图或源码位置。",
            ), colors))
            .child(div().flex().flex_wrap().items_center().gap_2()
                .child(toolbar_button("memory-history-play", l("Play aggregates", "Play 聚合趋势"), true, scope == Scope::Play, colors)
                    .on_click(cx.listener(|this, _, _, cx| this.change_history_scope(Scope::Play, cx))))
                .child(toolbar_button("memory-history-exits", l("App exits", "应用退出记录"), true, scope == Scope::Exits, colors)
                    .on_click(cx.listener(|this, _, _, cx| this.change_history_scope(Scope::Exits, cx))))
                .child(toolbar_button("memory-history-open", l("Import history JSON", "导入历史 JSON"), !state.busy, false, colors)
                    .on_click(cx.listener(|this, _, _, cx| this.pick_memory_history(Pick::Report, cx))))
            );
        if state.busy {
            header = header.child(studio::supporting(
                l("Reading selected file…", "正在读取所选文件…"),
                colors,
            ));
        }
        if let Some(error) = &state.error {
            header = header.child(studio::selectable(error.clone()));
        }
        let mut page = studio::page_fill(colors)
            .id("memory-history-page")
            .child(header);
        let selected = match scope {
            Scope::Play => &state.play,
            Scope::Exits => &state.exits,
        };
        let Some(selected) = selected else {
            return page.child(studio::supporting(match scope {
                Scope::Play => l("Fetch a JSON report with aps memory play-history, then import it here.", "先用 aps memory play-history 获取 JSON，再在此导入。"),
                Scope::Exits => l("Export from your opted-in Android app, then import its exit history JSON.", "从主动接入的 Android 应用导出退出历史 JSON，再在此导入。"),
            }, colors)).into_any_element();
        };
        let (intro, rows) = match &selected.data {
            HistoryData::Play(play) => play_rows(play, language),
            HistoryData::Exits(exits) => exit_rows(exits, language),
        };
        let mut pane = studio::card(colors)
            .child(studio::supporting(intro, colors))
            .child(studio::selectable(format!(
                "SHA-256: {}",
                selected.source_digest
            )));
        if scope == Scope::Exits {
            pane = pane.child(div().flex().flex_wrap().items_center().gap_2()
                .child(toolbar_button("memory-history-context", l("Attach log / bugreport fingerprint", "附加日志 / bugreport 指纹"), !state.busy, false, colors)
                    .on_click(cx.listener(|this, _, _, cx| this.pick_memory_history(Pick::Context, cx))))
                .child(studio::supporting(l("Optional manual context. No contents are displayed, copied, parsed or uploaded; does not establish a match with an exit.", "可选人工旁证。不展示、不复制、不解析或上传正文；也不证明与某次退出匹配。"), colors)));
            if let Some(context) = &state.context {
                pane = pane.child(studio::selectable(format!(
                    "{} · {} bytes · SHA-256: {}",
                    context.kind, context.size, context.digest
                )));
            }
        }
        let matches = rows
            .iter()
            .filter(|row| key.is_empty() || row.to_ascii_lowercase().contains(&key));
        let total = matches.clone().count();
        let index = state.page.min(total.saturating_sub(1) / PAGE);
        let mut body = div()
            .id("memory-history-rows")
            .flex()
            .flex_col()
            .min_h_0()
            .flex_1()
            .gap_2()
            .overflow_y_scroll();
        for row in matches.skip(index * PAGE).take(PAGE) {
            body = body.child(studio::card(colors).child(studio::selectable(row.clone())));
        }
        if total == 0 {
            body = body.child(studio::supporting(
                if rows.is_empty() {
                    l(
                        "No observations were returned. Missing is not zero.",
                        "没有返回观测；缺失不等于零。",
                    )
                } else {
                    l("No rows match the filter.", "没有匹配筛选条件的记录。")
                },
                colors,
            ));
        }
        page = page
            .child(pane)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(300.)).child(Input::new(&filter)))
                    .child(
                        toolbar_button(
                            "memory-history-prev",
                            l("Previous", "上一页"),
                            index > 0,
                            false,
                            colors,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.memory_history.page = index.saturating_sub(1);
                            cx.notify();
                        })),
                    )
                    .child(studio::supporting(
                        format!("{} / {}", index + 1, total.div_ceil(PAGE).max(1)),
                        colors,
                    ))
                    .child(
                        toolbar_button(
                            "memory-history-next",
                            l("Next", "下一页"),
                            (index + 1) * PAGE < total,
                            false,
                            colors,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.memory_history.page = index + 1;
                            cx.notify();
                        })),
                    ),
            )
            .child(body);
        page.into_any_element()
    }

    fn change_history_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if self.memory_history.scope != scope {
            self.memory_history.scope = scope;
            self.memory_history.page = 0;
            self.memory_history.filter = None;
            cx.notify();
        }
    }
}

fn context_artifact(path: &Path) -> Result<ContextArtifact, String> {
    let invalid =
        || "Select a regular .txt/.log or bugreport .zip file (up to 256 MiB).".to_owned();
    let kind = match path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("txt" | "log") => "Log",
        Some("zip") => "ZIP (unparsed)",
        _ => return Err(invalid()),
    };
    let metadata = path.symlink_metadata().map_err(|_| invalid())?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_CONTEXT_BYTES {
        return Err(invalid());
    }
    let file = File::open(path).map_err(|_| invalid())?;
    let opened = file.metadata().map_err(|_| invalid())?;
    if !opened.is_file() || opened.len() != metadata.len() {
        return Err(invalid());
    }
    // Hash and count the same bytes. Never open entries or interpret text.
    let mut input = file.take(MAX_CONTEXT_BYTES + 1);
    let mut digest = aps_contracts::SourceDigestBuilder::default();
    let mut size = 0;
    let mut buffer = [0; 32 * 1024];
    loop {
        let read = input.read(&mut buffer).map_err(|_| invalid())?;
        if read == 0 {
            break;
        }
        size += read as u64;
        digest.update(&buffer[..read]);
    }
    if size != opened.len() {
        return Err(invalid());
    }
    Ok(ContextArtifact {
        kind,
        size,
        digest: digest.finish().to_hex(),
    })
}

fn play_rows(report: &PlayHistory, language: Language) -> (String, Vec<String>) {
    let l = |en, zh| local(language, en, zh);
    let query = &report.query;
    let intro = format!(
        "Google Play · {} · {} · [{}, {}) · America/Los_Angeles · OS_PUBLIC · {}. {} {}",
        query.package,
        query.metric.label(),
        query.start,
        query.end,
        if query.dimensions.is_empty() {
            l("All cohorts in scope", "不按维度细分").into()
        } else {
            query.dimensions.join(", ")
        },
        l(
            "Values are kept as reported by Play.",
            "原样显示 Play 返回的数值，不换算。"
        ),
        l(
            "Daily cohorts only. Do not sum distinct users, mix cohorts, or compare these metrics with local PSS.",
            "按日聚合，不累加去重用户、不混合分组，也不与本地 PSS 直接比较。"
        ),
    );
    let rows = report
        .rows
        .iter()
        .map(|row| {
            let dimensions = query
                .dimensions
                .iter()
                .map(|d| format!("{d}: {}", row.dimensions.get(d).map_or("—", String::as_str)))
                .collect::<Vec<_>>()
                .join(" · ");
            let metrics = query
                .metric
                .metric_names()
                .iter()
                .map(|m| {
                    let v = row.metrics.get(*m).map_or("—", String::as_str);
                    format!("{m}: {v}")
                })
                .collect::<Vec<_>>()
                .join(" · ");
            format!("{} · {dimensions}\n{metrics}", row.date)
        })
        .collect();
    (intro, rows)
}

fn exit_rows(report: &ExitHistory, language: Language) -> (String, Vec<String>) {
    let l = |en, zh| local(language, en, zh);
    let intro = format!(
        "{} · API {} · {} {} · {} · {}/{} · {} {}. {}",
        report.package_name,
        report.android_api,
        l(
            "Exporter version (not the exit build):",
            "导出工具版本（不是退出版本）："
        ),
        report.producer_version_code,
        crate::trace::format_unix_ms(report.exported_at_ms),
        report.records.len(),
        report.requested_records,
        l(
            "System reports low-memory reasons:",
            "系统支持上报低内存退出原因："
        ),
        if report.low_memory_kill_report_supported {
            l("yes", "是")
        } else {
            l("no", "否")
        },
        l(
            "Only system-retained history. PSS/RSS are last samples, not measurements at exit; SIGKILL alone is not LMK.",
            "仅包含系统保留的历史。PSS/RSS 是末次采样，不是退出瞬间的内存；不能仅凭 SIGKILL 判为 LMK。"
        ),
    );
    let number = |value: Option<u64>| value.map_or("—".to_owned(), |n| n.to_string());
    let rows = report.records.iter().map(|row| {
        format!(
            "{} · {} · PID {} · {} ({}) · status {}\n{} {} · {} {} · PSS {} KiB · RSS {} KiB · {} {}",
            crate::trace::format_unix_ms(row.timestamp_ms), row.process_name, row.pid, row.reason_label(), row.reason_code, row.status,
            l("Observed version:", "已记录版本："), number(row.observed_version_code),
            l("Scene:", "场景："), row.scene.as_deref().unwrap_or("—"),
            number(row.pss_kib), number(row.rss_kib),
            l("Retained-candidate count (producer):", "滞留候选计数（应用上报）："), number(row.retained_candidate_count),
        )
    }).collect();
    (intro, rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn projection_keeps_zero_and_missing_distinct_and_does_not_reclassify_sigkill() {
        use aps_memory::history::parse_history;
        let play = parse_history(include_bytes!(
            "../../../../../../tools/memory-history-fixtures/play-lmk.json"
        ))
        .unwrap();
        let exits = parse_history(include_bytes!(
            "../../../../../../tools/memory-history-fixtures/exit-history.json"
        ))
        .unwrap();
        let HistoryData::Play(play) = play.data else {
            panic!("wrong fixture source")
        };
        let HistoryData::Exits(exits) = exits.data else {
            panic!("wrong fixture source")
        };
        let (_, rows) = play_rows(&play, Language::English);
        assert_eq!(rows.len(), 2);
        assert!(rows[1].contains("userPerceivedLmkRate: 0"));
        assert!(rows[1].contains("userPerceivedLmkRate7dUserWeighted: —"));
        assert!(rows.iter().all(|row| !row.starts_with("2026-11-26")));
        let (header, rows) = exit_rows(&exits, Language::English);
        assert!(header.contains("Exporter version (not the exit build): 101"));
        assert!(rows[0].contains("Signaled (2) · status 9"));
        assert!(rows[0].contains("Observed version: 100"));
        assert!(rows[0].contains("PSS — KiB"));
        assert!(rows[1].contains("Observed version: —"));
    }

    #[::core::prelude::v1::test]
    fn context_fingerprint_keeps_only_size_and_digest_and_rejects_other_formats() {
        let temp = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let path = temp.path().join("context.log");
        let bytes = b"private payload only used to compute digest";
        std::fs::write(&path, bytes).unwrap();
        let artifact = context_artifact(&path).unwrap();
        assert_eq!(artifact.kind, "Log");
        assert_eq!(artifact.size, bytes.len() as u64);
        assert_eq!(
            artifact.digest,
            aps_contracts::SourceDigest::hash_reader(&bytes[..], 100)
                .unwrap()
                .to_hex()
        );
        assert!(context_artifact(&temp.path().join("heap.hprof")).is_err());
    }
}
