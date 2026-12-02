//! SurfaceFlinger observations for the attached Perfetto trace only.
use super::widgets::toolbar_button;
use super::*;
use aps_perfetto::graphics_memory::{
    GraphicsMemoryReport,
    fixture::{FixtureLayerEvidence, GraphicsFixtureOperation, GraphicsFixtureReport},
};
use gpui_kit::component::input::{Input, InputEvent, InputState};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Scope {
    digest: SourceDigest,
    start_ns: i64,
    end_ns: i64,
}

struct GraphicsEvidence {
    resource: GraphicsMemoryReport,
    fixture: Result<GraphicsFixtureReport, String>,
}

#[derive(Default)]
pub(in crate::import) struct GraphicsUi {
    input: Option<(Entity<InputState>, Subscription)>,
    scope: Option<Scope>,
    pending: Option<(Scope, u32)>,
    result: Option<(Scope, u32, Result<GraphicsEvidence, String>)>,
}

fn l(lang: Language, en: &'static str, zh: &'static str) -> &'static str {
    if lang.resolved() == Language::SimplifiedChinese {
        zh
    } else {
        en
    }
}

impl ImportWorkspace {
    pub(super) fn render_graphics_memory(
        &mut self,
        session: Arc<TraceSession>,
        start_ns: i64,
        end_ns: i64,
        window: &mut Window,
        colors: &studio::StudioColors,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = self.language;
        let ui = &mut self.memory_graphics;
        let scope = Scope {
            digest: session.source_digest(),
            start_ns,
            end_ns,
        };
        if ui.scope != Some(scope) {
            ui.scope = Some(scope);
            ui.result = None;
        }
        let (input, _) = ui.input.get_or_insert_with(|| {
            let input = cx.new(|cx| {
                InputState::new(window, cx).placeholder(l(
                    lang,
                    "Android layer owner UID",
                    "Android Layer 所有者 UID",
                ))
            });
            let subscription = cx.subscribe(&input, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            (input, subscription)
        });
        let input = input.clone();
        let owner_uid = input.read(cx).value().trim().parse::<u32>().ok();
        let mut pane = studio::card(colors)
            .child(studio::section_title(
                l(lang, "Surface / GraphicBuffer observations", "Surface / GraphicBuffer 观测"),
                colors,
            ))
            .child(studio::supporting(
                l(lang,
                    "Use the selected trace window and a numeric layer owner UID. A UID may be shared; it is not a PID or a package. Requires SurfaceFlinger layer snapshots and transactions for lifecycle correlation.",
                    "使用所选轨迹时间窗和数字型 Layer 所有者 UID。UID 可能为多个应用共享，不等同于 PID 或包名。生命周期关联需要 SurfaceFlinger Layer 快照和事务。"),
                colors,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .items_center()
                    .child(div().w(px(220.)).child(Input::new(&input)))
                    .child(
                        toolbar_button(
                            "memory-graphics-query",
                            l(lang, "Analyze graphics window", "分析图形时间窗"),
                            ui.pending.is_none() && owner_uid.is_some(),
                            false,
                            colors,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(owner_uid) = owner_uid {
                                this.query_graphics_memory(session.clone(), scope, owner_uid, cx);
                            }
                        })),
                    ),
            );

        if ui.pending.is_some() {
            pane = pane.child(studio::supporting(
                l(lang, "Reading graphics evidence…", "正在读取图形证据…"),
                colors,
            ));
        }
        match &ui.result {
            Some((key, uid, Ok(report))) if *key == scope && Some(*uid) == owner_uid => {
                pane = pane.child(render_report(&report.resource, lang, colors));
                match &report.fixture {
                    Ok(fixture) if !fixture.events.is_empty() || fixture.truncated => {
                        pane = pane.child(render_fixture(fixture, lang, colors));
                    }
                    Ok(_) => {}
                    Err(error) => {
                        pane = pane
                            .child(studio::supporting(
                                l(
                                    lang,
                                    "App graphics events unavailable.",
                                    "业务图形事件不可用。",
                                ),
                                colors,
                            ))
                            .child(studio::selectable(error.clone()));
                    }
                }
            }
            Some((key, uid, Err(error))) if *key == scope && Some(*uid) == owner_uid => {
                pane = pane.child(studio::selectable(error.clone()));
            }
            _ => {}
        }
        pane
    }

