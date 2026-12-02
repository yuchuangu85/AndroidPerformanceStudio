//! Explicit, target-bound subscription to a test application's private status.
use super::capture::transport::{HeapCaptureTarget, live_agent::MemoryAgentPipe};
use super::widgets::toolbar_button;
use super::{ImportWorkspace, MemoryViewMode};
use crate::studio::{self, StudioColors};
use aps_memory::live_agent::{
    LiveAgentObservation, LiveAgentReport, LiveAgentSession, LiveAgentStatus,
};
use aps_platform::{CancellationToken, TempWorkspace};
use aps_ui_foundation::Language;
use gpui_kit::{prelude::*, *};
use std::{
    io::Write,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(6);

#[derive(Default)]
pub(in crate::import) struct LiveAgentUi {
    pub(super) selected: bool,
    active: Option<SubscriptionState>,
    generation: u64,
    latest: Option<LiveAgentObservation>,
    last_target: Option<HeapCaptureTarget>,
    error: Option<String>,
}

struct SubscriptionState {
    id: u64,
    cancel: CancellationToken,
}

impl Drop for SubscriptionState {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl LiveAgentUi {
    pub(super) fn has_report(&self, digest: &str) -> bool {
        self.latest
            .as_ref()
            .and_then(|latest| latest.report.as_ref())
            .is_some_and(|report| report.report.report_sha256 == digest)
    }

    fn owns(&self, id: u64) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.id == id && !active.cancel.is_cancelled())
    }
}

fn label(language: Language, en: &'static str, zh: &'static str) -> &'static str {
    if language.resolved() == Language::SimplifiedChinese {
        zh
    } else {
        en
    }
}

impl ImportWorkspace {
    pub(super) fn select_memory_live_agent(&mut self, cx: &mut Context<Self>) {
        self.memory_set_view_mode(MemoryViewMode::LeakAnalysis, cx);
        self.memory_live_agent.selected = true;
        cx.notify();
    }

