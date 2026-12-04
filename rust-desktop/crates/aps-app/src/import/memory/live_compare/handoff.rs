//! Navigation into existing investigations. These actions never collect data,
//! attach an old heap to a new live segment, or infer resource ownership.
use super::super::{ImportWorkspace, MemoryViewMode};
use aps_ui_foundation::Language;
use gpui_kit::Context;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::import::memory) enum Followup {
    JavaDiff,
    JavaDominators,
    JavaReferences,
    NativeAllocations,
    NativeCallTree,
    GraphicsBitmap,
    GraphicsLifecycle,
}

impl ImportWorkspace {
    pub(in crate::import::memory) fn memory_live_followup_from_recording(
        &mut self,
        recording_id: &str,
        digest: &str,
        target_index: usize,
        route: Followup,
        cx: &mut Context<Self>,
    ) {
        if !self.diagnosis_matches_live_origin(recording_id, digest, target_index) {
            self.memory_set_view_mode(MemoryViewMode::Diagnosis, cx);
            let message = if self.language.resolved() == Language::SimplifiedChinese {
                "请先冻结本实时记录并启动关联场景诊断，再调查匹配的堆或轨迹。不会使用其他诊断的旧证据。"
            } else {
                "Freeze this live recording and start its linked scenario diagnosis before investigating matching heaps or traces. Evidence from another diagnosis is not used."
            };
            self.memory_diagnosis.error = Some(message.into());
            self.memory_state.notice = Some(message.into());
            cx.notify();
            return;
        }
        self.memory_live_followup(route, cx);
    }

    fn memory_live_followup(&mut self, route: Followup, cx: &mut Context<Self>) {
        let zh = self.language.resolved() == Language::SimplifiedChinese;
        let owned_heap = self.diagnosis_owns_current_snapshot();
        if route == Followup::JavaDiff
            && let Some((before, after)) = self.diagnosis_open_comparison_pair()
        {
            self.memory_set_comparison_pair(before, after, cx);
            self.memory_set_view_mode(MemoryViewMode::Diff, cx);
            return;
        }
        let (view, en, cn) = match route {
            Followup::JavaDiff => (
                MemoryViewMode::Diagnosis,
                "Open this diagnosis's latest verified baseline and cooldown heaps, then compare cooldown minus baseline. Live memory changes are not heap-object differences.",
                "请打开本诊断最新的已验证基线堆与冷却堆，再对比「冷却 − 基线」。实时内存变化不是堆对象差异。",
            ),
            Followup::JavaDominators if owned_heap => (
                MemoryViewMode::Dominators,
                "Inspect dominators in the verified heap belonging to this diagnosis.",
                "在属于本诊断的已验证堆中检查支配关系。",
            ),
            Followup::JavaReferences
                if owned_heap && self.memory_state.selected_object.is_some() =>
            {
                (
                    MemoryViewMode::Classes,
                    "Inspect the selected object's references and nearest GC root in this diagnosis heap; no object has been guessed from the live metric.",
                    "在本诊断堆中检查已选对象的引用与最近 GC Root；不会依据实时指标猜测对象。",
                )
            }
            Followup::JavaDominators | Followup::JavaReferences => (
                MemoryViewMode::Diagnosis,
                "Capture or open a verified heap from this diagnosis and select an object before investigating its dominators or references.",
                "请先采集或打开本诊断的已验证堆并选择对象，再调查支配关系或引用链。",
            ),
            Followup::NativeAllocations => (
                MemoryViewMode::NativeHeap,
                "Import or explicitly record a matching Native trace here. Existing traces are not automatically associated with the live recording.",
                "请在此导入或显式录制匹配的 Native 轨迹。现有轨迹不会自动关联到实时记录。",
            ),
            Followup::NativeCallTree => (
                MemoryViewMode::NativeHeap,
                "Import or explicitly record a matching Native trace, select its process/time range, then choose Call tree. A live PSS row is not allocation-stack evidence.",
                "请导入或显式录制匹配的 Native 轨迹，选择进程与时间窗后打开调用树。实时 PSS 行不是分配调用栈证据。",
            ),
            Followup::GraphicsBitmap => (
                MemoryViewMode::BitmapDump,
                "Import or explicitly capture Bitmap evidence for the selected diagnosis target. Bitmap estimates are not Graphics PSS.",
                "请为选中的诊断目标导入或显式采集 Bitmap 证据。Bitmap 估算不是 Graphics PSS。",
            ),
            Followup::GraphicsLifecycle => (
                MemoryViewMode::Diagnosis,
                "Use this diagnosis's Trace system impact section to import a matching graphics trace and inspect Surface/GraphicBuffer lifecycle evidence. No host-clock interval is converted to trace time.",
                "请在本诊断的轨迹系统影响中导入匹配的图形轨迹，调查 Surface/GraphicBuffer 生命周期证据；不会将宿主时间区间转换为轨迹时间。",
            ),
        };
        self.memory_set_view_mode(view, cx);
        if route == Followup::JavaReferences
            && owned_heap
            && self.memory_state.selected_object.is_some()
        {
            self.memory_state.inspector_tab = super::super::state::InspectorTab::References;
            self.memory_set_nearest_root_only(true, cx);
        }
        self.memory_state.notice = Some(if zh { cn } else { en }.into());
        cx.notify();
    }
}
