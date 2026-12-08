//! Desk-A1（#80）：会话实时状态机 —— **message / run / submission / task / inbox 分家**。
//!
//! 旧模型把四件事压成 `streaming: bool` + `done: bool`：一条 `message_end(pi.assistant)`
//! 就置 done、恢复发送、清工具卡并重拉历史；任何 `task_failed` 都能结束当前 turn。
//! onYield / afterRun / 后台任务 / 多 submission 落地后这些假设全部不成立。
//!
//! 本模块是**纯 reducer**：不碰 IO、不碰 GPUI、不读墙钟、不 spawn。输入只有两种：
//! - [`crate::live::SnapshotState`]（`#79` 解析好的权威基线，**整份替换**，不是叠加）；
//! - [`nous_engine::SseEvent`]（增量事件）。
//!
//! 五个维度的归属：
//!
//! | 维度 | 归属 |
//! |---|---|
//! | SSE connection | **不在这里** —— `nous_engine::link` 已是那台纯状态机（app.rs 喂它），不存第二份 |
//! | run / generation phase | [`SessionState::run`]（身份 = `live.run.taskId`，durable） |
//! | 每条 assistant message | [`SessionState::messages`]（onYield 多段各自定稿） |
//! | 每条 submission | [`SessionState::submissions`]（身份 = `submissionId` / `requestId`） |
//! | afterRun / 后台 task | [`SessionState::tasks`]（失败按 taskId 归因，不动前台） |
//! | inbox | [`SessionState::inbox`]（`pi.inbox` 文档原样承接，交互在 Desk-A4） |
//!
//! 三条铁律：
//!
//! 1. **durable id 关联**：消息靠 `entryId`、run 靠 `taskId`、提交靠 `submissionId`，
//!    不用数组下标、到达顺序或正文。
//! 2. **快照是替换基线**：重连 / 权威重拉之后状态等于最新 snapshot（判据：七个 phase
//!    任意一点杀引擎再恢复，Desk 状态等于最新 snapshot）。
//! 3. **迟到事件不改新状态**：`SessionState` 带 round 号，换轮（`Live::reset_round`）
//!    之后旧轮的事件一律丢弃（判据：旧 run 的迟到事件不能改新 run）。

use std::collections::HashMap;

use nous_engine::sse::KindEntry;
use nous_engine::{InboxState, SseEvent, Signal};

use crate::live::SnapshotState;

/// 一次权威重拉之后 UI 要办的事。16ms 合帧只负责把这些**已归账**的变化交给 GPUI，
/// 不在 render 里推业务状态（#80 判据 11）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UiNotices {
    /// 本轮 run 收场了（`run` Some → None，或 `fail_round`）。UI 重拉历史。
    pub run_settled: bool,
    /// 这一轮有过定稿的 assistant 消息（完成音的判据：答过了才响 Done）。
    pub answered: bool,
    /// 前台失败：红条文案（已按 `unanswered` reason 分类，不是同一种红错）。
    pub foreground_error: Option<String>,
    /// 后台任务失败（afterRun / compaction / 后台工具）：只记账，**不动前台**。
    pub background_failures: Vec<(i64, String)>,
    /// Desk-A5（#84）：这一帧里被 abort 撤回的排队输入（`onAbort: withdraw`）。
    /// UI 凭 submissionId 撤掉对应的乐观气泡 —— `keep` 的项不在这张单里，
    /// 留在队列里下一轮被答（历史整份替换，不重复气泡）。
    pub submission_withdrawn: Vec<i64>,
    /// Desk-A10（#89）：这一帧里**新到**的审批 / 等待键（`signals[].arrived` 从
    /// false/不在变成 true）。UI 用它发一次桌面通知；重复快照不再进这张单。
    pub approvals: Vec<ApprovalNotice>,
}

/// 一个新到达的等待键（审批门 / park 唤醒）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalNotice {
    pub task_id: Option<i64>,
    pub signal: String,
    pub key: String,
}

/// 一条 assistant message 的现场。**一条 submission/run 可以有多条**（onYield
/// 的多段回答各自独立定稿，历史不错位）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MessageState {
    /// 收尾时才有的 durable 身份（`message_end` 的 `entryId`）。
    pub entry_id: Option<String>,
    /// contentIndex → 累积文字（块下标不是消息身份，只在消息内部排序用）。
    pub blocks: HashMap<usize, String>,
    /// 定稿没有（`message_end(pi.assistant)` 之后 true）。
    pub finalized: bool,
}

impl MessageState {
    /// 按 contentIndex 升序拼好的正文（与改动前的 `Live::drain` 同序）。
    pub fn text(&self) -> String {
        let mut indexes: Vec<usize> = self.blocks.keys().copied().collect();
        indexes.sort_unstable();
        indexes
            .into_iter()
            .map(|i| self.blocks.get(&i).cloned().unwrap_or_default())
            .collect::<Vec<_>>()
            .join("")
    }
}

/// generation 的相位。证据全部来自快照（prepare / finish / drain 是生成任务内部
/// 的子相位，快照不单独区分，按可得证据落到 Prepare / Streaming / Tools）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GenerationPhase {
    /// 没有 run。
    #[default]
    Idle,
    /// run 刚立，还没见到生成现场（有 run、无 generation）。
    Prepare,
    /// 正在生成一条消息（generation.message 在场或本消息未定稿）。
    Streaming,
    /// 工具轮：有活的工具槽 / 活 `pi.tool` 任务。
    Tools,
    /// `generation.retry`：自动重试的退避现场。
    Retry,
    /// `generation.deferred`：延后轮询（`pollAt` 之前不会有新帧）。
    Deferred,
    /// 回答已落、afterRun 任务还在跑（run 在场 + afterRun 任务活跃 + 无生成现场）。
    AfterRun,
}

/// run 维度的现场。**身份是 `live.run.taskId`**（没有单独的 runId）。
#[derive(Debug, Clone, PartialEq)]
pub struct RunState {
    pub task_id: Option<i64>,
    pub phase: GenerationPhase,
    /// `run.inputs`：已经放进这一轮 run 的 submission id（durable）。
    /// Desk-A10（#89）拿它和乐观气泡对账：`placed` 的用户 entry 已在历史里，
    /// 历史整份替换时不再补一条本地气泡。
    pub inputs: Vec<i64>,
    /// `run.afterRun.tasks`：跑完之后还要跑哪些后台任务。
    pub after_run: Vec<i64>,
    /// `run.yield` 在场 = onYield 已答、run 还活着（续跑不得清掉上一段）。
    pub yielded: bool,
}

/// 一条 submission 的现场。**一条 run 可以有多条**（steer / followUp，Desk-A4）。
#[derive(Debug, Clone, PartialEq)]
pub struct SubmissionState {
    /// durable 身份：快照 `submissions[].id` / 事件的 `submissionId`。
    pub id: Option<i64>,
    /// 幂等锚。
    pub request_id: Option<String>,
    pub status: SubmissionStatus,
}

/// submission 的收场方式。`unanswered` 按 reason 分语义 —— 不全部画成同一种红错。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnansweredReason {
    /// `turn_limit`：到 maxTurns 上限。用户要知道，但这是**上限**不是故障。
    TurnLimit,
    /// `reset`：会话上下文被重置（handoff），这一轮没答完。
    Reset,
    /// `abort`：被中止（含用户按停止）。按预期处理，不出红条。
    ///
    /// Desk-A5（#84）：引擎的归因字面量有三种 —— `user_cancel`（durable 取消
    /// 的正式 reason）、`aborted` / `interrupted`（工具被中断、abort 的另一种
    /// 措辞）。**全是预期停止**，一律不出「模型失败」红条与错误音。
    Abort,
    /// `model_error`：模型 / 生成失败。真故障。
    ModelError,
    /// 引擎没给 reason，或给了我们不认识的。
    Other,
}

impl UnansweredReason {
    /// 按引擎的 reason / detail 字面量分类。**不认识的落 `Other`，不猜**。
    pub fn classify(reason: &str) -> Self {
        let text = reason.to_ascii_lowercase();
        if text.contains("turn_limit") || text.contains("turns") && text.contains("limit") {
            Self::TurnLimit
        } else if text.contains("reset") {
            Self::Reset
        } else if text.contains("abort")
            || text.contains("user_cancel")
            || text.contains("interrupted")
        {
            // `user_cancel`（durable 取消）/ `aborted` / `interrupted`：预期停止。
            Self::Abort
        } else if text.contains("model")
            || text.contains("error")
            || text.contains("provider")
        {
            Self::ModelError
        } else {
            Self::Other
        }
    }

    /// 给用户看的一句话。**每种 reason 一句自己的话**，不是同一条红错换个前缀。
    pub fn human_text(self) -> &'static str {
        match self {
            Self::TurnLimit => "这一轮达到了轮数上限（工具回合用完），可以追问让它接着做",
            Self::Reset => "这一轮因为会话重置没有完成",
            Self::Abort => "这一轮被中止了",
            Self::ModelError => "生成失败，可以重试",
            Self::Other => "没答上来，可以重试",
        }
    }

    /// 出不出红条 / 响不响错误音。`Reset` / `Abort` 是按预期发生的事，不是故障。
    pub fn is_error(self) -> bool {
        !matches!(self, Self::Reset | Self::Abort)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SubmissionStatus {
    /// `queued`：还没进 run。
    Queued,
    /// `placed`：已排进 run。
    Placed,
    /// run 收场且答过了（run Some → None 时由快照结算）。
    Answered,
    /// `unanswered`，带分类后的 reason。
    Unanswered(UnansweredReason),
}

/// 一条活任务（含 afterRun / compaction / 后台工具）。失败归因按 `id` 做。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TaskState {
    pub id: i64,
    pub kind: Option<String>,
    pub background: Option<bool>,
    pub status: Option<String>,
    /// `abortRequested`（durable 取消标记，全库唯一写点在引擎）。
    /// Desk-A5：收尾中的证据 —— 重启 / 重连后从快照恢复同一个停止过程
    /// 靠它；generation 任务带它挂掉 = 预期停止（不出红条）。
    pub abort_requested: bool,
    /// `task_failed` 归因到这条任务时写上（不动前台 submission）。
    pub failed: Option<String>,
}

/// Desk-A5（#84）停止过程的 durable 证据（`SessionState::stop_evidence` 产出）。
///
/// 「run 不在场」必须同时满足「这一轮见过 run」或「手里有发送之后的新快照」才算
/// **离场**；否则只是基线太旧 —— 不许写「已停止」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StopEvidence {
    /// 快照说 `live.run` 在场。
    pub run_live: bool,
    /// 这一轮观测到过 `live.run`。
    pub run_seen: bool,
    /// 这一轮发送之后收到过至少一帧快照（基线是新读的）。
    pub snapshot_after_round: bool,
    /// 有任务带 `abortRequested`（durable 取消已送达）。
    pub abort_requested: bool,
}

impl StopEvidence {
    /// `run` 是真的离场了（不是「还没见过」）。
    pub fn run_left(&self) -> bool {
        !self.run_live && (self.run_seen || self.snapshot_after_round)
    }
}

/// 会话的实时状态。**以 session 为归属**（一份 `Live` 一条会话，切会话换 `Live`）。
#[derive(Debug, Clone, Default)]
pub struct SessionState {
    /// 本轮 round 号。`Live::reset_round` +1；迟于本轮的事件一律丢弃。
    round: u64,
    /// run / generation phase 维度。
    pub run: Option<RunState>,
    /// 每条 assistant message（onYield 多段）。
    pub messages: Vec<MessageState>,
    /// 每条 submission。
    pub submissions: Vec<SubmissionState>,
    /// 活任务（快照替换基线）。
    pub tasks: Vec<TaskState>,
    /// `pi.inbox` 文档的当前值（Desk-A4 消费交互；这里只承接）。
    pub inbox: Option<InboxState>,
    /// 还没消费 / 没过期的等待键（审批 / park 在 Desk-A4 / A5 消费）。
    pub signals: Vec<Signal>,
    /// 当前上下文起点与 reset / compaction 边界。
    pub context: Option<nous_engine::ContextBoundary>,
    /// 压缩观察（Desk-A7 / #86）：进行中 / 失败 / 边界。只观察，不发起不结算。
    compaction: crate::compaction_state::CompactionState,
    /// 最近一次快照的切点（诊断与去重用）。
    pub last_seq: Option<i64>,
    /// 「此刻没有 run、没有正在生成的消息」。看门狗与秒回收场只认这一条。
    ///
    /// 两个来源：快照（`apply_snapshot`，权威）与**事件**（`apply_event` 尾部重算）。
    /// 只认快照是不够的 —— 引擎在一轮之内不再发快照（`坑.md` 245）。
    pub idle_snapshot: bool,
    /// 这一轮动过工具（`tool_execution_start`）。动过就不按事件判「已收场」：
    /// 引擎不发 `tool_execution_end`，工具在跑的那段和「答完了」长得一模一样。
    round_had_tool: bool,
    /// 这一轮有没有收到过**助手侧**的第一手帧（assistant 的 `message_start` /
    /// 正文增量 / `message_end`，或快照里的 `run`）。
    ///
    /// 为什么需要它：2026-12-07 真机 —— 发出去之后引擎先回了**我们这句话的回声**
    /// （`message_start` role=user → `EntryAppended`），状态机在「没有 run、没有未定稿
    /// 消息」上重算 `idle_snapshot`，于是**刚发出去的 2 秒**就被判成「本轮已收场」：
    /// 看门狗打「秒回场景」重拉历史，`streaming` 变假 —— 而引擎那边 run 好好跑着
    /// （`/v1/sessions` 的 `busy: "running"`）。后果是 Ctrl K 不弹投递面板、日志只有
    /// 「没有在生成」，回车也绕过面板直发（引擎那边排成 `queued`）。
    ///
    /// 判收场的证据必须来自**助手侧**：自己那句话的回声只证明「提交受理了」。
    round_seen_assistant: bool,
    /// 这一轮**观测到过** `live.run`（快照里出现过）。`false` + `run` 不在场 =
    /// 基线还没到（订阅那帧是发送**之前**算的），不是「run 离场」——
    /// Desk-A5 修复：不许拿它写「已停止」。
    run_seen: bool,
    /// 这一份状态吃过几帧快照。`stop_evidence` 拿它和「本轮发送时的计数」比：
    /// 大于发送时 = 手里这份基线是**发送之后**读的（老引擎轮内不补快照，
    /// Desk 会主动断流重连换一份），这时「run 不在场」才是真的终态。
    snapshots_applied: u64,
    /// 攒着、等 16ms 合帧取走的 UI 通知。
    notices: UiNotices,
}