    pub(crate) fn stop_memory_live_agent(&mut self, cx: &mut Context<Self>) {
        if self.memory_live_agent.active.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn memory_live_agent_target_changed(&mut self, cx: &mut Context<Self>) {
        if self
            .memory_live_agent
            .last_target
            .as_ref()
            .is_some_and(|previous| self.memory_capture.target() != Some(previous))
        {
            self.stop_memory_live_agent(cx);
            self.memory_live_agent.last_target = None;
            self.memory_live_agent.latest = None;
            self.memory_live_agent.error = Some(
                label(
                    self.language,
                    "Target changed. Connect again explicitly.",
                    "目标已变化，请重新连接。",
                )
                .into(),
            );
            cx.notify();
        }
    }

    fn start_memory_live_agent(&mut self, cx: &mut Context<Self>) {
        if self.memory_state.view_mode != MemoryViewMode::LeakAnalysis
            || !self.memory_live_agent.selected
            || self.busy
            || self.memory_live_agent.active.is_some()
        {
            return;
        }
        let Some(target) = self.memory_capture.target().cloned() else {
            return;
        };
        let state = &mut self.memory_live_agent;
        let Some(id) = state.generation.checked_add(1) else {
            return;
        };
        let cancel = CancellationToken::new();
        state.generation = id;
        state.latest = None;
        state.error = None;
        state.last_target = Some(target.clone());
        state.active = Some(SubscriptionState {
            id,
            cancel: cancel.clone(),
        });
        cx.spawn(async move |this, cx| {
            let connected = cx.background_executor().spawn({
                let cancel = cancel.clone();
                async move {
                    let pipe = MemoryAgentPipe::open(&target, &cancel)?;
                    let session = LiveAgentSession::new(pipe.process()).map_err(|err| err.to_string())?;
                    Ok::<_, String>((pipe, session))
                }
            }).await;
            let mut transport = match connected {
                Ok(transport) => transport,
                Err(error) => {
                    let _ = this.update(cx, |this, cx| this.finish_memory_live_agent(id, error, cx));
                    return;
                }
            };
            let mut last_progress = Instant::now();
            while !cancel.is_cancelled() {
                let begun = Instant::now();
                let (next, result) = cx.background_executor().spawn({
                    let cancel = cancel.clone();
                    async move {
                        let (pipe, mut session) = transport;
                        let result = pipe.poll(&cancel).and_then(|bytes| {
                            session.observe(&bytes).map_err(|err| err.to_string())
                        });
                        ((pipe, session), result)
                    }
                }).await;
                transport = next;
                let accepted = this.update(cx, |this, cx| {
                    if !this.memory_live_agent.owns(id) {
                        return false;
                    }
                    match result {
                        Ok(Some(observation)) => {
                            last_progress = Instant::now();
                            let changed = this.memory_live_agent.latest.as_ref().is_none_or(|old| {
                                old.status != observation.status
                                    || old.retained_count != observation.retained_count
                                    || !match (&old.report, &observation.report) {
                                        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                                        (None, None) => true,
                                        _ => false,
                                    }
                            });
                            this.memory_live_agent.latest = Some(observation);
                            if changed {
                                cx.notify();
                            }
                        }
                        Ok(None) if last_progress.elapsed() < HEARTBEAT_TIMEOUT => {}
                        Ok(None) => {
                            this.finish_memory_live_agent(id, label(
                                this.language,
                                "No fresh Agent heartbeat. Enable the Agent in the test APK and reconnect.",
                                "没有收到新的 Agent 心跳。请在测试 APK 中启用 Agent 后重新连接。",
                            ).into(), cx);
                            return false;
                        }
                        Err(error) => {
                            this.finish_memory_live_agent(id, error, cx);
                            return false;
                        }
                    }
                    true
                }).unwrap_or(false);
                if !accepted {
                    break;
                }
                cx.background_executor()
                    .timer(POLL_INTERVAL.saturating_sub(begun.elapsed()).max(Duration::from_millis(100)))
                    .await;
            }
        }).detach();
        cx.notify();
    }

    fn finish_memory_live_agent(&mut self, id: u64, error: String, cx: &mut Context<Self>) {
        if self.memory_live_agent.owns(id) {
            self.memory_live_agent.active = None;
            self.memory_live_agent.error = Some(error);
            cx.notify();
        }
    }

    fn save_memory_live_agent_report(
        &mut self,
        report: Arc<LiveAgentReport>,
        cx: &mut Context<Self>,
    ) {
        let picker = cx.prompt_for_new_path(
            &std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir()),
            Some("aps-shark-report.json"),
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = picker.await else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { save_report(&path, report.json.as_bytes()) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.memory_state.notice = Some(
                            label(this.language, "Shark report saved.", "Shark 报告已保存。")
                                .to_owned(),
                        )
                    }
                    Err(error) => this.memory_state.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_memory_live_agent(
        &self,
        colors: &StudioColors,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &self.memory_live_agent;
        let target = self.memory_capture.target();
        let l = |en, zh| label(self.language, en, zh);
        let heading = match (&state.active, &state.latest) {
            (Some(_), None) => l("Waiting for a verified heartbeat", "正在等待已校验的心跳"),
            (Some(_), Some(_)) => l("Connected · selected process only", "已连接 · 仅限所选进程"),
            (None, Some(_)) => l(
                "Disconnected · last verified observation",
                "未连接 · 最后一次已校验观测",
            ),
            (None, None) => l("Disconnected", "未连接"),
        };
        let mut pane = studio::card(colors)
            .child(studio::section_title(l("Live LeakCanary Agent", "实时 LeakCanary Agent"), colors))
            .child(studio::supporting(l(
                "Connect to a test APK with the Agent already enabled. APS reads status only; it does not inject, start the app, or request a heap dump.",
                "仅连接已启用 Agent 的测试 APK。APS 只读取状态，不注入、不启动应用，也不请求抓堆。",
            ), colors))
            .child(studio::supporting(heading, colors))
            .child(studio::selectable(target.map_or_else(
                || l("Select an Android device and a running test process first.", "请先选择 Android 设备和运行中的测试进程。").into(),
                |target| format!("{} · {} · PID {} · {}", target.package_name, target.process_name, target.pid, target.serial),
            )))
            .child(div().flex().flex_wrap().gap_2()
                .child(toolbar_button("memory-live-agent-connect", l("Connect", "连接"),
                    target.is_some() && !self.busy && state.active.is_none(), false, colors)
                    .on_click(cx.listener(|this, _, _, cx| this.start_memory_live_agent(cx))))
                .child(toolbar_button("memory-live-agent-stop", l("Disconnect", "断开"),
                    state.active.is_some(), false, colors)
                    .on_click(cx.listener(|this, _, _, cx| this.stop_memory_live_agent(cx))))
            );
        if let Some(error) = &state.error {
            pane = pane.child(studio::selectable(error.clone()));
        }
        if let Some(observation) = &state.latest {
            let status = match observation.status {
                LiveAgentStatus::Watching => l("Watching", "正在观察"),
                LiveAgentStatus::Retained => l("Retained candidates", "发现滞留候选"),
                LiveAgentStatus::Analyzing => l("Heap analysis in progress", "正在分析堆"),
                LiveAgentStatus::Completed => l("Report ready", "报告已就绪"),
                LiveAgentStatus::Failed => l("Producer analysis failed", "测试应用分析失败"),
            };
            let count = observation
                .retained_count
                .map_or_else(|| l("Unknown", "未知").to_owned(), |n| n.to_string());
            pane = pane.child(studio::selectable(format!(
                "{status} · {}: {count}",
                l(
                    "Retained candidates; not confirmed leaks",
                    "滞留候选，非已确认泄漏"
                ),
            )));
            if let Some(report) = &observation.report {
                let display = report.clone();
                let save = report.clone();
                pane = pane
                    .child(studio::selectable(format!(
                        "SHA-256: {}",
                        report.report.report_sha256
                    )))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                toolbar_button(
                                    "memory-live-agent-report",
                                    l("Open frozen report", "打开冻结报告"),
                                    true,
                                    false,
                                    colors,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.install_memory_live_shark_report(&display, cx);
                                    },
                                )),
                            )
                            .child(
                                toolbar_button(
                                    "memory-live-agent-save",
                                    l("Save report JSON", "保存报告 JSON"),
                                    true,
                                    false,
                                    colors,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.save_memory_live_agent_report(save.clone(), cx);
                                    },
                                )),
                            ),
                    );
            }
        }
        pane
    }
}