    fn query_graphics_memory(
        &mut self,
        session: Arc<TraceSession>,
        scope: Scope,
        owner_uid: u32,
        cx: &mut Context<Self>,
    ) {
        let ui = &mut self.memory_graphics;
        if ui.pending.is_some() || ui.scope != Some(scope) {
            return;
        }
        ui.pending = Some((scope, owner_uid));
        ui.result = None;
        let lang = self.language;
        let task = cx.background_executor().spawn(async move {
            let cancel = CancellationToken::new();
            let (start, end) = if scope.start_ns == 0 && scope.end_ns == 0 {
                session
                    .graphics_memory_bounds(&cancel)
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| {
                        l(
                            lang,
                            "No timestamped graphics evidence.",
                            "没有带时间戳的图形证据。",
                        )
                        .to_owned()
                    })?
            } else {
                (scope.start_ns, scope.end_ns)
            };
            let resource = session
                .graphics_memory(owner_uid, start, end, &cancel)
                .map_err(|error| error.to_string())?;
            let fixture = session
                .graphics_fixture_events(&resource, &cancel)
                .map_err(|error| error.to_string());
            Ok(GraphicsEvidence { resource, fixture })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.memory_graphics;
                if ui.pending == Some((scope, owner_uid)) {
                    ui.pending = None;
                    if ui.scope == Some(scope) {
                        ui.result = Some((scope, owner_uid, result));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

fn render_fixture(
    report: &GraphicsFixtureReport,
    lang: Language,
    colors: &studio::StudioColors,
) -> Div {
    let mut out = div().flex().flex_col().gap_1()
        .child(studio::section_title(l(lang, "App graphics events · test fixture", "业务图形事件 · 测试夹具"), colors))
        .child(studio::supporting(l(lang,
            "Recorded operation sites, not verified source lines. IDs in this trace do not identify texture residency or buffer allocation bytes.",
            "以下是应用记录的操作站点，不是已校验的源码行。轨迹内标识不代表纹理驻留或缓冲分配字节数。"
        ), colors));
    for link in &report.layer_links {
        let detail = match link.evidence {
            FixtureLayerEvidence::Epoch(epoch) => format!("#{epoch}"),
            FixtureLayerEvidence::SnapshotAt(at) => {
                format!("{} · {at} ns", l(lang, "snapshot only", "仅快照"))
            }
        };
        out = out.child(studio::selectable(format!(
            "UPID {} · {} → Layer {} {detail}",
            link.upid, link.token, link.layer_id
        )));
    }
    if report.layer_links.is_empty() {
        out = out.child(studio::supporting(l(lang,
            "No reliable Layer association in this window. Showing the recorded app operations only.",
            "此窗内没有可靠的 Layer 关联，仅显示应用实际记录的操作。"
        ), colors));
    }
    for event in report.events.iter().take(40) {
        use GraphicsFixtureOperation::*;
        let name = match event.operation {
            Decode => l(lang, "Decode image", "解码图片"),
            SurfaceCreate => l(lang, "Create Surface", "创建 Surface"),
            TextureUpload => l(lang, "Upload texture", "上传纹理"),
            SurfaceSubmit => l(lang, "Submit frame", "提交帧"),
            SurfaceDestroy => l(lang, "Destroy Surface", "销毁 Surface"),
        };
        let uid = event
            .uid
            .map_or_else(|| "—".to_owned(), |uid| uid.to_string());
        out = out.child(studio::selectable(format!(
            "{name} · {} · {} · UPID {} · UID {uid} · [{}, {}] ns",
            event.site, event.token, event.upid, event.start_ns, event.end_ns
        )));
    }
    if report.truncated || report.events.len() > 40 {
        out = out.child(studio::supporting(
            l(
                lang,
                "Event preview is bounded. See the source trace for remaining records.",
                "事件预览有上限，其余记录请查看原始轨迹。",
            ),
            colors,
        ));
    }
    out
}

fn render_report(
    report: &GraphicsMemoryReport,
    lang: Language,
    colors: &studio::StudioColors,
) -> Div {
    let yes_no = |flag| {
        if flag {
            l(lang, "yes", "是")
        } else {
            l(lang, "no", "否")
        }
    };
    let c = report.coverage;
    let mut out = div()
        .flex()
        .flex_col()
        .gap_1()
        .child(studio::supporting(
            format!("UID {} · [{}, {}) ns", report.owner_uid, report.start_ns, report.end_ns),
            colors,
        ))
        .child(studio::supporting(
            format!(
                "{}: {} · {}: {} · {}: {} · {}: {} · {}: {}",
                l(lang, "Layer snapshots", "Layer 快照"),
                yes_no(c.layer_snapshots_in_trace),
                l(lang, "Transactions", "事务"),
                yes_no(c.transactions_in_trace),
                l(lang, "Detected loss/errors", "检测到缺失或错误"),
                yes_no(c.detected_loss),
                l(lang, "Event limit reached", "达到事件上限"),
                yes_no(c.event_limit_reached),
                l(lang, "Source ambiguity", "轨迹来源有歧义"),
                yes_no(c.ambiguous_source),
            ),
            colors,
        ))
        .child(studio::supporting(
            format!(
                "{}: {} · {}: {} · {}: {}",
                l(lang, "Unattributed layer epochs", "未归属 Layer 代次"),
                c.unattributed_epochs,
                l(lang, "Recorded buffer submissions", "已记录缓冲提交"),
                report.buffer_submissions.len(),
                l(lang, "Distinct submitted IDs", "提交 ID 去重数"),
                report.distinct_submitted_buffer_ids,
            ),
            colors,
        ))
        .child(studio::supporting(
            l(lang,
                "A missing boundary is not a leak. Submission is not allocation; layer destruction is not buffer release. These observations do not establish memory bytes or source lines.",
                "缺少边界不能判定泄漏。缓冲提交不是分配；Layer 销毁不是缓冲释放。这些观测不代表内存字节数或源码行。"),
            colors,
        ));
    let ts = |ns: Option<i64>| ns.map_or_else(|| "—".into(), |ns| ns.to_string());
    for row in report.layers.iter().take(40) {
        let label = if row.epoch == 0 {
            l(lang, "snapshot only", "仅快照").to_owned()
        } else {
            format!("#{}", row.epoch)
        };
        out = out.child(studio::selectable(format!(
            "Layer {} {label} · {} · {} {} · {} {} · {} [{}…{}] ns",
            row.layer_id,
            row.name,
            l(lang, "created", "创建"),
            ts(row.create_ns),
            l(lang, "destroyed", "销毁"),
            ts(row.destroy_ns),
            l(lang, "snapshot", "快照"),
            row.first_seen_ns,
            row.last_seen_ns,
        )));
    }
    for row in report.buffer_submissions.iter().take(40) {
        let reused = if row.seen_on_other_layer {
            l(
                lang,
                " · also submitted on another layer",
                " · 也在其他 Layer 上提交",
            )
        } else {
            ""
        };
        out = out.child(studio::selectable(format!(
            "GraphicBuffer 0x{:016x} → Layer {} #{} · {} ns{reused}",
            row.buffer_id, row.layer_id, row.layer_epoch, row.submitted_ns,
        )));
    }
    if report.layers.len() > 40 || report.buffer_submissions.len() > 40 {
        out = out.child(studio::supporting(
            l(
                lang,
                "Preview limited to 40 rows per group.",
                "每组仅预览 40 条记录。",
            ),
            colors,
        ));
    }
    out
}