impl SessionState {
    pub fn new(round: u64) -> Self {
        Self {
            round,
            run: None,
            messages: Vec::new(),
            submissions: Vec::new(),
            tasks: Vec::new(),
            inbox: None,
            signals: Vec::new(),
            context: None,
            compaction: crate::compaction_state::CompactionState::new(),
            last_seq: None,
            idle_snapshot: false,
            round_had_tool: false,
            round_seen_assistant: false,
            run_seen: false,
            snapshots_applied: 0,
            notices: UiNotices::default(),
        }
    }

    /// 压缩观察的当前视图（Desk-A7 / #86）。UI 只读这一份：
    /// 进行中的三触发器 + 失败原文 + 边界。
    pub fn compaction(&self) -> &crate::compaction_state::CompactionView {
        self.compaction.view()
    }

    /// 历史加载时递一条摘要 entry（Desk-A7 / #86）：快照窗口没覆盖到摘要时
    /// 补清失败用。更新只增不减。
    pub fn observe_compaction_summary(&mut self, entry_id: i64) {
        self.compaction.observe_summary_entry(entry_id);
    }

    /// 这一轮的 round 号（`Live` 拿去和迟到事件比对）。
    pub fn round(&self) -> u64 {
        self.round
    }

    /// 当前上下文起点（Desk-A6 / #85）：`snapshot.context.startEntryId` ——
    /// 新上下文第一条 entry 的 durable id。`None` = 从第一条 entry 起（没 reset /
    /// compaction 过）。UI 拿它画上下文分隔线：历史里 id 等于它的那条就是边界。
    /// **本地不存第二份边界表** —— 重启后从快照恢复的就是同一个切点。
    /// Desk-A6R2（#94）：目录的「起点之前」灰段消费它（`session_nav::build_nav`）。
    pub fn context_start_entry_id(&self) -> Option<i64> {
        self.context.as_ref().and_then(|c| c.start_entry_id)
    }