fn save_report(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let temp = TempWorkspace::create(parent).map_err(|_| "Cannot stage the Shark report.")?;
    let staged = temp.path().join("report.json");
    let mut output =
        std::fs::File::create(&staged).map_err(|_| "Cannot stage the Shark report.")?;
    output
        .write_all(bytes)
        .and_then(|()| output.sync_all())
        .map_err(|_| "Cannot write the Shark report.")?;
    drop(output);
    std::fs::hard_link(staged, path).map_err(|_| {
        "Cannot save the Shark report to a new file; existing files are not overwritten.".into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn dropping_a_subscription_cancels_and_stale_epoch_is_not_owned() {
        let cancel = CancellationToken::new();
        let mut ui = LiveAgentUi {
            active: Some(SubscriptionState {
                id: 4,
                cancel: cancel.clone(),
            }),
            ..Default::default()
        };
        assert!(ui.owns(4));
        assert!(!ui.owns(3));
        ui.active = None;
        assert!(cancel.is_cancelled());
        assert!(!ui.owns(4));
    }

    #[::core::prelude::v1::test]
    fn frozen_report_export_preserves_bytes_and_refuses_to_clobber() {
        let temp = TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let path = temp.path().join("report.json");
        let bytes = b"{\"format\":\"aps-shark-report\"}\n";
        save_report(&path, bytes).unwrap();
        assert!(save_report(&path, b"other").is_err());
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }

    // Read-only host smoke: producer action is performed separately on the
    // dedicated test APK. This does not start, poke or dump the application.
    #[::core::prelude::v1::test]
    #[ignore = "requires an authorized running memory-live-agent fixture"]
    fn authorized_fixture_polls_and_validates_shark_evidence() {
        const PACKAGE: &str = "com.aps.memorylivefixture";
        let target = HeapCaptureTarget {
            serial: std::env::var("APS_TEST_LIVE_SERIAL").unwrap(),
            pid: std::env::var("APS_TEST_LIVE_PID").unwrap().parse().unwrap(),
            package_name: PACKAGE.into(),
            process_name: PACKAGE.into(),
        };
        let expected: u64 = std::env::var("APS_TEST_LIVE_EXPECT_RETAINED")
            .unwrap()
            .parse()
            .unwrap();
        let cancel = CancellationToken::new();
        let pipe = MemoryAgentPipe::open(&target, &cancel).unwrap();
        let mut session = LiveAgentSession::new(pipe.process()).unwrap();
        assert!(
            session
                .observe(&pipe.poll(&cancel).unwrap())
                .unwrap()
                .is_none()
        );
        let started = Instant::now();
        let report = loop {
            assert!(
                started.elapsed() < Duration::from_secs(75),
                "fixture failed to produce a Shark report"
            );
            std::thread::sleep(Duration::from_secs(1));
            if let Some(snapshot) = session.observe(&pipe.poll(&cancel).unwrap()).unwrap() {
                assert_ne!(
                    snapshot.status,
                    LiveAgentStatus::Failed,
                    "fixture analysis failed"
                );
                if let Some(report) = snapshot.report {
                    break report;
                }
            }
        };
        let findings = report
            .report
            .findings
            .iter()
            .filter(|finding| {
                finding.class_name == format!("{PACKAGE}.ScreenActivity")
                    || finding.class_name == format!("{PACKAGE}.LiveAgentSmoke$HeldPayload")
            })
            .count() as u64;
        assert_eq!(findings, expected, "{:?}", report.report.findings);
        if expected > 0 {
            assert!(
                report
                    .report
                    .findings
                    .iter()
                    .any(|finding| !finding.chain.is_empty())
            );
        }
        assert!(!report.report.findings.iter().any(|finding| {
            finding.class_name == format!("{PACKAGE}.LiveAgentSmoke$ReleasedPayload")
        }));
        let parsed = aps_memory::shark::parse_report(report.json.as_bytes()).unwrap();
        assert_eq!(parsed.report_sha256, report.report.report_sha256);
        assert!(parsed.hprof_sha256.is_none());
        cancel.cancel();
        assert!(pipe.poll(&cancel).is_err());
        println!(
            "real Shark report validated: SHA-256 {} · fixture findings {findings}",
            parsed.report_sha256
        );
    }
}