    /// 现在的上下文边界是不是 reset（`pi.reset`）开的。compaction 的边界
    /// （`pi.compaction`）不算 —— 两者的语义与画法都不同（#85 / #86 分家）。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "Desk-A6 UI 分 reset / compaction 两种边界（demo 定案后消费）")
    )]
    pub fn is_reset_boundary(&self) -> bool {
        self.context
            .as_ref()
            .and_then(|c| c.boundary.as_ref())
            .is_some_and(|b| b.kind.as_deref() == Some("pi.reset"))
    }

    /// 取走攒下的 UI 通知（16ms 合帧取走一次，不重复触发）。
    pub fn take_notices(&mut self) -> UiNotices {
        std::mem::take(&mut self.notices)
    }

    /// 输入区此刻能不能发：**前台生成没结束**。
    ///
    /// afterRun 期间（答已落、后台任务在跑）不算前台生成 —— 输入区回到能发的样子
    /// （旧 Desk 在 `message_end` 就恢复发了，那对 onYield 是错的，对 afterRun 恰好对）。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "app 侧合成 streaming 门 + Desk-A2/A4 查询")
    )]
    pub fn streaming(&self) -> bool {
        match self.run.as_ref() {
            Some(run) => run.phase != GenerationPhase::AfterRun,
            None => false,
        }
    }

    /// 正在生成的消息（未定稿的那条；没有就是 None）。
    #[cfg_attr(not(test), expect(dead_code, reason = "app 侧与 Desk-A2 查询"))]
    pub fn open_message(&self) -> Option<&MessageState> {
        self.messages.iter().rev().find(|m| !m.finalized)
    }

    /// 本轮已定稿的消息正文（onYield 的每一段各一条，顺序 = 到达顺序）。
    #[cfg_attr(not(test), expect(dead_code, reason = "Desk-A2 历史对照查询"))]
    pub fn finalized_texts(&self) -> Vec<String> {
        self.messages
            .iter()
            .filter(|m| m.finalized)
            .map(|m| m.text())
            .collect()
    }

    /// 权威快照整份替换（重连 / 权威重拉的落点）。**不做增量合并**。
    pub fn apply_snapshot(&mut self, snap: &SnapshotState) {
        // 审批通知的基线：**这一帧之前**有没有见过快照（不是这一帧的 seq）。
        let had_baseline = self.last_seq.is_some();
        self.last_seq = snap.envelope.seq;

        // ── 任务 / 等待键 / 上下文 / inbox：整份换掉（快照就是基线）──
        self.tasks = snap
            .tasks
            .iter()
            .map(|task| TaskState {
                id: task.id,
                kind: task.kind.clone(),
                background: task.background,
                status: task.status().map(|s| s.to_string()),
                abort_requested: task.abort_requested.unwrap_or(false),
                failed: None,
            })
            .collect();
        // Desk-A10（#89）：审批 / 等待键**新到达**才通知（重复快照不再响）。
        // 第一次快照只建基线：切进来时本来就挂着的审批不该补响。
        if had_baseline {
            for signal in &snap.signals {
                if !signal.arrived {
                    continue;
                }
                let seen = self
                    .signals
                    .iter()
                    .any(|seen| signal_same(seen, signal) && seen.arrived);
                if !seen {
                    self.notices.approvals.push(ApprovalNotice {
                        task_id: signal.task_id,
                        signal: signal.signal.clone(),
                        key: signal.key.clone(),
                    });
                }
            }
        }
        self.signals = snap.signals.clone();
        self.context = snap.context.clone();
        // Desk-A7（#86）：压缩观察整份归账（快照替换基线；失败清掉只发生在
        // 见过摘要之后 —— 旧帧不能复活已清的失败）。
        self.compaction.apply_snapshot(
            &snap.live.compactions,
            snap.live.compaction_failure.as_ref(),
            snap.context.as_ref(),
            snap.live.context_usage.as_ref(),
            &snap.entries,
        );
        self.inbox = snap
            .documents
            .iter()
            .find(|document| document.kind == nous_engine::inbox::INBOX_KIND)
            .and_then(nous_engine::InboxState::from_document);

        // ── submission：按 durable id upsert（事件先到、快照后到的顺序无关）──
        for entry in &snap.submissions {
            let status = match entry.status.as_deref() {
                Some("placed") => SubmissionStatus::Placed,
                Some("unanswered") => {
                    SubmissionStatus::Unanswered(UnansweredReason::classify(
                        entry
                            .extra
                            .get("reason")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default(),
                    ))
                }
                _ => SubmissionStatus::Queued,
            };
            upsert_submission(
                &mut self.submissions,
                entry.id,
                entry.request_id.clone(),
                status,
            );
        }

        // ── run：身份是 live.run.taskId ──（快照顶层的 `generation` 与
        // `live.generation` 是同一份现场的两半：顶层只带 message，live 那份带
        // attempt / retry / deferred。两边都认，老引擎只给一边。）
        let live = &snap.live;
        let live_generation = live.generation.as_ref();
        let generation_message = snap
            .generation
            .as_ref()
            .and_then(|g| g.message.as_ref())
            .or_else(|| live_generation.and_then(|g| g.message.as_ref()));
        let new_run = live.run.as_ref().map(|run| RunState {
            task_id: run.task_id,
            inputs: run.inputs.iter().filter_map(value_as_i64).collect(),
            after_run: run
                .after_run
                .as_ref()
                .map(|after| after.tasks.clone())
                .unwrap_or_default(),
            yielded: run.yield_.is_some(),
            phase: derive_phase(live, live_generation, generation_message, &self.messages),
        });

        // run Some → None = 本轮收场（判据：run_end 触发权威重拉之后，snapshot
        // 说 run 没了才是终态的真相；一条 message_end 不算）。
        let had_run = self.run.is_some();
        let answered = self
            .messages
            .iter()
            .any(|message| message.finalized);
        let run_ended = had_run && new_run.is_none();
        self.run_seen |= new_run.is_some();
        self.snapshots_applied = self.snapshots_applied.saturating_add(1);
        self.run = new_run;
        if run_ended {
            self.notices.run_settled = true;
            self.notices.answered = answered;
            // 结算：答过的 placed submission 收口成 Answered（unanswered 的不动）。
            for submission in &mut self.submissions {
                if submission.status == SubmissionStatus::Placed {
                    submission.status = SubmissionStatus::Answered;
                }
            }
        }

        // ── 重连续写：快照带着半截消息就以它为准（改动前的救命语义）──
        if let Some(text) = generation_message.and_then(message_text)
            && !text.is_empty()
        {
            match self.messages.last_mut() {
                // 正在生成的那条：整条换掉，接着收增量。
                Some(message) if !message.finalized => {
                    message.blocks.clear();
                    message.blocks.insert(0, text);
                }
                // 没开过消息（订阅前它就开始了）：补一条。
                _ => self.messages.push(MessageState {
                    blocks: HashMap::from([(0, text)]),
                    entry_id: None,
                    finalized: false,
                }),
            }
        }

        // 快照是权威基线：**没到终态的 submission 只可能出现在这份里**。放在 run
        // 结算**之后**：`placed → Answered` 是上面那段做的，先清会把正要结算的那条
        // 也清掉（`submission_按_durable_id_关联` 就是这么炸的）。留在这里的两个用处：
        // 「队列空了」才能判收场，以及别让旧账永久压着界面停在「停止」。
        self.submissions.retain(|submission| {
            !matches!(
                submission.status,
                SubmissionStatus::Queued | SubmissionStatus::Placed
            ) || snap
                .submissions
                .iter()
                .any(|entry| Some(entry.id) == submission.id)
        });

        // ── 「此刻没有正在生成」：run 与 generation.message **都**不在才算 ──
        // sleeping / waiting / park / 长 afterRun 都有 run 在场，不算空闲。
        if live.run.is_some() || generation_message.is_some() {
            self.round_seen_assistant = true;
        }
        // 三条都要缺席才算「此刻没有在生成」：run、半截 generation、**没结算的提交**。
        self.idle_snapshot = live.run.is_none()
            && generation_message.is_none()
            && !self.pending_submission();
    }

    /// 增量事件。`round` 对不上就整条丢弃（旧 run 的迟到事件不改新 run）。
    ///
    /// 返回这一条有没有改状态（噪音事件回 false，`Live` 据此决定 dirty）。
    pub fn apply_event(&mut self, event: &SseEvent, round: u64) -> bool {
        if round != self.round {
            // warn 不 debug：这条一出现就是「帧到了、界面却不动」，用户看到的是
            // 「不回复」。降成 debug 等于把这个 bug 再藏一遍（坑 242）。
            log::warn!(
                "迟到事件（round {round} != 本轮 {}，type={}）：丢弃",
                self.round,
                event.type_name()
            );
            return false;
        }
        let touched = match event {
            SseEvent::MessageStart { message, .. } => {
                if message.as_ref().and_then(|m| m.role.as_deref()) == Some("assistant") {
                    // 新开一段：onYield 的续跑会再发一条 message_start，上一段
                    // **不清**（判据：第一段不被清）。
                    self.messages.push(MessageState::default());
                    self.round_seen_assistant = true;
                    true
                } else {
                    false
                }
            }
            SseEvent::MessageUpdate { changes, .. } => {
                // 正文的第一手事实是 `message_update`，不是 `message_start`：
                // 部署引擎（0.1.52 / build d620bd60）**只发 `role: "user"` 的
                // `message_start`**，assistant 那条一帧都不发（`wire.md` 只说
                // 「user/system 也发」，没保证 assistant 先到）。所以没有可写的
                // 气泡就现开一个 —— 旧写法在这里 `return false`，于是每帧正文都被
                // 丢掉：界面全程没有流式正文，`idle_snapshot` 从第一拍就是 true，
                // 看门狗 2 秒抢跑，回答只能等收场后重拉历史才出现（2026-12-06 真机）。
                if self.messages.last().is_none_or(|m| m.finalized) {
                    self.messages.push(MessageState::default());
                }
                // 正文增量只可能来自助手：这就是「这一轮真的动起来了」的证据。
                self.round_seen_assistant = true;
                let Some(message) = self.messages.last_mut() else {
                    return false;
                };
                for change in changes {
                    match change {
                        nous_engine::Change::TextStart {
                            content_index,
                            block,
                        } => {
                            if let Some(text) = block_text(block) {
                                message.blocks.insert(*content_index, text);
                            }
                        }
                        // 思考块不进气泡（那是思考，不是回答）。
                        nous_engine::Change::ThinkingStart { .. }
                        | nous_engine::Change::ThinkingDelta { .. } => {}
                        nous_engine::Change::ToolcallStart { .. }
                        | nous_engine::Change::ToolcallDelta { .. } => {}
                        nous_engine::Change::TextDelta {
                            content_index,
                            delta,
                        } => {
                            message
                                .blocks
                                .entry(*content_index)
                                .or_default()
                                .push_str(delta);
                        }
                        nous_engine::Change::Block {
                            content_index,
                            block,
                        } => {
                            message
                                .blocks
                                .insert(*content_index, block_text(block).unwrap_or_default());
                        }
                        nous_engine::Change::Message { message: whole } => {
                            if let Some(text) = whole.as_ref().and_then(message_text) {
                                message.blocks.clear();
                                message.blocks.insert(0, text);
                            }
                        }
                        // 未知 change 只可能是正文/思考块增量：真相在 entry 里，
                        // 收尾的 message_end 会到，不重拉。
                        nous_engine::Change::Other { type_name, .. } => {
                            log::debug!("不认识的 change（正文增量）：{type_name}");
                        }
                    }
                }
                true
            }
            SseEvent::MessageEnd { entry, .. } => {
                if entry.as_ref().map(|e| e.kind.as_str()) == Some("pi.assistant") {
                    self.round_seen_assistant = true;
                    let Some(message) = self.messages.last_mut() else {
                        return false;
                    };
                    // 收尾：这条消息定稿，entryId 是它此后的 durable 身份。
                    message.finalized = true;
                    message.entry_id = entry_id_of(entry);
                    true
                } else {
                    false
                }
            }
            SseEvent::Submission {
                record,
                submission_id,
                request_id,
            } => {
                let Some(record) = record.as_ref() else {
                    return false;
                };
                let status = match record.status.as_deref() {
                    Some("placed") => SubmissionStatus::Placed,
                    Some("unanswered") => {
                        // **`reason` 优先**（引擎的归因枚举），`detail` 只是补充说明。
                        // 反过来读会出事：`reason: "model_error"` +
                        // `detail: "abort error: Request aborted"` —— 拿 detail 先分类，
                        // 见到 "abort" 就判成「用户停止」，红条、错误音全都不出，
                        // 界面只剩一条没人回答的问句（2026-12-07 真机，见 坑.md 152）。
                        let why = record
                            .reason
                            .clone()
                            .or_else(|| record.detail.clone())
                            .unwrap_or_default();
                        SubmissionStatus::Unanswered(UnansweredReason::classify(&why))
                    }
                    _ => SubmissionStatus::Queued,
                };
                let id = submission_id.as_ref().and_then(value_as_i64);
                match status {
                    // 收场（红条与否按 reason 分类）：run 的这一轮结算，
                    // composer 要回到能发的样子。
                    SubmissionStatus::Unanswered(reason) => {
                        // Desk-A10（#89）：同一条 submission 的 unanswered 重放
                        // （不同 seq 的重复语义）不再响第二声、不再弹第二次红条。
                        let repeated = id.is_some_and(|id| {
                            self.submissions.iter().any(|submission| {
                                submission.id == Some(id)
                                    && matches!(
                                        submission.status,
                                        SubmissionStatus::Unanswered(_)
                                    )
                            })
                        });
                        if !repeated {
                            self.notices.run_settled = true;
                            self.notices.answered = self
                                .messages
                                .iter()
                                .any(|message| message.finalized);
                            if reason.is_error() {
                                self.notices.foreground_error =
                                    Some(reason.human_text().to_string());
                            } else if matches!(reason, UnansweredReason::Abort)
                                && let Some(id) = id
                            {
                                // 判据 9：预期停止（abort / user_cancel）不出红条；
                                // 但撤回的那条排队输入要记账 —— UI 撤乐观气泡。
                                self.notices.submission_withdrawn.push(id);
                            }
                        }
                        if let Some(id) = id {
                            upsert_submission(
                                &mut self.submissions,
                                id,
                                request_id.clone(),
                                status,
                            );
                        }
                    }
                    _ => {
                        if let Some(id) = id {
                            upsert_submission(
                                &mut self.submissions,
                                id,
                                request_id.clone(),
                                status,
                            );
                        }
                    }
                }
                true
            }
            SseEvent::TaskFailed { message, task_id } => {
                self.attribute_failure(task_id.as_ref(), message.as_deref().unwrap_or("任务挂了"))
            }
            // 别的标签页加的东西：历史会带上（`Live` 的 `pending_history`），
            // 不在这里塞 entry —— 状态机不存第二份历史。
            //
            // Desk-A6R2（#94）：`pi.context-edit` 的 `edits` 也走这一帧，落点在
            // `history::merge` → `history::project_context_edit`（写条目上的引擎投影
            // 字段）。这里**不**记一份排除集合：灰态的真相是每条 entry 的
            // `contextExcluded` / `contextExcludedBy`，重连快照按 id 覆盖掉（`merge`）。
            SseEvent::EntryAppended { .. } => false,
            SseEvent::Snapshot(_) => {
                log::warn!("snapshot 走了 apply_event（应该走 apply_snapshot）");
                false
            }
            SseEvent::ToolExecutionStart { .. } | SseEvent::ToolExecutionUpdate { .. } => {
                // 工具时间线归 Desk-A2（#81）；这里不重复存一份。
                // 但「这一轮动过工具」要记：动过就不按事件收场（见 `idle_snapshot`）。
                self.round_had_tool = true;
                self.round_seen_assistant = true;
                false
            }
            SseEvent::Other { type_name, .. } => {
                // 关键的未知帧在 `Live::ingest_frame` 已经换成 ResyncRequest
                // （权威重拉 → 新 snapshot 整份替换）；到这里的是噪音。
                log::debug!("不认识的事件（忽略）：{type_name}");
                false
            }
        };
        // 「此刻没有正在生成」也要**按事件重算**（`坑.md` 245）：引擎一轮之内不再发
        // 快照，只在 `apply_snapshot` 里算的话 `idle_snapshot` 永远是 false —— 这一轮
        // 只能等读流上限断开重连、拿到新快照才收场（真机：每句都停在「停止」60 秒）。
        //
        // 动过工具的那一轮**不算**：引擎不发 `tool_execution_end`，工具在跑和答完了
        // 长得一样，按事件判就会把工具的中间态当成收场；那种轮次退回快照那条路
        // （反悔点写在 `decisions.md` 2026-12-06）。
        //
        // 还没见过**助手侧**任何一帧的也不算（`round_seen_assistant`）：那时收到的
        // 只可能是我们自己那句话的回声，拿它判「本轮已收场」等于把「提交受理了」
        // 当成「回答完了」—— 看门狗 2 秒后就会把 `streaming` 清掉（2026-12-07 真机：
        // run 好好跑着，Ctrl K 却说「没有在生成」）。真的一帧都不来，还有读流侧的
        // 上限重连拿**新快照**那条路（`Live::reset_round` 的注释）。
        if !self.round_had_tool && self.round_seen_assistant {
            self.idle_snapshot = self.run.is_none()
                && !self.messages.iter().any(|m| !m.finalized)
                && !self.pending_submission();
        }
        touched
    }

    /// 传输层 / 4xx 发件失败等「这一轮根本没起来」：前台错误 + 本轮收场。
    pub fn fail_round(&mut self, message: String) {
        self.notices.foreground_error = Some(message);
        self.notices.run_settled = true;
        self.notices.answered = false;
        self.run = None;
        self.messages.clear();
    }

    /// `task_failed` 的归因（#80 判据 6）：**按 task / owner 关系分**。
    ///
    /// - run 的那个任务（generation task）挂了 → 前台失败，归因到对应输入（红条）；
    /// - 别的任务（afterRun / compaction / 后台工具）挂了 → 只记这条任务，
    ///   **不许 retroactively 把已答的 submission 改成失败**；
    /// - 没有 taskId（老引擎）→ 按前台（改动前的行为，不假装知道是谁挂了）。
    ///
    /// Desk-A11（#90）判据 5：带 `taskId`、既不是 generation 任务、也不在活任务表里的
    /// `task_failed` = **旧 task 的迟到事件**（任务在快照切点前就终态了，#156 的替换基线
    /// 里已经没有它）—— 不许写进新状态（不多一条后台失败账、不动前台）。
    /// 返回这一条有没有改状态（`false` = 整条丢弃）。
    pub fn attribute_failure(&mut self, task_id: Option<&serde_json::Value>, message: &str) -> bool {
        let Some(id) = task_id.and_then(value_as_i64) else {
            self.notices.foreground_error = Some(format!("生成失败：{message}"));
            return true;
        };
        let is_generation = self
            .run
            .as_ref()
            .is_some_and(|run| run.task_id == Some(id));
        if is_generation {
            // Desk-A5：这个任务带 `abortRequested`（durable 取消已送达）——
            // generation 任务挂掉是**预期停止**（用户按了停止），不是模型故障：
            // 结算这一轮、不出红条、不进后台失败账（判据 9）。
            if self
                .tasks
                .iter()
                .any(|task| task.id == id && task.abort_requested)
            {
                self.notices.run_settled = true;
                self.notices.answered = self.messages.iter().any(|m| m.finalized);
                if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
                    task.failed = Some(message.to_string());
                }
                return true;
            }
            // 前台这一轮结算（红条 + composer 恢复发）：旧 Desk 里 task_failed
            // 也是「done」，不能只出红条不收场 —— 否则 composer 永远停在「停止」。
            self.notices.foreground_error = Some(format!("生成失败：{message}"));
            self.notices.run_settled = true;
            self.notices.answered = self.messages.iter().any(|m| m.finalized);
            return true;
        }
        // 我们**手上还有没结算的提交**（刚发出去、还 queued/placed）：这条
        // task_failed 就是前台这一轮的失败，哪怕 run / 任务表里都还没来得及记它。
        // 典型场景：任务从排队到失败不到 1 秒，Desk 一个快照都没拿到 run，于是
        // `is_generation` 判不出来、`tasks` 里也没有它 —— 旧代码把这条当「旧 task
        // 的迟到事件」丢掉，界面就是「发出去了、没反应」（2026-12-07 真机）。
        if self.pending_submission() {
            self.notices.foreground_error = Some(format!("生成失败：{message}"));
            self.notices.run_settled = true;
            self.notices.answered = self.messages.iter().any(|message| message.finalized);
            return true;
        }
        if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
            // Desk-A10（#89）：同一条任务同一个失败重放：只记一次后台账
            // （UI 的通知凭这张单发，多一条就是多响一声）。
            if task.failed.as_deref() == Some(message) {
                return false;
            }
            task.failed = Some(message.to_string());
        } else {
            // Desk-A11（#90）判据 5：活任务表里没有、又不是 generation 任务 ——
            // 旧 task 的迟到事件，整条丢弃（不多后台账、不动前台）。
            log::debug!(
                "task_failed 的 taskId={id} 不在活任务表里（旧 task 的迟到事件）：丢弃"
            );
            return false;
        }
        self.notices.background_failures.push((id, message.to_string()));
        true
    }

    /// 这一轮此刻有没有前台错误（红条）。通知走 `UiNotices`，这条给恢复后查询。
    #[expect(dead_code, reason = "恢复后查询")]
    pub fn foreground_error(&self) -> Option<String> {
        self.notices.foreground_error.clone()
    }

    /// Desk-A5（#84）：停止过程的 durable 证据。`stop_state.rs` 那台纯状态机的唯一
    /// 事实来源：重连 / Desk 重启 / 引擎重启后从快照恢复**同一个**停止过程（判据 6），
    /// 不凭本地布尔宣称成功（判据：Stop 请求发出后杀引擎）。
    ///
    /// `baseline_floor` = 本轮发送时 [`Self::snapshots_applied`] 的读数。它让「run 不在场」
    /// 分得清两种意思：**看见过它离场**（`run_seen`）vs **手里那份基线根本是发送前读的**
    /// （`run_seen == false` 且没有新快照）。后者不是终态证据（Desk-A5 真机：
    /// 订阅快照早于发送，`run` 在整个轮次里从没进过状态，`run_gone` 恒真 → 假「已停止」）。
    pub fn stop_evidence(&self, baseline_floor: u64) -> StopEvidence {
        StopEvidence {
            run_live: self.run.is_some(),
            run_seen: self.run_seen,
            snapshot_after_round: self.snapshots_applied > baseline_floor,
            abort_requested: self.tasks.iter().any(|task| task.abort_requested),
        }
    }

    /// 这一份状态吃过几帧快照（`stop_evidence` 的基线读数来源）。
    pub fn snapshots_applied(&self) -> u64 {
        self.snapshots_applied
    }

    /// 这一轮 run 已经收下的 submission id（`pi.live.run.inputs`）。
    /// Desk-A10（#89）历史对账用：这些用户的真实 entry 已经在历史里，
    /// 整份替换时**不许**再补一条本地乐观气泡。解析不出的 id 不猜。
    pub fn placed_inputs(&self) -> Vec<i64> {
        self.run
            .as_ref()
            .map(|run| run.inputs.clone())
            .unwrap_or_default()
    }

    /// 我们自己刚发出去的那条（收据里带着 `submissionId`，队列位由引擎稍后定）。
    ///
    /// 为什么要客户端自己记一笔：2026-12-07 真机 —— 发送回执 66ms 就回来了，但引擎把这条
    /// 当 `queued` 排着、run 还没起；这中间的那份快照 `live.run` 是空的，`submissions`
    /// 里也还没有它。状态机于是判「本轮已收场」，看门狗 2 秒后清掉 `streaming`，
    /// `Ctrl K` 就只剩一句「没有在生成」。收据是我们**确定知道**的事实，别等快照告诉我们。
    pub fn note_submission(&mut self, id: Option<i64>, request_id: &str) {
        if id.is_none() && request_id.is_empty() {
            return;
        }
        if self.submissions.iter().any(|s| {
            (id.is_some() && s.id == id) || (!request_id.is_empty() && s.request_id.as_deref() == Some(request_id))
        }) {
            return;
        }
        match id {
            Some(id) => upsert_submission(
                &mut self.submissions,
                id,
                Some(request_id.to_string()),
                SubmissionStatus::Queued,
            ),
            // 还没拿到 durable id（老引擎回执里没有）：只按锚记一笔，等快照补 id。
            None => self.submissions.push(SubmissionState {
                id: None,
                request_id: Some(request_id.to_string()),
                status: SubmissionStatus::Queued,
            }),
        }
    }

    /// 有没有一条我们提交的、引擎还没走到终态的 submission（`queued` / `placed`）。
    ///
    /// **这就是「本轮不许判收场」的第三条硬证据**（2026-12-07 真机）：引擎对提交先回
    /// `{"status":"queued"}`，run 是**稍后**才起的；这中间来一份快照，`live.run` 还是
    /// 空的 —— 旧写法把它当「此刻没有生成」，2 秒的「秒回」看门狗立刻判收场，
    /// `streaming` 变假，忙时的 `Ctrl K` 就只剩一句「没有在生成」（引擎那边
    /// `sleep 30` 跑得好好的）。
    fn pending_submission(&self) -> bool {
        self.submissions
            .iter()
            .any(|s| matches!(s.status, SubmissionStatus::Queued | SubmissionStatus::Placed))
    }

    /// 按 durable id 查一条 submission（Desk-A4：不再用单一 `pending` 代表全部）。
    /// 找不到 = 还没见过这条（快照没带、事件没到）—— 返回 `None`，不猜。
    /// Desk-A5（#84）：`inbox_queue` 靠它把 pi.inbox 的项关联到 submission。
    pub fn submission(&self, id: i64) -> Option<&SubmissionState> {
        self.submissions
            .iter()
            .find(|submission| submission.id == Some(id))
    }

    /// 引擎队列序（Desk-A4）：`pi.inbox` 数组顺序解析好、靠 id 关联到 submission。
    ///
    /// 硬规矩 1（`inbox.rs`）：**数组顺序就是队列顺序**，客户端不按 id 重排；
    /// 硬规矩 2：靠 id 关联，不用下标。UI（投递面板的引擎队列页 / 发件箱对照）
    /// 只消费这一份，不拿 `submissions` 自己排。
    /// Desk-A5（#84）消费：范围摘要行的「排队 N 条」、三段归属 g4、台账
    /// SUBMISSIONS 段、聊天区的排队输入面板。
    pub fn inbox_queue(&self) -> Vec<(nous_engine::InboxItem, Option<SubmissionState>)> {
        let Some(inbox) = &self.inbox else {
            return Vec::new();
        };
        inbox
            .items
            .iter()
            .map(|item| {
                let submission = item
                    .submission_id()
                    .and_then(|id| self.submission(id))
                    .cloned();
                (item.clone(), submission)
            })
            .collect()
    }
}

/// run 的相位证据全部来自快照（判据 8：prepare / retry / deferred / tools / finish /
/// drain 都能从 snapshot 与事件恢复，不靠「最后到达的事件就是当前这轮」）。
fn derive_phase(
    live: &nous_engine::Live,
    generation: Option<&nous_engine::sse::LiveGeneration>,
    message: Option<&serde_json::Value>,
    messages: &[MessageState],
) -> GenerationPhase {
    if generation.and_then(|g| g.retry.as_ref()).is_some() {
        return GenerationPhase::Retry;
    }
    if generation.and_then(|g| g.deferred.as_ref()).is_some() {
        return GenerationPhase::Deferred;
    }
    if live.tools.iter().any(|tool| tool.status.as_deref() == Some("running")) {
        return GenerationPhase::Tools;
    }
    let generating = message.is_some() || messages.iter().any(|message| !message.finalized);
    if generating {
        return GenerationPhase::Streaming;
    }
    if live.run.as_ref().is_some_and(|run| {
        run.after_run.as_ref().is_some_and(|after| !after.tasks.is_empty())
    }) {
        return GenerationPhase::AfterRun;
    }
    GenerationPhase::Prepare
}

/// `message_end` 那条 entry 的 durable id（`KindEntry` 把 id 落在 extra 里）。
fn entry_id_of(entry: &Option<KindEntry>) -> Option<String> {
    let entry = entry.as_ref()?;
    let id = entry
        .extra
        .get("id")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    Some(match id {
        serde_json::Value::String(s) => s,
        other => other.to_string(),
    })
}

/// `{type:"text", text:"…"}` 这种块里的正文；不是 text 块返回 None。
fn block_text(block: &Option<serde_json::Value>) -> Option<String> {
    let block = block.as_ref()?;
    if block.get("type").and_then(|t| t.as_str()) != Some("text") {
        return None;
    }
    Some(block.get("text").and_then(|t| t.as_str())?.to_string())
}

/// 整条 assistant message 的正文（`content` 是块数组）。
fn message_text(message: &serde_json::Value) -> Option<String> {
    if message.get("role").and_then(|r| r.as_str()) != Some("assistant") {
        return None;
    }
    let content = message.get("content")?.as_array()?;
    let mut out = String::new();
    for block in content
        .iter()
        .filter(|block| {
            block.get("type").and_then(|t| t.as_str()) == Some("text")
        })
    {
        if let Some(text) = block.get("text").and_then(|t| t.as_str()) {
            out.push_str(text);
        }
    }
    Some(out)
}

/// 两个等待键是不是同一个（任务 + signal 名 + key；身份不用数组下标）。
fn signal_same(left: &Signal, right: &Signal) -> bool {
    left.task_id == right.task_id
        && left.signal == right.signal
        && left.key == right.key
}

/// 事件的 `submissionId` / 快照的 `submissions[].id` 统一成 i64（durable 关联）。
fn value_as_i64(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Number(n) => n.as_i64(),
        // 引擎有的路径把 id 发成字符串：数字字符串也认，其余不猜。
        serde_json::Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn upsert_submission(
    submissions: &mut Vec<SubmissionState>,
    id: i64,
    request_id: Option<String>,
    status: SubmissionStatus,
) {
    if let Some(existing) = submissions.iter_mut().find(|s| s.id == Some(id)) {
        if request_id.is_some() {
            existing.request_id = request_id;
        }
        existing.status = status;
        return;
    }
    submissions.push(SubmissionState {
        id: Some(id),
        request_id,
        status,
    });
}

// 测试名用中文写：读起来就是那句断言。非 snake_case 的告警在这里关掉。
#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use nous_engine::sse::Run;
    use nous_engine::{Change, Envelope, SseEvent};

    /// 最小快照构造器（`#79` 之后九个字段；测试只填关心的那几个）。
    fn snapshot(
        live: Option<nous_engine::Live>,
        tasks: Vec<nous_engine::Task>,
        submissions: Vec<nous_engine::SubmissionEntry>,
        generation: Option<nous_engine::sse::Generation>,
    ) -> SseEvent {
        SseEvent::Snapshot(Box::new(nous_engine::Snapshot {
            live,
            tasks,
            submissions,
            generation,
            ..Default::default()
        }))
    }

    fn assistant_start() -> SseEvent {
        SseEvent::MessageStart {
            message: Some(nous_engine::sse::RoleMessage {
                role: Some("assistant".into()),
            }),
            message_id: None,
        }
    }

    fn text_delta(index: usize, delta: &str) -> SseEvent {
        SseEvent::MessageUpdate {
            message_id: None,
            changes: vec![Change::TextDelta {
                content_index: index,
                delta: delta.into(),
            }],
        }
    }

    /// 2026-12-07 真机（Desk-A4 / #83）：引擎对提交先回 `queued`，run 是**稍后**才起的。
    /// 这中间来的快照 `live.run` 是空的 —— 只看 run 就会把「刚排上队」判成「已经收场」，
    /// 2 秒看门狗随即清掉 `streaming`（用户看到的是「Ctrl K 没反应」）。
    ///
    /// 判据：还有没走到终态的 submission（`queued` / `placed`）时**不算收场**；
    /// 它们从快照里消失（= 终态）之后才恢复。
    #[test]
    fn 提交还在队列里就不算本轮收场() {
        let queued = nous_engine::SubmissionEntry {
            id: 42,
            status: Some("queued".into()),
            request_id: Some("desk-anchor-1".into()),
            ..Default::default()
        };
        let mut state = SessionState::new(1);
        state.apply_snapshot(&snapshot_state_of(snapshot(
            None,
            vec![],
            vec![queued],
            None,
        )));
        assert!(!state.idle_snapshot, "提交还在引擎队列里 = 这一轮还没收场");
        assert!(state.pending_submission());

        // 快照是权威基线：这条 submission 从里面消失 = 已经终态，收场判定恢复。
        state.apply_snapshot(&snapshot_state_of(snapshot(None, vec![], vec![], None)));
        assert!(state.idle_snapshot, "队列空了才允许判收场（秒回场景照旧 2 秒收场）");
        assert!(
            state.submissions.is_empty(),
            "终态的那条要从本地清掉：{:#?}",
            state.submissions
        );
    }

    /// 2026-12-07 真机（Desk-A4 / #83）：发出去之后，引擎先回**我们这句话的回声**
    /// （`message_start` role=user + `EntryAppended`），中间还没有任何助手侧帧 ——
    /// 旧写法在这里立刻把 `idle_snapshot` 判成 true，2 秒的「秒回」看门狗随即打
    /// 「本轮已收场」，`streaming` 变假，Ctrl K 的投递面板再也弹不出来（引擎的
    /// run 其实好好跑着，`/v1/sessions` 里 `busy: "running"`）。
    ///
    /// 判据：自己那句话的回声**不许**当收场证据；助手侧第一帧到了才恢复按事件判。
    #[test]
    fn 自己那句话的回声不判本轮收场() {
        let mut state = SessionState::new(1);
        state.apply_event(
            &SseEvent::MessageStart {
                message: Some(nous_engine::sse::RoleMessage {
                    role: Some("user".into()),
                }),
                message_id: None,
            },
            1,
        );
        state.apply_event(
            &SseEvent::EntryAppended {
                entry: Some(nous_engine::sse::KindEntry {
                    kind: "pi.user".into(),
                    extra: serde_json::from_value(serde_json::json!({"id": 9, "text": "在忙吗"}))
                        .unwrap(),
                }),
            },
            1,
        );
        assert!(
            !state.idle_snapshot,
            "回声不是收场证据：run 可能就在引擎那边跑着"
        );
        assert!(
            !state.round_seen_assistant,
            "助手侧一帧都没来，不该记成「这一轮动过」"
        );

        // 助手动起来之后，收场判定回到老口径。
        state.apply_event(&assistant_start(), 1);
        assert!(!state.idle_snapshot, "刚开的一段没有定稿");
        state.apply_event(&assistant_end("e10"), 1);
        assert!(state.idle_snapshot, "message_end 之后才算收场");
    }

    /// 部署引擎只发 `role: "user"` 的 `message_start`：正文第一帧就必须开口，
    /// 否则这一轮流式正文全丢（2026-12-06 真机，见 `message_update` 那段的注释）。
    #[test]
    fn 没有_assistant_message_start_也能开口() {
        let mut state = SessionState::new(1);
        // 真机帧序：message_start(role=user) → entry_appended → message_update…
        assert!(!state.apply_event(
            &SseEvent::MessageStart {
                message: Some(nous_engine::sse::RoleMessage {
                    role: Some("user".into()),
                }),
                message_id: None,
            },
            1
        ));
        assert!(state.messages.is_empty(), "user 的 message_start 不开助手气泡");
        assert!(
            state.apply_event(&text_delta(0, "你好"), 1),
            "正文第一帧必须收下 —— 丢了就等于这一轮没有流式正文"
        );
        assert_eq!(state.open_message().unwrap().text(), "你好");
        assert!(!state.idle_snapshot, "正在写的这一轮不算收场");
        assert!(state.apply_event(&assistant_end("e9"), 1));
        assert!(state.idle_snapshot, "message_end 之后才算收场");
    }

    /// 坑 245：一轮之内引擎不再发快照，`idle_snapshot` 只在 `apply_snapshot` 里算就
    /// 永远是 false —— 界面只能等读流上限（60 秒）断开重连才收场。纯文本的一轮必须
    /// 在 `message_end` 之后自己认「已收场」。
    #[test]
    fn 纯文本一轮在_message_end_之后算空闲() {
        let mut state = SessionState::new(1);
        assert!(!state.idle_snapshot, "刚换轮：什么都不知道，不算空闲");
        assert!(state.apply_event(&assistant_start(), 1));
        assert!(
            !state.idle_snapshot,
            "正在生成的那条还没定稿：这一轮不算收场"
        );
        assert!(state.apply_event(&text_delta(0, "答"), 1));
        assert!(!state.idle_snapshot);
        assert!(state.apply_event(&assistant_end("e1"), 1));
        assert!(state.idle_snapshot, "定稿之后没有 run、没有未定稿消息 = 收场");
    }

    /// 动过工具的那一轮**不按事件**判收场：引擎不发 `tool_execution_end`，
    /// 工具在跑和「答完了」长得一模一样（错误：把工具中间态当收场）。
    #[test]
    fn 动过工具的一轮不按事件判收场() {
        let mut state = SessionState::new(1);
        state.apply_event(&assistant_start(), 1);
        state.apply_event(&assistant_end("e1"), 1);
        assert!(state.idle_snapshot, "先确认纯文本那条会收场");
        // 换轮之后动一次工具：即使消息定稿，也不认「已收场」。
        let mut state = SessionState::new(2);
        assert!(!state.apply_event(
            &SseEvent::ToolExecutionStart {
                tool_call_id: "t1".into(),
                tool_name: Some("bash".into()),
                parent_call_id: None,
            },
            2
        ));
        state.apply_event(&assistant_start(), 2);
        state.apply_event(&assistant_end("e2"), 2);
        assert!(!state.idle_snapshot, "动过工具：退回快照那条路判收场");
    }

    fn assistant_end(entry_id: &str) -> SseEvent {
        SseEvent::MessageEnd {
            entry: Some(KindEntry {
                kind: "pi.assistant".into(),
                extra: serde_json::from_str(&format!(r#"{{"id":"{entry_id}"}}"#)).unwrap(),
            }),
            message_id: None,
        }
    }

    fn run_of(task_id: i64) -> Option<nous_engine::Live> {
        Some(nous_engine::Live {
            run: Some(Run {
                task_id: Some(task_id),
                ..Default::default()
            }),
            ..Default::default()
        })
    }

    /// Desk-A7（#86）：压缩夹具 —— 进行中的阈值压缩 + overflow 失败记录 +
    /// `pi.compaction` 的 firstKept 边界，三样都归进压缩观察。
    #[test]
    fn 压缩夹具三样都归账() {
        let raw = include_str!("../../../crates/nous-engine/tests/fixtures/agent/compaction.json");
        let mut state = SessionState::new(1);
        state.apply_snapshot(&fixture(raw));
        let compaction = state.compaction();
        assert!(compaction.is_running(), "阈值压缩在跑");
        assert_eq!(compaction.runs[0].trigger, crate::compaction_state::Trigger::Threshold);
        assert_eq!(compaction.runs[0].task_id, Some(80));
        // 边界：`pi.compaction` 的 head 是第一条保留的 entry（10），不是摘要自己。
        assert_eq!(
            compaction
                .boundary
                .as_ref()
                .unwrap()
                .boundary
                .as_ref()
                .unwrap()
                .head,
            serde_json::json!(10)
        );
        // 夹具的 entries 里已有摘要（id=20）→ 失败清掉（见下一条断言）。
        assert_eq!(compaction.last_summary_entry, Some(20));
    }

    /// Desk-A7（#86）：**失败保留**——快照带 `compactionFailure` 而窗口里没有摘要
    /// entry（摘要还没产生 / 不在这个切点窗口里）：失败原样保留。
    #[test]
    fn 失败在摘要产生前原样保留() {
        let mut state = SessionState::new(1);
        let snap = SnapshotState {
            live: nous_engine::Live {
                compactions: vec![nous_engine::sse::Compaction {
                    task_id: Some(90),
                    trigger: Some("threshold".into()),
                    attempt: Some(1),
                    blocking: Some(true),
                    ..Default::default()
                }],
                compaction_failure: Some(nous_engine::sse::CompactionFailure {
                    task_id: Some(90),
                    trigger: Some("threshold".into()),
                    error: Some("context too long".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        state.apply_snapshot(&snap);
        let compaction = state.compaction();
        assert!(compaction.is_running());
        let failure = compaction.failure.as_ref().expect("失败保留到摘要产生");
        assert_eq!(failure.error.as_deref(), Some("context too long"));
        // 阻塞失败的人话：照抄引擎，Desk 不加自己的话。
        assert_eq!(
            compaction.blocking_failure_text().as_deref(),
            Some("阈值压缩失败：context too long")
        );
    }

    /// Desk-A7（#86）：摘要 entry 落地后失败清掉。
    #[test]
    fn 摘要落地后失败清掉() {
        let mut state = SessionState::new(1);
        // 失败在跑、没有摘要。
        let failed = SnapshotState {
            live: nous_engine::Live {
                compaction_failure: Some(nous_engine::sse::CompactionFailure {
                    task_id: Some(81),
                    trigger: Some("overflow".into()),
                    error: Some("context too long".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        state.apply_snapshot(&failed);
        assert!(state.compaction().failure.is_some(), "先有失败");

        // 摘要 entry 落地（快照窗口里有 `pi.compaction` id=20）。
        let summarized = SnapshotState {
            entries: vec![nous_engine::sse::SnapshotEntry {
                id: serde_json::json!(20),
                kind: "pi.compaction".into(),
                model: Vec::new(),
                extra: std::collections::HashMap::new(),
            }],
            ..Default::default()
        };
        state.apply_snapshot(&summarized);
        assert!(state.compaction().failure.is_none(), "摘要产生 → 失败清掉");
        assert_eq!(state.compaction().last_summary_entry, Some(20));

        // 重放的旧帧还带失败：不许复活（旧结果不覆盖新切点）。
        state.apply_snapshot(&failed);
        assert!(state.compaction().failure.is_none(), "旧帧不能复活已清的失败");
    }

    /// 空会话快照 = 此刻没有 run、没有正在生成（idle 判据的起点）。
    #[test]
    fn 空快照说明此刻没有正在生成的东西() {
        let mut state = SessionState::new(1);
        let raw = include_str!("../../../crates/nous-engine/tests/fixtures/agent/multi-message.json");
        state.apply_snapshot(&fixture(raw));
        assert!(state.idle_snapshot);
        assert!(!state.streaming());
        assert!(state.run.is_none());
    }

    /// sleeping / waiting / park / 长 afterRun 都有 run 在场 —— **不是文本超时**
    /// （#80 判据：合法睡一小时 / 等审批不产生「30 秒没有任何输出」）。
    #[test]
    fn run_在场就不算空闲_park_夹具() {
        let raw = include_str!("../../../crates/nous-engine/tests/fixtures/agent/park.json");
        let mut state = SessionState::new(1);
        state.apply_snapshot(&fixture(raw));
        assert!(!state.idle_snapshot, "park 的快照里 run.taskId=70 在场");
        assert!(state.streaming(), "park 期间 run 还活着，前台生成没结束");
        assert_eq!(state.run.as_ref().unwrap().task_id, Some(70));
        assert_eq!(state.tasks.len(), 2);
        assert_eq!(state.signals.len(), 1, "等待键带着走（park 等 ci.done）");
    }

    /// afterRun 夹具：回答已落、后台任务在跑 —— run 在场 + afterRun 任务活跃。
    #[test]
    fn afterRun_夹具回答已落后台任务在跑() {
        let raw = include_str!("../../../crates/nous-engine/tests/fixtures/agent/afterrun.json");
        let mut state = SessionState::new(1);
        state.apply_snapshot(&fixture(raw));
        assert_eq!(state.run.as_ref().unwrap().after_run, vec![701]);
        assert_eq!(state.tasks.len(), 1);
        assert_eq!(state.tasks[0].kind.as_deref(), Some("pi.afterRun"));
        // afterRun 期间输入区回到能发的样子（答已落，前台生成结束）；
        // 但 run 还在，run_settled 不许提前触发。
        assert!(!state.streaming());
        assert!(!state.take_notices().run_settled);
    }

    /// retry-poll-limit 夹具：`generation.retry` / `deferred.pollAt` /
    /// `runFailure.reason=turn_limit` 都能从快照恢复（判据 8）。
    #[test]
    fn retry_deferred_与_turn_limit_能从快照恢复() {
        let raw =
            include_str!("../../../crates/nous-engine/tests/fixtures/agent/retry-poll-limit.json");
        let mut state = SessionState::new(1);
        state.apply_snapshot(&fixture(raw));
        assert_eq!(
            state.run.as_ref().unwrap().phase,
            GenerationPhase::Retry,
            "generation.retry 在场就是重试现场"
        );
        assert!(!state.idle_snapshot, "sleeping 一小时也不是文本超时");
    }

    /// multi-message 夹具的快照面（空会话 + 信封）。
    #[test]
    fn multi_message_夹具能解析() {
        let raw =
            include_str!("../../../crates/nous-engine/tests/fixtures/agent/multi-message.json");
        let mut state = SessionState::new(1);
        state.apply_snapshot(&fixture(raw));
        assert!(state.idle_snapshot);
        assert_eq!(state.last_seq, Some(1));
    }

    /// onYield 至少两段回答：第一段不被清，第二段不提前结束错误对象
    /// （#80 判据：一条 submission/run 中多条 assistant message，各自定稿）。
    #[test]
    fn onYield_两段回答各自定稿_第一段不被清() {
        let mut state = SessionState::new(1);
        state.apply_snapshot(&parse(snapshot(run_of(70), vec![], vec![], None)));

        // 第一段
        state.apply_event(&assistant_start(), 1);
        state.apply_event(&text_delta(0, "第一段"), 1);
        state.apply_event(&assistant_end("e1"), 1);
        // run 还活着（yield 续跑）：不 settle、不出红条。
        assert!(!state.take_notices().run_settled);
        assert_eq!(state.messages.len(), 1);
        assert!(state.messages[0].finalized);
        assert_eq!(state.messages[0].entry_id.as_deref(), Some("e1"));

        // 第二段（新 message_start + 新 entry）
        state.apply_event(&assistant_start(), 1);
        state.apply_event(&text_delta(0, "第二段"), 1);
        state.apply_event(&assistant_end("e2"), 1);
        assert_eq!(state.messages.len(), 2, "第一段还在");
        assert_eq!(state.messages[0].text(), "第一段");
        assert_eq!(state.messages[1].text(), "第二段");
        assert_eq!(
            state.finalized_texts(),
            vec!["第一段".to_string(), "第二段".to_string()]
        );

        // run 收场：一次 settle、一次完成音判据（答过了）。
        state.apply_snapshot(&parse(snapshot(None, vec![], vec![], None)));
        let notices = state.take_notices();
        assert!(notices.run_settled);
        assert!(notices.answered, "答过了才响 Done");
    }

    /// run_end 之后权威重拉来的快照：run Some → None 才 settle。
    /// 一条 message_end **不等于**整轮结束（#80「为什么」）。
    #[test]
    fn message_end_不等于整轮结束() {
        let mut state = SessionState::new(1);
        state.apply_snapshot(&parse(snapshot(run_of(70), vec![], vec![], None)));
        state.apply_event(&assistant_start(), 1);
        state.apply_event(&text_delta(0, "答完了"), 1);
        state.apply_event(&assistant_end("e1"), 1);
        assert!(!state.take_notices().run_settled, "run 还活着不许 settle");

        // 重连拿到的快照说 run 没了（run_end 的真相在快照里）。
        state.apply_snapshot(&parse(snapshot(None, vec![], vec![], None)));
        let notices = state.take_notices();
        assert!(notices.run_settled);
        assert!(notices.answered);
    }

    /// 后台任务失败不改变前台 submission（#80 判据：回答仍在，任务状态独立）。
    #[test]
    fn 后台任务失败不改前台_submission() {
        let mut state = SessionState::new(1);
        state.apply_snapshot(&parse(snapshot(
            run_of(70),
            vec![nous_engine::Task {
                id: 701,
                kind: Some("pi.afterRun".into()),
                background: Some(true),
                ..Default::default()
            }],
            vec![],
            Some(nous_engine::sse::Generation {
                message: Some(serde_json::json!({
                    "role": "assistant",
                    "content": [{ "type": "text", "text": "done" }]
                })),
                ..Default::default()
            }),
        )));
        state.apply_event(&assistant_end("e1"), 1);

        // afterRun 任务失败：只记账，不出红条、不 settle。
        state.apply_event(
            &SseEvent::TaskFailed {
                message: Some("hook 炸了".into()),
                task_id: Some(serde_json::json!(701)),
            },
            1,
        );
        let notices = state.take_notices();
        assert!(notices.foreground_error.is_none(), "后台失败不许红条");
        assert!(!notices.run_settled);
        assert_eq!(notices.background_failures.len(), 1);
        assert_eq!(state.tasks[0].failed.as_deref(), Some("hook 炸了"));
        // 已答的 submission 不被 retroactively 改成失败。
        assert!(state
            .submissions
            .iter()
            .all(|s| !matches!(s.status, SubmissionStatus::Unanswered(_))));
    }

    /// 当前 generation 失败才归因到对应输入（判据：前台生成失败 → 红条）。
    #[test]
    fn 当前_generation_失败才归因前台() {
        let mut state = SessionState::new(1);
        state.apply_snapshot(&parse(snapshot(run_of(70), vec![], vec![], None)));
        state.apply_event(&assistant_start(), 1);
        state.apply_event(&text_delta(0, "写了一半"), 1);

        state.apply_event(
            &SseEvent::TaskFailed {
                message: Some("模型 500".into()),
                task_id: Some(serde_json::json!(70)),
            },
            1,
        );
        let notices = state.take_notices();
        assert_eq!(
            notices.foreground_error.as_deref(),
            Some("生成失败：模型 500"),
            "run 的那个任务挂了 → 归因到这一轮"
        );
        assert!(notices.background_failures.is_empty());
    }

    /// 没有 taskId（老引擎）→ 按前台（改动前的行为），不假装知道是谁挂了。
    #[test]
    fn 没有_taskId_按前台归因() {
        let mut state = SessionState::new(1);
        state.apply_snapshot(&parse(snapshot(run_of(70), vec![], vec![], None)));
        state.apply_event(
            &SseEvent::TaskFailed {
                message: Some("炸了".into()),
                task_id: None,
            },
            1,
        );
        assert_eq!(
            state.take_notices().foreground_error.as_deref(),
            Some("生成失败：炸了")
        );
    }

    /// Desk-A11（#90）判据 5：旧 task 的迟到事件（活任务表里没有、又不是 generation
    /// 任务）不许写进新状态 —— 不多一条后台失败账、不动前台。
    #[test]
    fn 旧task的迟到失败事件丢弃() {
        let mut state = SessionState::new(1);
        // 基线里只有 generation 任务（70）。
        state.apply_snapshot(&parse(snapshot(run_of(70), vec![], vec![], None)));
        // 一个**不在基线里**的旧 task 报失败：整条丢弃。
        let applied = state.apply_event(
            &SseEvent::TaskFailed {
                message: Some("旧任务的迟到失败".into()),
                task_id: Some(serde_json::json!(999)),
            },
            1,
        );
        assert!(!applied, "旧 task 的迟到事件不改状态");
        let notices = state.take_notices();
        assert!(notices.background_failures.is_empty(), "不多后台账");
        assert!(notices.foreground_error.is_none(), "不动前台");
        // 基线里的后台任务照旧归因（去重不是把真失败也吞了）。
        let mut with_task = SessionState::new(1);
        with_task.apply_snapshot(&parse(snapshot(
            run_of(70),
            vec![nous_engine::Task {
                id: 701,
                kind: Some("pi.afterRun".into()),
                ..Default::default()
            }],
            vec![],
            None,
        )));
        assert!(with_task.apply_event(
            &SseEvent::TaskFailed {
                message: Some("hook 炸了".into()),
                task_id: Some(serde_json::json!(701)),
            },
            1,
        ));
        let notices = with_task.take_notices();
        assert_eq!(notices.background_failures.len(), 1, "基线里的任务照旧归因");
    }

    /// unanswered 按 reason 分语义：turn_limit / reset / abort / model_error /
    /// 真 unanswered **不全部画成同一种红错**（#80 判据 7）。
    #[test]
    fn unanswered_按_reason_分语义() {
        assert_eq!(
            UnansweredReason::classify("turn_limit"),
            UnansweredReason::TurnLimit
        );
        assert_eq!(
            UnansweredReason::classify("reset"),
            UnansweredReason::Reset
        );
        assert_eq!(
            UnansweredReason::classify("user aborted"),
            UnansweredReason::Abort
        );
        assert_eq!(
            UnansweredReason::classify("model_error"),
            UnansweredReason::ModelError
        );
        assert_eq!(
            UnansweredReason::classify("provider 500"),
            UnansweredReason::ModelError
        );
        assert_eq!(UnansweredReason::classify(""), UnansweredReason::Other);
        assert_eq!(
            UnansweredReason::classify("something_new"),
            UnansweredReason::Other,
            "不认识的 reason 不猜"
        );

        assert_eq!(
            UnansweredReason::TurnLimit.human_text(),
            "这一轮达到了轮数上限（工具回合用完），可以追问让它接着做"
        );
        assert_ne!(
            UnansweredReason::TurnLimit.human_text(),
            UnansweredReason::Other.human_text(),
            "不是同一种红错"
        );
        assert!(!UnansweredReason::Abort.is_error(), "按预期中止不是故障");
        assert!(!UnansweredReason::Reset.is_error());
        assert!(UnansweredReason::ModelError.is_error());
        assert!(UnansweredReason::TurnLimit.is_error(), "用户要知道");
    }

    /// Desk-A5（#84）判据 9：`user_cancel` / `aborted` / `interrupted` 是**预期停止**
    /// —— 不出「模型失败」红条、不响错误音。durable 取消的正式归因是 `user_cancel`；
    /// `aborted` / `interrupted` 是工具中断与 abort 的另一种措辞。
    #[test]
    fn user_cancel与aborted与interrupted_按预期停止分类() {
        for reason in ["user_cancel", "aborted", "interrupted", "user aborted", "User_Cancel"] {
            assert_eq!(
                UnansweredReason::classify(reason),
                UnansweredReason::Abort,
                "{reason} 是预期停止，不出红条"
            );
            assert!(!UnansweredReason::classify(reason).is_error());
        }
        // 真故障照旧红。
        assert_eq!(
            UnansweredReason::classify("model_error"),
            UnansweredReason::ModelError
        );
        assert_eq!(UnansweredReason::classify("provider 500"), UnansweredReason::ModelError);
    }

    /// Desk-A5（#84）：generation 任务带 `abortRequested` 挂掉 = 预期停止 ——
    /// 结算这一轮、不出红条、不进后台失败账（用户按了停止，不是模型故障）。
    /// Desk 重启后（本地 `user_stopped` 布尔没了）同样不出红条：证据在 durable
    /// 任务记录里，不在本机布尔。
    #[test]
    fn generation任务带abortRequested挂掉是预期停止() {
        let mut state = SessionState::new(1);
        state.apply_snapshot(&parse(snapshot(
            run_of(70),
            vec![nous_engine::Task {
                id: 70,
                kind: Some("pi.generation".into()),
                abort_requested: Some(true),
                ..Default::default()
            }],
            vec![],
            Some(nous_engine::sse::Generation {
                message: Some(serde_json::json!({
                    "role": "assistant",
                    "content": [{ "type": "text", "text": "写了一半" }]
                })),
                ..Default::default()
            }),
        )));
        state.apply_event(&assistant_end("e-half"), 1);

        state.apply_event(
            &SseEvent::TaskFailed {
                message: Some("任务 70 失败：Request was aborted".into()),
                task_id: Some(serde_json::json!(70)),
            },
            1,
        );
        let notices = state.take_notices();
        assert!(notices.foreground_error.is_none(), "预期停止不许红条");
        assert!(notices.run_settled, "generation 任务终态 = 本轮结算（composer 恢复发）");
        assert!(notices.background_failures.is_empty(), "不进后台账");
        assert_eq!(
            state.tasks[0].failed.as_deref(),
            Some("任务 70 失败：Request was aborted")
        );
    }

    /// Desk-A5（#84）：停止的 durable 证据 —— 快照里任务带 `abortRequested` +
    /// run 还在场 = 收尾中；run 不在场 = 已停止。重连 / Desk 重启 / 引擎重启
    /// 都从这一份证据恢复同一个停止过程。
    #[test]
    fn 停止证据从快照恢复() {
        let mut state = SessionState::new(1);
        state.apply_snapshot(&parse(snapshot(
            run_of(70),
            vec![nous_engine::Task {
                id: 70,
                kind: Some("pi.generation".into()),
                abort_requested: Some(true),
                ..Default::default()
            }],
            vec![],
            None,
        )));
        let evidence = state.stop_evidence(0);
        assert!(evidence.run_live, "收尾中");
        assert!(evidence.run_seen);
        assert!(evidence.abort_requested);

        // 引擎重启后 run 收场：终态证据。
        state.apply_snapshot(&parse(snapshot(None, vec![], vec![], None)));
        let evidence = state.stop_evidence(0);
        assert!(!evidence.run_live);
        assert!(evidence.run_left(), "见过 run、现在不在 = 真离场");

        // park 夹具那样的任务没有 abortRequested：证据说「没在停止」。
        let mut park = SessionState::new(1);
        park.apply_snapshot(&fixture(
            include_str!("../../../crates/nous-engine/tests/fixtures/agent/park.json"),
        ));
        let evidence = park.stop_evidence(0);
        assert!(evidence.run_live);
        assert!(!evidence.abort_requested);
    }

    /// Desk-A5 真机回归：订阅快照是**发送之前**读的（run 为空），老引擎轮内不补快照。
    /// 这份基线不能当「run 离场」—— `run_seen == false` 且没有新快照时必须判「基线太旧」。
    #[test]
    fn 发送前的快照不算run离场() {
        let mut state = SessionState::new(1);
        // 订阅首帧：空闲基线，run 不在。
        state.apply_snapshot(&parse(snapshot(None, vec![], vec![], None)));
        let floor = state.snapshots_applied();
        // 发送后（同一份旧基线）：绝不能被当成「run 已经离场」。
        let evidence = state.stop_evidence(floor);
        assert!(!evidence.run_live);
        assert!(!evidence.run_seen);
        assert!(!evidence.snapshot_after_round);
        assert!(!evidence.run_left(), "发送前的快照不是终态证据");
        // 发送后引擎补了一帧 run 开轮快照：run_seen = true。
        state.apply_snapshot(&parse(snapshot(run_of(70), vec![], vec![], None)));
        let evidence = state.stop_evidence(floor);
        assert!(evidence.run_live);
        assert!(evidence.run_seen);
        assert!(evidence.snapshot_after_round);
        // run 离场帧：真终态。
        state.apply_snapshot(&parse(snapshot(None, vec![], vec![], None)));
        assert!(state.stop_evidence(floor).run_left());
    }

    /// submission 事件按 durable submissionId 关联（不用数组下标 / 到达顺序）。
    #[test]
    fn submission_按_durable_id_关联() {
        let mut state = SessionState::new(1);
        state.apply_snapshot(&parse(snapshot(
            run_of(70),
            vec![],
            vec![nous_engine::SubmissionEntry {
                id: 51,
                status: Some("placed".into()),
                request_id: Some("anchor-1".into()),
                ..Default::default()
            }],
            None,
        )));
        // 事件后到：status 覆盖，request_id 补上。
        state.apply_event(
            &SseEvent::Submission {
                record: Some(nous_engine::sse::SubmissionRecord {
                    status: Some("placed".into()),
                    reason: None,
                    detail: None,
                }),
                submission_id: Some(serde_json::json!(51)),
                request_id: Some("anchor-1".into()),
            },
            1,
        );
        assert_eq!(state.submissions.len(), 1);
        assert_eq!(state.submissions[0].id, Some(51));
        assert_eq!(state.submissions[0].request_id.as_deref(), Some("anchor-1"));

        // 第二条 submission（多 submission 落地）：各自独立。
        state.apply_event(
            &SseEvent::Submission {
                record: Some(nous_engine::sse::SubmissionRecord {
                    status: Some("queued".into()),
                    reason: None,
                    detail: None,
                }),
                submission_id: Some(serde_json::json!(52)),
                request_id: Some("anchor-2".into()),
            },
            1,
        );
        assert_eq!(state.submissions.len(), 2);
        assert_eq!(state.submissions[1].id, Some(52));

        // run 收场：placed 的结算成 Answered，unanswered 的不动。
        state.apply_event(
            &SseEvent::Submission {
                record: Some(nous_engine::sse::SubmissionRecord {
                    status: Some("unanswered".into()),
                    reason: Some("model_error".into()),
                    detail: None,
                }),
                submission_id: Some(serde_json::json!(53)),
                request_id: Some("anchor-3".into()),
            },
            1,
        );
        state.apply_snapshot(&parse(snapshot(None, vec![], vec![], None)));
        let answered: Vec<_> = state
            .submissions
            .iter()
            .filter(|s| s.status == SubmissionStatus::Answered)
            .collect();
        assert_eq!(answered.len(), 1, "只有 placed 的结算成 Answered");
        assert!(state
            .submissions
            .iter()
            .any(|s| matches!(s.status, SubmissionStatus::Unanswered(_))));
    }

    /// Desk-A4（#83）：每条 submission 按 id 独立查询 —— 不再用单一 `pending` 代表全部。
    /// 忙时连续发三条（steer / followUp 各按选择进正确位置）：三条各自独立结算。
    #[test]
    fn 每条_submission_按_id_独立查询与结算() {
        let mut state = SessionState::new(1);
        for (id, status) in [
            (51, "placed"),
            (52, "queued"),
            (53, "queued"),
        ] {
            state.apply_event(
                &SseEvent::Submission {
                    record: Some(nous_engine::sse::SubmissionRecord {
                        status: Some(status.into()),
                        reason: None,
                        detail: None,
                    }),
                    submission_id: Some(serde_json::json!(id)),
                    request_id: Some(format!("anchor-{id}")),
                },
                1,
            );
        }
        assert_eq!(state.submissions.len(), 3);
        // 按 id 查得到（不用下标 / 到达顺序猜）。
        assert_eq!(state.submission(52).unwrap().request_id.as_deref(), Some("anchor-52"));
        assert!(state.submission(99).is_none());
        // 各自独立结算：51 答了，52 / 53 还没 —— 不许串。
        state.apply_event(
            &SseEvent::Submission {
                record: Some(nous_engine::sse::SubmissionRecord {
                    status: Some("unanswered".into()),
                    reason: Some("model_error".into()),
                    detail: None,
                }),
                submission_id: Some(serde_json::json!(52)),
                request_id: Some("anchor-52".into()),
            },
            1,
        );
        assert_eq!(
            state.submission(51).unwrap().status,
            SubmissionStatus::Placed,
            "51 没动"
        );
        assert!(matches!(
            state.submission(52).unwrap().status,
            SubmissionStatus::Unanswered(_)
        ));
        assert_eq!(
            state.submission(53).unwrap().status,
            SubmissionStatus::Queued,
            "53 还是排队中"
        );
    }

    /// Desk-A4（#83）：引擎队列序 = `pi.inbox` 数组顺序（不是 id 升序、不是 submissions 序）。
    /// 队列顺序与结算 reason 都从状态层取，UI 不自己排。
    #[test]
    fn 引擎队列序取_inbox_数组顺序并关联_submission() {
        let mut state = SessionState::new(1);
        // 快照带 pi.inbox：数组序 [followUp(52), steer(51)] —— id 升序是 [51, 52]，
        // 队列必须按数组序（inbox.rs 的硬规矩 1 在状态层的投影）。
        state.inbox = Some(nous_engine::InboxState::from_value(&serde_json::json!({
            "items": [
                { "mode": "followUp", "id": 52, "content": "追问" },
                { "mode": "steer", "id": 51, "content": "插一句", "onAbort": "keep" }
            ]
        })));
        for (id, status) in [(51, "placed"), (52, "queued")] {
            state.apply_event(
                &SseEvent::Submission {
                    record: Some(nous_engine::sse::SubmissionRecord {
                        status: Some(status.into()),
                        reason: None,
                        detail: None,
                    }),
                    submission_id: Some(serde_json::json!(id)),
                    request_id: Some(format!("anchor-{id}")),
                },
                1,
            );
        }
        let queue = state.inbox_queue();
        assert_eq!(queue.len(), 2);
        assert_eq!(queue[0].0.mode(), "followUp", "数组序第一是 followUp(52)");
        assert_eq!(queue[0].1.as_ref().unwrap().id, Some(52));
        assert_eq!(queue[0].1.as_ref().unwrap().status, SubmissionStatus::Queued);
        assert_eq!(queue[1].0.mode(), "steer");
        assert_eq!(queue[1].0.on_abort(), Some("keep"), "abort keep 策略原样带出");
        assert_eq!(queue[1].1.as_ref().unwrap().id, Some(51));
        // 没 inbox 文档时队列是空的（不是拿 submissions 猜一个）。
        let empty = SessionState::new(1);
        assert!(empty.inbox_queue().is_empty());
    }

    /// 七个 phase 任意一点杀引擎再恢复：重连后状态等于最新 snapshot
    /// （快照是替换基线；判据 1）。
    #[test]
    fn 快照是替换基线_杀引擎重连状态等于最新() {
        let mut state = SessionState::new(1);
        // 跑的中间：run 在场、消息写了一半（重连时我们没见过 message_start ——
        // 快照的 generation.message 会补一条 open message）。
        state.apply_snapshot(&parse(snapshot(
            run_of(70),
            vec![nous_engine::Task {
                id: 71,
                kind: Some("pi.tool".into()),
                ..Default::default()
            }],
            vec![],
            Some(nous_engine::sse::Generation {
                message: Some(serde_json::json!({
                    "role": "assistant",
                    "content": [{ "type": "text", "text": "写了一半" }]
                })),
                ..Default::default()
            }),
        )));
        assert_eq!(
            state.run.as_ref().unwrap().phase,
            GenerationPhase::Streaming,
            "重连时快照带着半截消息"
        );
        // 接着收增量、定稿。
        state.apply_event(&text_delta(0, "，接着写"), 1);
        state.apply_event(&assistant_end("e-half"), 1);

        // 杀引擎、重连：最新 snapshot 说 run 收场了、afterRun 任务在跑。
        // （消息已定稿，所以相位落 AfterRun 而不是 Streaming —— 状态等于最新快照。）
        state.apply_snapshot(&parse(snapshot(
            Some(nous_engine::Live {
                run: Some(Run {
                    task_id: Some(70),
                    after_run: Some(nous_engine::sse::AfterRun {
                        tasks: vec![701],
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            vec![nous_engine::Task {
                id: 701,
                kind: Some("pi.afterRun".into()),
                background: Some(true),
                ..Default::default()
            }],
            vec![],
            None,
        )));
        assert_eq!(
            state.run.as_ref().unwrap().phase,
            GenerationPhase::AfterRun,
            "状态等于最新快照，不是上一份的 Streaming"
        );
        assert_eq!(state.tasks.len(), 1, "旧的工具任务不许留着");
    }

    /// 换轮之后旧 run 的迟到事件不改新 run（判据：旧 run 的迟到事件不能改新 run）。
    #[test]
    fn 旧轮的迟到事件不改新轮() {
        let mut state = SessionState::new(1);
        state.apply_snapshot(&parse(snapshot(run_of(70), vec![], vec![], None)));
        state.apply_event(&assistant_start(), 1);
        state.apply_event(&text_delta(0, "旧轮"), 1);

        // 用户又发了一条 → 换轮（round +1，状态清空）。
        let round = state.round() + 1;
        let mut next = SessionState::new(round);
        assert_ne!(state.round(), next.round());

        // 旧轮的迟到事件（网络把它挤到新轮之后到达）：整条丢弃。
        assert!(!next.apply_event(&text_delta(0, "旧轮的迟到字"), round - 1));
        assert!(!next.apply_event(&assistant_end("e-old"), round - 1));
        assert!(next.messages.is_empty(), "旧轮的事件一个字都不许进新轮");
        assert!(next.run.is_none());
        // 新轮自己的事件照旧。
        assert!(next.apply_event(&assistant_start(), round));
        assert!(next.apply_event(&text_delta(0, "新轮"), round));
        assert_eq!(next.messages.len(), 1);
    }

    /// 消息正文：delta 累加、多 contentIndex 按序、思考块不进正文、
    /// `message` change 整条替换（与改动前的 `Live` 语义一字不变）。
    #[test]
    fn 消息正文语义与旧_live_一致() {
        let mut state = SessionState::new(1);
        state.apply_event(&assistant_start(), 1);
        state.apply_event(
            &SseEvent::MessageUpdate {
                message_id: None,
                changes: vec![Change::TextStart {
                    content_index: 1,
                    block: Some(serde_json::json!({ "type": "text", "text": "" })),
                }],
            },
            1,
        );
        state.apply_event(&text_delta(0, "前半"), 1);
        state.apply_event(&text_delta(1, "后半"), 1);
        assert_eq!(
            state.messages.last().unwrap().text(),
            "前半后半",
            "contentIndex 是权威顺序"
        );

        // 思考块不进正文。
        state.apply_event(
            &SseEvent::MessageUpdate {
                message_id: None,
                changes: vec![
                    Change::ThinkingStart {
                        content_index: 0,
                        block: None,
                    },
                    Change::ThinkingDelta {
                        content_index: 0,
                        delta: "我在想".into(),
                    },
                ],
            },
            1,
        );
        assert_eq!(state.messages.last().unwrap().text(), "前半后半");

        // `message` change 整条替换，以它为准。
        state.apply_event(
            &SseEvent::MessageUpdate {
                message_id: None,
                changes: vec![Change::Message {
                    message: Some(serde_json::json!({
                        "role": "assistant",
                        "content": [{ "type": "text", "text": "最终正文" }]
                    })),
                }],
            },
            1,
        );
        assert_eq!(state.messages.last().unwrap().text(), "最终正文");
    }

    /// `fail_round`：4xx 发件失败等「这一轮没起来」——前台错误 + 收场（红条通道）。
    #[test]
    fn fail_round_前台错误加收场() {
        let mut state = SessionState::new(1);
        state.apply_snapshot(&parse(snapshot(run_of(70), vec![], vec![], None)));
        state.fail_round("发消息失败（404）".into());
        let notices = state.take_notices();
        assert!(notices.run_settled);
        assert!(!notices.answered, "没答过不许响 Done");
        assert_eq!(notices.foreground_error.as_deref(), Some("发消息失败（404）"));
        assert!(state.run.is_none());
    }

    /// 重连续上：快照的 generation.message 接着写（改动前的救命语义）。
    #[test]
    fn 快照的_generation_message_接着写() {
        let mut state = SessionState::new(1);
        state.apply_event(&assistant_start(), 1);
        state.apply_event(&text_delta(0, "写了一半"), 1);
        // 断线重连：快照带着半截消息。
        state.apply_snapshot(&parse(snapshot(
            run_of(70),
            vec![],
            vec![],
            Some(nous_engine::sse::Generation {
                message: Some(serde_json::json!({
                    "role": "assistant",
                    "content": [{ "type": "text", "text": "写了一半，接着写" }]
                })),
                ..Default::default()
            }),
        )));
        assert_eq!(state.open_message().unwrap().text(), "写了一半，接着写");
        assert!(!state.idle_snapshot);
    }

    /// 工具轮相位：有活工具槽 → Tools（判据 8 的 tools 相位）。
    #[test]
    fn 工具槽在场是_tools_相位() {
        let live = nous_engine::Live {
            run: Some(Run {
                task_id: Some(70),
                ..Default::default()
            }),
            tools: vec![nous_engine::sse::ToolSlot {
                call_id: "call-1".into(),
                status: Some("running".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut state = SessionState::new(1);
        state.apply_snapshot(&parse(snapshot(
            Some(live),
            vec![],
            vec![],
            None,
        )));
        assert_eq!(
            state.run.as_ref().unwrap().phase,
            GenerationPhase::Tools
        );
    }

    // ── Desk-A6（#85）：Reset / Handoff 与上下文边界 ─────────────────────

    /// 判据 6：新上下文起点在状态里有稳定标识 —— `snapshot.context.startEntryId`
    /// 落在那条 `pi.reset` 上（夹具 `reset-handoff`：entry 12 是 reset，旧 entry 10
    /// 仍在 entries 里）。UI 拿它画分隔线，不靠正文猜。
    #[test]
    fn reset_边界进状态机_起点可查询() {
        let raw = include_str!("../../nous-engine/tests/fixtures/agent/reset-handoff.json");
        let snap = fixture(raw);
        let mut state = SessionState::new(0);
        state.apply_snapshot(&snap);
        assert_eq!(
            state.context_start_entry_id(),
            Some(12),
            "context.startEntryId 就是新上下文的第一条 entry"
        );
        assert!(state.is_reset_boundary(), "pi.reset 的 head 是自己 = reset 边界");
        // 旧 entry 仍在快照窗口里（判据：旧 entry 全在、可查看）。
        assert!(snap
            .entries
            .iter()
            .any(|e| e.kind == "pi.user" && e.id == serde_json::json!(10)));
    }

    /// 判据 8：会话 id 不变时，reset 快照不碰别的维度 —— 草稿 / outbox / 未读 /
    /// 目录都按会话键存，reset 只动 context。两条会话各一份状态，喂一条的
    /// reset 快照，另一条原样不动（不串会话）。
    #[test]
    fn reset_快照不串另一条会话() {
        let raw = include_str!("../../nous-engine/tests/fixtures/agent/reset-handoff.json");
        let snap = fixture(raw);
        let mut a = SessionState::new(1);
        let mut b = SessionState::new(1);
        b.apply_event(&assistant_start(), 1);
        a.apply_snapshot(&snap);
        assert_eq!(a.context_start_entry_id(), Some(12));
        // b 没被这条快照碰过：run 维度还是它自己那轮。
        assert!(b.run.is_none(), "另一条会话的状态不被 reset 快照改写");
        assert_eq!(b.messages.len(), 1);
    }

    /// 判据（重启）：Desk 重启后边界仍在 —— 边界只从快照来（本地不存第二份
    /// 边界表），新状态机吃同一份快照就恢复同一个切点。
    #[test]
    fn 重启后边界仍在() {
        let raw = include_str!("../../nous-engine/tests/fixtures/agent/reset-handoff.json");
        let snap = fixture(raw);
        let mut first = SessionState::new(0);
        first.apply_snapshot(&snap);
        // 重启 = 全新状态机（round 从 0 起），吃同一份快照。
        let mut restarted = SessionState::new(0);
        restarted.apply_snapshot(&snap);
        assert_eq!(restarted.context_start_entry_id(), Some(12));
        assert_eq!(restarted.context_start_entry_id(), first.context_start_entry_id());
    }

    /// 判据 3/4：reset 落地时当前 run 以 `unanswered` + reason `reset` 结算 ——
    /// 不画成模型故障（无红条、无错误音），composer 当帧恢复能发。
    /// 快照路径：run Some → None + submission unanswered/reset。
    #[test]
    fn reset_结算不出红条_composer恢复() {
        let mut state = SessionState::new(1);
        // 先前有一轮在跑（round 1）。
        state.apply_snapshot(&snapshot_state_of(snapshot(
            run_of(70),
            vec![],
            vec![nous_engine::SubmissionEntry {
                id: 51,
                request_id: Some("req-1".into()),
                ..Default::default()
            }],
            None,
        )));
        assert!(state.streaming());
        // reset 落地：run 没了，submission 以 reason=reset 收场。
        state.apply_snapshot(&snapshot_state_of(snapshot(
            None,
            vec![],
            vec![nous_engine::SubmissionEntry {
                id: 51,
                request_id: Some("req-1".into()),
                status: Some("unanswered".into()),
                extra: std::collections::HashMap::from([(
                    "reason".to_string(),
                    serde_json::json!("reset"),
                )]),
                ..Default::default()
            }],
            None,
        )));
        let notices = state.take_notices();
        assert!(notices.run_settled, "本轮收场，composer 恢复");
        assert!(
            notices.foreground_error.is_none(),
            "reset 是按预期发生的事，不是模型故障"
        );
        assert!(!state.streaming(), "结算后输入区回到能发的样子");
    }

    /// 判据 4：工具 `control.handoff` 自动落地时**当前 run 可继续** ——
    /// reset entry 出现不等于整轮结束：快照里 run 还在（新上下文的第一个 run），
    /// streaming 不许因边界出现就停。
    #[test]
    fn handoff_落地后_run_继续_streaming不锁() {
        let raw = include_str!("../../nous-engine/tests/fixtures/agent/reset-handoff.json");
        let snap = fixture(raw);
        let mut state = SessionState::new(0);
        state.apply_snapshot(&snap);
        assert!(state.run.is_some(), "handoff 后 run 继续（夹具 taskId=70）");
        assert!(state.streaming(), "边界出现不停 streaming");
        assert_eq!(
            state.run.as_ref().unwrap().task_id,
            Some(70),
            "run 身份还是引擎给的那个 taskId"
        );
    }

    /// 判据（迟到事件）：reset 之后旧任务的迟到事件不许改写新状态 ——
    /// A1 的 round 底座：换轮（新 run）+1，旧轮事件整条丢弃。这里钉 reset
    /// 专用的形状：reset 落地(startEntryId 12) 后新 run 起来，round 1 的
    /// message_update 到达 → 丢弃，新 run 的状态一字不动。
    #[test]
    fn reset_之后旧轮迟到事件丢弃() {
        // 旧轮（round 1）现场：先有一轮在跑、正文在长。
        let mut old = SessionState::new(1);
        old.apply_event(&assistant_start(), 1);
        old.apply_event(&text_delta(0, "旧轮正文"), 1);
        assert_eq!(old.messages.len(), 1);

        // reset 落地 + 新 run 起来 → `Live::reset_round`（round 2），
        // 新状态机吃带 context 边界的快照（起点 12，run 是新的一轮 taskId 71）。
        let snap = snapshot_state_of(SseEvent::Snapshot(Box::new(nous_engine::Snapshot {
            context: Some(nous_engine::ContextBoundary {
                start_entry_id: Some(12),
                boundary: Some(nous_engine::Boundary {
                    entry_id: Some(12),
                    kind: Some("pi.reset".into()),
                    head: serde_json::json!(12),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            live: Some(nous_engine::Live {
                run: Some(Run {
                    task_id: Some(71),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        })));
        let mut next = SessionState::new(2);
        next.apply_snapshot(&snap);
        assert_eq!(next.context_start_entry_id(), Some(12));

        // 旧轮（round 1）的迟到事件一律丢弃 —— reset 之后旧任务不许改写新状态。
        assert!(!next.apply_event(&text_delta(0, "旧任务的迟到正文"), 1));
        assert!(next.messages.is_empty(), "新轮没开过消息");
        // 新轮自己的事件照旧收。
        assert!(next.apply_event(&assistant_start(), 2));
        next.apply_event(&text_delta(0, "新上下文第一句"), 2);
        assert_eq!(next.messages.len(), 1);
        assert!(next.messages[0].text().contains("新上下文第一句"));
    }

    /// Desk-A10（#89）判据 1：`pi.live.run.inputs` 的 durable id 要能拿去做乐观气泡对账，
    /// 解析不出的项不猜。
    #[test]
    fn run_inputs_给出已收下的_submission_id() {
        let mut state = SessionState::new(1);
        state.apply_snapshot(&parse(snapshot(
            Some(nous_engine::Live {
                run: Some(Run {
                    task_id: Some(70),
                    inputs: vec![
                        serde_json::json!(51),
                        serde_json::json!("52"),
                        serde_json::json!("x"),
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            }),
            vec![],
            vec![],
            None,
        )));
        assert_eq!(state.placed_inputs(), vec![51, 52]);
    }

    fn signal(task: i64, name: &str, key: &str, arrived: bool) -> Signal {
        Signal {
            task_id: Some(task),
            signal: name.into(),
            key: key.into(),
            version: None,
            deadline: None,
            arrived,
            extra: Default::default(),
        }
    }

    /// Desk-A10（#89）判据 9：审批到达只在新到达时记一次；重复快照不重复响，
    /// 第一次快照只建基线（切进来时挂着的旧审批不补响）。
    #[test]
    fn 审批只在状态变化时通知一次() {
        let mut state = SessionState::new(1);
        let mut first = snapshot_state_of(snapshot(run_of(70), vec![], vec![], None));
        first.envelope.seq = Some(1);
        first.signals = vec![signal(73, "app.approval", "approve", true)];
        // 第一帧：还没有基线，不通知（切进来时挂着的旧审批不补响）。
        state.apply_snapshot(&first);
        assert!(
            state.take_notices().approvals.is_empty(),
            "第一次只建基线"
        );

        // 第二个快照：同一个等待键已经到过 → 不再通知。
        let mut second = first.clone();
        second.envelope.seq = Some(2);
        state.apply_snapshot(&second);
        assert!(state.take_notices().approvals.is_empty(), "重复快照不再响");

        // 新的等待键到达 → 一条通知。
        second.envelope.seq = Some(3);
        second
            .signals
            .push(signal(73, "app.approval", "second", true));
        state.apply_snapshot(&second);
        let notices = state.take_notices();
        assert_eq!(notices.approvals.len(), 1);
        assert_eq!(notices.approvals[0].key, "second");
        assert_eq!(notices.approvals[0].task_id, Some(73));
    }

    /// 判据 9：同一个 task 的失败重放只记一次后台账（通知凭这张单发，多一条多响一声）。
    #[test]
    fn 后台失败重放只记一次() {
        let mut state = SessionState::new(1);
        state.apply_snapshot(&parse(snapshot(
            run_of(70),
            vec![nous_engine::Task {
                id: 701,
                kind: Some("pi.afterRun".into()),
                ..Default::default()
            }],
            vec![],
            None,
        )));
        let event = SseEvent::TaskFailed {
            message: Some("hook 炸了".into()),
            task_id: Some(serde_json::json!(701)),
        };
        assert!(state.apply_event(&event, 1));
        assert_eq!(state.take_notices().background_failures.len(), 1);
        assert!(!state.apply_event(&event, 1), "同一个失败重放不改状态");
        assert!(
            state.take_notices().background_failures.is_empty(),
            "不重复记账"
        );
    }

    /// 判据 9：同一条 submission 的 unanswered 重放不再弹第二次红条 / 不再完成音。
    #[test]
    fn unanswered_重放不重复通知() {
        let mut state = SessionState::new(1);
        let event = SseEvent::Submission {
            record: Some(nous_engine::sse::SubmissionRecord {
                status: Some("unanswered".into()),
                reason: Some("model_error".into()),
                detail: None,
            }),
            submission_id: Some(serde_json::json!(52)),
            request_id: Some("req-52".into()),
        };
        assert!(state.apply_event(&event, 1));
        assert!(state.take_notices().foreground_error.is_some());
        assert!(state.apply_event(&event, 1));
        let again = state.take_notices();
        assert!(again.foreground_error.is_none(), "重放不许再弹红条");
        assert!(!again.run_settled, "重放不许再触发一次收场");
    }

    /// 吃一份真实夹具（`nous-app 0.1.50` 现抓的 snapshot 帧）。
    /// 走 `Frame` 剥信封 —— `SseEvent` 的反序列化会把 `sessionId` / `seq` 剥掉，
    /// 信封是基线的一部分（`SnapshotState::envelope`），必须留着。
    fn fixture(raw: &str) -> SnapshotState {
        let frame: nous_engine::Frame = serde_json::from_str(raw).expect("夹具是合法 JSON");
        let SseEvent::Snapshot(snap) = frame.event else {
            panic!("这条测试只喂 snapshot")
        };
        SnapshotState {
            envelope: frame.envelope,
            entries: snap.entries.clone(),
            generation: snap.generation.clone(),
            live: snap.live.clone().unwrap_or_default(),
            tasks: snap.tasks.clone(),
            submissions: snap.submissions.clone(),
            documents: snap.documents.clone(),
            signals: snap.signals.clone(),
            context: snap.context.clone(),
        }
    }

    fn parse(event: SseEvent) -> SnapshotState {
        snapshot_state_of(event)
    }

    /// 与 `live.rs::ingest_into` 的 Snapshot 分支同形状的构造器。
    fn snapshot_state_of(event: SseEvent) -> SnapshotState {
        let SseEvent::Snapshot(snap) = event else {
            panic!("这条测试只喂 snapshot")
        };
        SnapshotState {
            envelope: Envelope::default(),
            entries: snap.entries.clone(),
            generation: snap.generation.clone(),
            live: snap.live.clone().unwrap_or_default(),
            tasks: snap.tasks.clone(),
            submissions: snap.submissions.clone(),
            documents: snap.documents.clone(),
            signals: snap.signals.clone(),
            context: snap.context.clone(),
        }
    }

    /// 2026-12-07 真机：引擎给 `reason: "model_error"` + `detail: "abort error:
    /// Request aborted"`。**按范围分类要看 reason** —— 拿 detail 先分类会把「模型
    /// 挂了」判成「用户按了停止」，红条与错误音全都不出，界面只剩一条没人回答的问句。
    #[test]
    fn 中止的_detail_不许盖掉_model_error_的归因() {
        let mut state = SessionState::new(1);
        state.apply_event(
            &SseEvent::Submission {
                record: Some(nous_engine::sse::SubmissionRecord {
                    status: Some("unanswered".into()),
                    reason: Some("model_error".into()),
                    detail: Some("abort error: Request aborted".into()),
                }),
                submission_id: Some(serde_json::json!(77)),
                request_id: Some("req-77".into()),
            },
            1,
        );
        let notices = state.take_notices();
        assert_eq!(
            notices.foreground_error.as_deref(),
            Some("生成失败，可以重试"),
            "model_error 是**故障**：要红条，不是「被中止了」"
        );
        assert!(notices.run_settled, "这一轮要收场，composer 回到能发的样子");
    }

    /// 2026-12-07 真机：任务从排队到失败不到 1 秒 —— Desk 一个快照都没拿到 run，
    /// `task_failed` 的 taskId 自然不在活任务表里。旧代码把它当「旧 task 的迟到
    /// 事件」丢掉，界面于是「发出去了、没反应」。判据：手上还有没结算的提交，
    /// 这个失败就是前台的。
    #[test]
    fn 还没见到_run_的前台失败也要出红条() {
        let mut state = SessionState::new(1);
        // 刚发出去：收据记了一笔（A4 的 `note_submission`），引擎还没放进 run。
        state.note_submission(Some(88), "anchor-88");
        // 失败先到，taskId 是我们没见过的 1001。
        assert!(state.attribute_failure(Some(&serde_json::json!(1001)), "任务 1001 失败：abort error: Request aborted"));
        let notices = state.take_notices();
        assert!(
            notices
                .foreground_error
                .as_deref()
                .is_some_and(|text| text.starts_with("生成失败：")),
            "前台这一轮得看见红条，而不是一条没人回答的问句"
        );
        assert!(notices.run_settled, "要收场，别让 composer 卡在「停止」");
        assert!(
            notices.background_failures.is_empty(),
            "不是后台任务失败，别记到后台账上"
        );
    }
}
