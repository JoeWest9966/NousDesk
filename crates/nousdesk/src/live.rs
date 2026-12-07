//! 流式接收：tokio 侧读 SSE 攒进共享状态，UI 侧 16ms 取一次。
//!
//! **一个 token 一次 `cx.notify()` 是这一层最容易犯的错。** 所以分成两半：
//! - `Live::ingest`（tokio 任务里跑）：只改内存，不碰 UI。
//! - `Live::drain`（UI 侧 16ms 定时器里跑）：把攒下的**已归账变化**取出来写进界面。
//!
//! Desk-A1（#80）起，「事件 → 状态」的搬运**不在本文件**：那是
//! [`crate::session_state::SessionState`] 的纯 reducer（message / run / submission /
//! task / inbox 分家）。这里只剩传输侧的三件事：
//! - 帧的信封校验（`sessionId` 对不上当前会话的帧丢弃 —— 切会话后旧会话回包不写进来）；
//! - round 号（换轮 +1，迟到的旧轮事件由 reducer 丢弃）；
//! - 工具卡正文累加 + 首帧时间戳 + **看不懂但会改关键状态的帧 → 权威重拉**。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use nous_engine::types::Entry;
use nous_engine::{Change, Envelope, ResyncPolicy, SseEvent};

use crate::approval::{
    ApprovalCenter, ApprovalView, GateKey, ReceiptOutcome, SignalDelivery, SignalPolicy,
    SubmitError,
};
use crate::session_state::{SessionState, SubmissionState, UiNotices};

/// park 事实：一条 `pi.tool` 任务上能看见的「在等什么」。按任务 id 索引。
///
/// Desk-A2 UI 只用这几件：sleeping 的 deadline、等着的 `(signal, key)` 表、
/// waiting 的依赖任务与 policy、checkpoint 的相位（`approval` / `call`）。
/// **全部从任务 record 读**，不扫工具槽正文猜（`decisions.md` Desk-A2 判据 7）。
#[derive(Debug, Clone, Default, PartialEq)]
struct ParkFacts {
    deadline: Option<i64>,
    signals: Vec<(String, String)>,
    on: Vec<i64>,
    policy: Option<String>,
    phase: Option<String>,
}

impl ParkFacts {
    /// 取这个槽所属任务的 park 事实（缺席 = 空：不编 deadline / 不编依赖）。
    fn of(parks: &HashMap<i64, ParkFacts>, task_id: Option<i64>) -> Self {
        task_id
            .and_then(|id| parks.get(&id))
            .cloned()
            .unwrap_or_default()
    }
}

/// 单张工具卡正文的上限（Desk-A11 / #90 判据 9：长输出不许把内存吃穿）。
/// 超了之后不再累加、只记一次日志 —— 卡片显示「已截断」，真相在 entry 里。
pub(crate) const MAX_TOOL_OUTPUT: usize = 256 * 1024;
/// 一轮里最多攒几张工具卡。再多说明轮子疯了：记日志、不再开新卡
/// （正文归历史，工具时间线见 Desk-A2）。
pub(crate) const MAX_TOOL_RUNS: usize = 128;
/// 去重窗口：一帧的身份留多久。流式回答每秒几十帧，2048 帧 ≈ 一两分钟 ——
/// 够盖住任何「重放紧跟原帧」的窗口；再旧的重复帧本来就该被快照换掉了。
pub(crate) const DEDUP_WINDOW: usize = 2048;

/// 共享给 tokio 任务和 UI 的那份「这一轮的会话状态」。
#[derive(Default)]
struct LiveState {
    /// **状态机本体**（Desk-A1 #80）。事件与快照都在这里归账。
    state: SessionState,
    /// 这一轮（`reset_round` +1）。reducer 拿它丢弃旧轮的迟到事件。
    round: u64,
    /// 这份 `Live` 属于哪条会话（`bind_session` 之后非空）。
    /// 信封 `sessionId` 对不上的帧整条丢弃 —— 重连竞态 / 重放帧可能带着旧会话的身份。
    session: Option<i64>,
    /// 工具卡片的完整现场（Desk-A2 #81：时间线按 durable callId 归账）。
    ///
    /// 扁平表 + `parent_call_id` 建父子（引擎保证父先于子、任务 id 递增）；
    /// 嵌套调用不开顶层卡片，但同表存 —— UI 按 parent 分组缩进画树，
    /// 嵌套结果**不伪造成普通顶层 entry**（它们根本不是 entry）。
    tools: Vec<ToolRun>,
    /// 工具卡这一帧有没有变（`drain` 只在变了时克隆整表 —— 判据 10：
    /// 不得每 16ms 全量复制所有输出）。
    tools_dirty: bool,
    /// SSE 首帧 `snapshot.entries[]` 带的时间戳：entry id（字符串）→ epoch ms。
    /// 按天分组目录读它。UI 每 16ms 来 drain 一次，只在「快照来了」时更新。
    times: HashMap<String, i64>,
    /// 首帧到过没有（哪怕 entries 是空的，也说明「这份会话没有时间信息」）。
    snapshot_seen: bool,
    /// `times` 有没有变，UI 取走后清掉。
    times_dirty: bool,
    /// 最近一次**权威快照**（`pi.live` 全量 + 活任务 + 未收场提交 + 文档 + 等待键 +
    /// 上下文边界）。快照是**替换基线**，不是叠加 —— 每次来一帧整份换掉。
    /// reducer（`session_state`）读的就是这一份；工具卡正文与时间戳也读它。
    snapshot: Option<SnapshotState>,
    /// 收到了我们看不懂、但会改关键状态的帧 —— UI 该去权威重拉（重连拿新快照）。
    ///
    /// `#79` 判据 4：**关键状态事件不能因为未知而被当成没有发生**。
    resync: Option<ResyncRequest>,
    /// 吃进了几帧增量（快照除外）。Desk-A11 的性能账：帧率 + 去重命中数
    /// 由 `app.rs` 每 60 秒打一行日志（判据：60 秒工具持续输出下记录帧数/内存）。
    frames: u64,
    /// 去重窗口里命中了几帧（同一份提交重放 = 逐字节相同的帧，#156）。
    dupes: u64,
    /// 吃进几帧快照（基线 + 引擎在轮内补的「run 离场」那一帧，Nous#170）。
    ///
    /// 为什么单独记：`frames` / `frame_types` 都**排除快照**（它是替换基线），于是
    /// 「引擎到底补没补那帧终态」在 PERF 里看不出来 —— 2026-12-06 部署引擎补帧后
    /// 客户端仍按 2 秒看门狗收场，光看日志分不清「引擎没发」和「发了客户端没吃」。
    snapshots: u64,
    /// 这一分钟吃过**哪些**帧（`type_name` → 次数）。`PERF` 打一行后清空。
    ///
    /// 为什么非有不可：只记总数分不清「引擎没发正文帧」和「发了但被丢掉」——
    /// 前者是引擎/连接的问题，后者是客户端的 reducer 问题，修法完全不同（坑 242）。
    frame_types: HashMap<String, u64>,
    /// 因信封身份对不上而丢掉的帧数（累计）。
    dropped_session: u64,
    /// 因 round 对不上而丢掉的帧数（累计）。理论上恒为 0（与 `state.round` 同锁），
    /// 一旦不是 0 就说明有第二条写 `round` 的路。
    dropped_round: u64,
    /// 有界去重窗口（Desk-A11：重复帧按 durable id 锚去重）。
    dedup: Dedup,
    /// 有没有新变化，UI 取走之后清掉。
    dirty: bool,
    /// `usage_changed` 事件到过（Desk-A8 / #87 判据 5）：UI 可据此软失效用量缓存
    /// （账单屏下次打开时重拉），**不随 token 每个 delta 拉全量或重建六屏**。
    /// 只在 drain 时递给 UI，不主动触发请求。
    usage_dirty: bool,
    /// Desk-A3（#82）：审批中心（待批 / 只读 / 已答 / 结算）。快照驱动，本地不攒真相。
    approvals: ApprovalCenter,
    /// 审批中心的视图有没有变（`drain` 只在变了时克隆）。
    approvals_dirty: bool,
    /// Desk-A10（#89）判据 1：`entry_appended` 带来的增量条目 + 重连快照里的
    /// 全量历史（都按 durable id 在 UI 侧幂等合并）。只在有变化时交给 UI。
    pending_history: Vec<Entry>,
    history_dirty: bool,
    /// 最近一次**收到帧**的时刻（不论吃下还是丢掉）。
    ///
    /// 与「最近一次 `drain` 交付」是两件事：帧到了但状态没变（重复帧、
    /// 用户消息的 `message_start`、看不懂但无害的帧）时 `dirty` 不置位，
    /// `drain` 就是空的 —— 拿它当「静默」会在一轮流式正文正爽时判收场
    /// （2026-12-06 真机：帧 2→8 一直在来，`看门狗` 却在 2.0 秒抢跑）。
    last_frame: Option<std::time::Instant>,
    /// 这一轮**在等数据**（发出去了、还没结算）。读流任务唯一的上限输入
    /// （`stream_watch::frame_wait`）。
    ///
    /// 谁写：`reset_round()`（置真，发送那一刻）与 `app.rs` 的 16ms 循环
    /// （每帧抄一次 `streaming`，结算后置假）。为什么不让读流任务自己判断：
    /// 它手上没有 UI 的 `streaming`，而「这一轮发出去没有」只有 UI 知道。
    expecting: bool,
}

/// 一次工具调用的完整现场（Desk-A2 #81 时间线：按 durable callId 幂等归账）。
///
/// 身份是 `callId`（嵌套 = `<父 callId>/<key>`）—— 同 id 的重复事件不新增卡片；
/// 重连 / Desk 重启后从快照整份恢复（含还在 sleeping / waiting 的调用）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolRun {
    /// durable 身份（嵌套调用的 callId 以父 callId 开头）。
    pub id: String,
    pub name: String,
    /// `pending` / `running` / `sleeping` / `waiting` / `done` / 诊断态 ——
    /// 引擎给的字面量，**未知新状态降级显示但不判成功**（不枚举死）。
    pub status: String,
    /// 嵌套调用才有：指回父调用的 callId（顶层为 None）。
    pub parent_call_id: Option<String>,
    /// 嵌套调用才有：发起它的那个调用的任务。
    pub parent_task_id: Option<i64>,
    /// 这个槽跑在哪个任务上。
    pub task_id: Option<i64>,
    /// 模型原参数（assistant entry 的 toolcall 块；只有模型发起的调用有）。
    /// `beforeTool` 改写参数时，展示层拿它跟 [`ToolRun::arguments`] 对照 ——
    /// **不让审批核对错对象**（票点 9）。
    pub model_arguments: Option<serde_json::Value>,
    /// 实际执行的参数（嵌套槽的 `arguments` = 修复 / beforeTool / 强转之后的实参；
    /// 顶层从任务 `input.arguments` 补）。
    pub arguments: Option<serde_json::Value>,
    /// 累积输出（`append` 追加、`set` 覆盖）。`done` 之后冻结 —— 终态槽在快照里
    /// 没有 output（结果 entry 接管），不许把已有的正文清掉。
    pub output: String,
    /// 嵌套调用收尾时的状态行（`isError` / `durationMs` / `usage` / `error`）。
    pub summary: Option<nous_engine::sse::NestedToolSummary>,
    /// 上一次 `details()` 的值（park 的 checkpoint 缓冲）。
    pub details: Option<serde_json::Value>,
    /// 诊断（fail-closed gate 决策、`invalid_park`、`tool_error` 的码在这）。
    pub diagnostics: Vec<nous_engine::sse::ToolDiagnostic>,
    /// 结果 entry id（顶层槽的 `entry`；结果正文在 entry 里）。
    pub entry: Option<i64>,
    /// 引擎记的**调用开始时刻**（epoch 毫秒）。来源是快照 `tasks[].startedAt`，
    /// 按 `taskId` 对上——`tool_execution_start` 帧里不带时间。
    /// 跑的过程中引擎不推快照，所以常见 `None`（那时看 [`ToolRun::seen_at`]）。
    pub started_at: Option<i64>,
    /// desk **收到 `tool_execution_start` 那一刻**（epoch 毫秒）。
    ///
    /// 这是本地观测，不是引擎真相：两台机器 NTP 正常时与引擎时钟一致，
    /// 差得多就是钟不同步（不拿它冒充 `tasks[].startedAt`）。
    pub seen_at: Option<i64>,
    /// 请求里没提供这个工具（`tool_unavailable`）。
    pub unoffered: bool,
    /// park 的截止时刻（epoch ms；任务 `state.until` 补的）—— sleeping 卡可见。
    pub park_deadline: Option<i64>,
    /// park 等的是哪些 `(signal, key)`（任务 `state.signals` 补的）。
    pub park_signals: Vec<(String, String)>,
    /// `waiting` 的依赖任务 id（任务 `state.on`）。
    pub park_on: Vec<i64>,
    /// `waiting` 的汇合策略（`any` / `all`，任务 `state.policy`）。
    pub park_policy: Option<String>,
    /// park 停在哪一相位（任务 `state.checkpoint.phase`，`approval` / `call`）。
    pub park_phase: Option<String>,
    /// 被节流配速丢掉多少字节 / 行（超配速的真话）。
    pub dropped_bytes: Option<u64>,
    pub dropped_lines: Option<u64>,
    /// 正文超上限后置位：不再累加，只记一次日志（截断可见，真相在 entry 里）。
    pub truncated: bool,
}

impl ToolRun {
    /// 嵌套调用（`parentCallId` 有值）—— 不开顶层卡片，缩进画在父卡下面。
    pub fn is_nested(&self) -> bool {
        self.parent_call_id.is_some()
    }
    /// 这次调用是不是失败结束。
    ///
    /// 三条证据任一成立即失败（**不统一写「工具挂了」**，每种有自己的原因）：
    /// 嵌套 summary 的 `isError`、错误级诊断（`invalid_park` / `tool_error` …）、
    /// 引擎错误结果的前缀 `[error]`（顶层终态槽在历史 entry 里才带它，
    /// 实时阶段用前缀兜住半程可见的错误输出）。
    pub fn is_error(&self) -> bool {
        self.summary
            .as_ref()
            .is_some_and(|summary| summary.is_error)
            || self.diagnostics.iter().any(|d| d.is_error())
            || self.output.trim_start().starts_with("[error]")
    }

    /// 给用户看的一句失败原因（诊断码优先，没有就退摘要 / 前缀文本）。
    ///
    /// UI 口径在 `tool_ui::error_text`（压成一行）；这条是唯一的判定来源。
    pub fn error_text(&self) -> Option<String> {
        let diagnostic = self.diagnostics.iter().find(|d| d.is_error());
        if let Some(diagnostic) = diagnostic {
            let mut text = diagnostic.message.clone();
            if let Some(code) = &diagnostic.code {
                text = format!("[{code}] {text}");
            }
            return Some(text);
        }
        if let Some(error) = self.summary.as_ref().and_then(|s| s.error.as_ref()) {
            return Some(error.clone());
        }
        let trimmed = self.output.trim_start();
        if trimmed.starts_with("[error]") {
            return Some(trimmed.trim_start_matches("[error]").trim().to_string());
        }
        None
    }

    /// 耗时（毫秒，含 park 整段）。顶层槽终态后从结果 entry 补（`tool_ui::duration_ms`
    /// 做那层 join），实时阶段先缺。
    pub fn duration_ms(&self) -> Option<u64> {
        self.summary.as_ref().and_then(|s| s.duration_ms)
    }
}

/// 一次权威快照。**整份替换**，不做增量合并（快照就是基线）。
///
/// 每一件都来自 `wire.md` §「首帧 snapshot」的表；缺的键在 `SseEvent` 里是
/// `None` / 空表，所以这里没有「有没有这一件」的二义：老引擎没有 = 空。
///
/// Desk-A1（#80）起**每一件都被读**：`session_state::SessionState::apply_snapshot`
/// 消费 live / tasks / submissions / documents / signals / context / envelope。
/// 不再有 `#[expect(dead_code, reason = "由 #80 消费")]` —— 那批豁免是「等 #80 来摘的
/// 提醒」（`坑.md` 2026-12-03 末条），接上之后摘掉。
#[derive(Debug, Clone, Default)]
pub struct SnapshotState {
    /// 快照的切点（`sessionId` + `seq`）。之后的帧 `seq` 只会更大（不保证 +1）。
    pub envelope: Envelope,
    /// 快照 entries 窗口（新的在前）：Desk-A7 的压缩摘要判定读它（`pi.compaction`
    /// 在不在窗口里 = 失败清不清）。
    pub entries: Vec<nous_engine::sse::SnapshotEntry>,
    /// 正在生成的半截消息（= `live.generation.message`）。
    pub generation: Option<nous_engine::sse::Generation>,
    /// 完整 `pi.live`。
    pub live: nous_engine::Live,
    /// 活的 `tasks`（`status != "terminal"`），id 升序。
    pub tasks: Vec<nous_engine::Task>,
    /// 还没收场的提交，id 升序 = 队列顺序。
    pub submissions: Vec<nous_engine::SubmissionEntry>,
    /// 会话作用域文档的当前值（`pi.inbox` / `pi.agent` …）。
    pub documents: Vec<nous_engine::DocumentValue>,
    /// 还没消费 / 没过期的等待键。
    pub signals: Vec<nous_engine::Signal>,
    /// 当前上下文起点与 reset / compaction 边界。
    pub context: Option<nous_engine::ContextBoundary>,
}

impl SnapshotState {
    /// run 还在跑吗（`pi.live.run` 有值）。**这不是「正在生成一条消息」** ——
    /// afterRun / onYield 的时候 run 在跑、消息已经收尾了。
    #[expect(dead_code, reason = "Desk-A2 / 审批门查询")]
    pub fn run_active(&self) -> bool {
        self.live.run.is_some()
    }

    /// run 的身份（= generation 的那个任务）。
    #[expect(dead_code, reason = "Desk-A2 查询")]
    pub fn run_id(&self) -> Option<i64> {
        self.live.run_id()
    }

    /// 这条会话此刻在等哪些 signal（`arrived:false` 的那些）。
    #[expect(dead_code, reason = "审批 / park 在 Desk-A4 / A5 消费")]
    pub fn waiting_signals(&self) -> impl Iterator<Item = &nous_engine::Signal> {
        self.signals.iter().filter(|signal| !signal.arrived)
    }
}

/// 一次权威重拉请求：为什么、以及这条帧的身份（日志与去重用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResyncRequest {
    /// 触发它的帧类型。
    pub event: String,
    pub session_id: Option<i64>,
    pub seq: Option<i64>,
}

/// 一帧的去重身份（Desk-A11 / #90 判据 5：重复帧按 durable id 锚去重）。
///
/// `#156` 的铁律：**同一份提交重放 = 逐字节相同的帧**，所以身份 = 会话 + 提交序 +
/// 事件类型 + 对象 id + 载荷指纹。不按到达顺序、不按正文（正文可能相同而提交不同）。
///
/// 为什么不能只拿 `(sessionId, seq)` 当键：一条提交可以产**多帧**（message_start +
/// 若干 message_update + message_end 同 seq），只按 seq 去重会把同提交的后续帧
/// 整条吞掉。对象 id + 载荷指纹把它们分开。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FrameKey {
    session: Option<i64>,
    seq: Option<i64>,
    seq_from: Option<i64>,
    /// 事件的 `type` 字面量。
    kind: String,
    /// 对象 durable id（`messageId` / `entryId` / `submissionId` / `taskId` / `callId`…）。
    /// 流式中还没有 id 的消息靠 seq + 载荷指纹分帧（见上）。
    object: Option<String>,
    /// 载荷指纹：区分同一提交里的多帧（delta 内容不同即不同帧）。
    payload: serde_json::Value,
}

/// 有界去重窗口。满了从最旧的丢 —— 内存封顶，代价是「很久以前的重复帧」不再被
/// 拦住（那时快照早就把基线换过一遍，重复帧拼上去也会被下一次快照纠正）。
#[derive(Debug)]
struct Dedup {
    seen: HashSet<FrameKey>,
    order: VecDeque<FrameKey>,
    capacity: usize,
}

impl Default for Dedup {
    fn default() -> Self {
        Self {
            seen: HashSet::new(),
            order: VecDeque::new(),
            capacity: DEDUP_WINDOW,
        }
    }
}

impl Dedup {
    fn check_and_remember(&mut self, key: FrameKey) -> bool {
        if !self.seen.insert(key.clone()) {
            return true;
        }
        self.order.push_back(key);
        if self.order.len() <= self.capacity {
            return false;
        }
        if let Some(oldest) = self.order.pop_front() {
            self.seen.remove(&oldest);
        }
        false
    }
}

/// 这一帧的去重身份；`None` = 不去重（快照 —— 它是替换基线，且重放一份一模一样的
/// 快照也可能是「重连后引擎没变」，丢了它 `run_settled` 这类通知就发不出去了）。
fn frame_key(frame: &nous_engine::Frame) -> Option<FrameKey> {
    if frame.is_snapshot() {
        return None;
    }
    let envelope = frame.envelope;
    let (kind, object, payload) = match &frame.event {
        SseEvent::MessageStart { message, message_id } => (
            "message_start".into(),
            message_id.clone(),
            message
                .as_ref()
                .map(|m| serde_json::json!({ "role": m.role }))
                .unwrap_or(serde_json::Value::Null),
        ),
        SseEvent::MessageUpdate { changes, message_id } => (
            "message_update".into(),
            message_id.clone(),
            serde_json::json!({ "changes": changes.iter().map(change_key).collect::<Vec<_>>() }),
        ),
        SseEvent::MessageEnd { entry, .. } => (
            "message_end".into(),
            entry.as_ref().and_then(entry_id_of),
            entry_payload(entry),
        ),
        SseEvent::EntryAppended { entry } => (
            "entry_appended".into(),
            entry.as_ref().and_then(entry_id_of),
            entry_payload(entry),
        ),
        SseEvent::Submission {
            record,
            submission_id,
            request_id,
        } => (
            "submission".into(),
            submission_id.as_ref().and_then(value_key),
            serde_json::json!({
                "record": {
                    "status": record.as_ref().and_then(|r| r.status.clone()),
                    "reason": record.as_ref().and_then(|r| r.reason.clone()),
                    "detail": record.as_ref().and_then(|r| r.detail.clone()),
                },
                "requestId": request_id,
            }),
        ),
        SseEvent::TaskFailed { message, task_id } => (
            "task_failed".into(),
            task_id.as_ref().and_then(value_key),
            serde_json::json!({ "message": message }),
        ),
        SseEvent::ToolExecutionStart {
            tool_call_id,
            tool_name,
            parent_call_id,
        } => (
            "tool_execution_start".into(),
            Some(tool_call_id.clone()),
            serde_json::json!({ "toolName": tool_name, "parentCallId": parent_call_id }),
        ),
        SseEvent::ToolExecutionUpdate { tool_call_id, output } => (
            "tool_execution_update".into(),
            Some(tool_call_id.clone()),
            output.clone().unwrap_or(serde_json::Value::Null),
        ),
        SseEvent::Snapshot(_) => return None,
        SseEvent::Other { type_name, payload } => (
            type_name.clone(),
            None,
            payload.clone(),
        ),
    };
    Some(FrameKey {
        session: envelope.session_id,
        seq: envelope.seq,
        seq_from: envelope.seq_from,
        kind,
        object,
        payload,
    })
}

/// 一条 change 的指纹（与 `frame_key` 同一套规矩：内容不同即不同帧）。
fn change_key(change: &nous_engine::Change) -> serde_json::Value {
    match change {
        nous_engine::Change::TextStart { content_index, block }
        | nous_engine::Change::ThinkingStart { content_index, block }
        | nous_engine::Change::ToolcallStart { content_index, block } => {
            serde_json::json!({
                "type": change.type_name(),
                "contentIndex": content_index,
                "block": block,
            })
        }
        nous_engine::Change::TextDelta { content_index, delta }
        | nous_engine::Change::ThinkingDelta { content_index, delta } => {
            serde_json::json!({
                "type": change.type_name(),
                "contentIndex": content_index,
                "delta": delta,
            })
        }
        nous_engine::Change::ToolcallDelta { content_index, delta } => {
            serde_json::json!({
                "type": change.type_name(),
                "contentIndex": content_index,
                "delta": delta,
            })
        }
        nous_engine::Change::Block { content_index, block } => serde_json::json!({
            "type": change.type_name(),
            "contentIndex": content_index,
            "block": block,
        }),
        nous_engine::Change::Message { message } => {
            serde_json::json!({ "type": change.type_name(), "message": message })
        }
        nous_engine::Change::Other { type_name, payload } => {
            serde_json::json!({ "type": type_name, "payload": payload })
        }
    }
}

/// 事件里 durable id 的字符串形态（数字 / 字符串都收；其余不猜）。
fn value_key(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Null => Some("null".into()),
        _ => None,
    }
}

/// `message_end` / `entry_appended` 那条 entry 的指纹（kind + extra 原样）。
fn entry_payload(entry: &Option<nous_engine::sse::KindEntry>) -> serde_json::Value {
    let Some(entry) = entry else {
        return serde_json::Value::Null;
    };
    let mut map = serde_json::Map::new();
    map.insert("kind".into(), serde_json::Value::String(entry.kind.clone()));
    for (key, value) in &entry.extra {
        map.insert(key.clone(), value.clone());
    }
    serde_json::Value::Object(map)
}

/// `message_end` / `entry_appended` 那条 entry 的 durable id（id 落在 extra 里）。
fn entry_id_of(entry: &nous_engine::sse::KindEntry) -> Option<String> {
    entry.extra.get("id").and_then(value_key)
}

#[derive(Clone, Default)]
pub struct Live(Arc<Mutex<LiveState>>);

impl Live {
    pub fn new() -> Self {
        Self::default()
    }

    /// 告诉这份 `Live` 它属于哪条会话（`start_stream` 建好之后调一次）。
    /// 之后信封 `sessionId` 对不上的帧整条丢弃。
    pub fn bind_session(&self, id: i64) {
        self.0.lock().unwrap().session = Some(id);
    }

    /// 开始新一轮：状态机、清工具卡，**不换 Arc**。
    ///
    /// 常连 SSE 的合帧循环靠 `Arc::ptr_eq` 认身份；`send()` 里如果直接
    /// `Live::new()`，循环会以为「换轮了」当场退场，新的一轮就再也没人合帧。
    ///
    /// round +1：旧 run 的迟到事件（重连竞态把它挤到新轮之后）到这里就被
    /// reducer 丢弃 —— **旧 run 的迟到事件不能改新 run**（#80 判据）。
    pub fn reset_round(&self) {
        let mut state = self.0.lock().unwrap();
        state.round += 1;
        state.state = SessionState::new(state.round);
        // 新一轮 = 从这一刻开始**等数据**（`stream_watch::frame_wait` 的短上限）。
        // 注意 `SessionState::new` 会把 `idle_snapshot` 清成 false：连接时那帧快照的
        // 「此刻没有生成」不能拿来给这一轮收尾（发了就可能有 run 了）。所以那一轮
        // 真的一帧都不来时，唯一能救的路是读流侧超时重连拿**新**快照 —— 这里
        // 就是那个判据的起点（2026-12-06 会话 139294 卡 16 分钟的那次）。
        state.expecting = true;
        state.tools.clear();
        state.tools_dirty = false;
        // `#79`：**重拉请求必须清**。它是「上一条流」里某帧的身份（`sessionId` + `seq`），
        // 留着的话下一轮第一帧就会拿一条陈旧的请求去断流重连 —— 白断一次。
        state.resync = None;
        // Desk-A11（#90）：**去重窗口同轮不清**。新一轮的 `message_start` 与上一轮
        // 逐字节相同（流式中都还没有 id），不清窗口的话新轮第一条就被当重放丢掉，
        // 界面永远停在旧轮的字上。旧轮的迟到帧由 round 号在 reducer 那边拦。
        state.dedup = Dedup::default();
        // 换一轮不清时间：目录按天分组靠它，清了会闪回「更早」。
        // 也不清 `snapshot`：它是**最近一次权威基线**，清掉只会让读它的人（状态机）
        // 看不到任何事实。新一轮的 run 由随后的帧 + 下一次快照校正。
    }

    /// 这一轮在不在等数据：**唯一的写入方**是 `reset_round`（置真）与 `app.rs`
    /// 的 16ms 循环（抄 `streaming`，结算后置假）。读流任务只读（`expecting`）。
    pub fn set_expecting(&self, on: bool) {
        self.0.lock().unwrap().expecting = on;
    }

    /// 这一轮在不在等数据（读流任务每取一帧之前问一次）。
    pub fn expecting(&self) -> bool {
        self.0.lock().unwrap().expecting
    }

    /// 这两份 `Live` 是不是**同一轮**（每次 `send()` 都会换一个新的）。
    ///
    /// 用来让上一轮遗留的 16ms 循环自己退场。踩过：旧循环还活着，它按自己的看门狗
    /// 把新一轮的 `streaming` 改成 false，界面就卡在「停止」和红条之间来回撕。
    pub fn same_round(&self, other: &Live) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }

    /// tokio 侧：吃一帧 SSE（事件体 + 信封）。**不许在这里碰 UI。**
    pub fn ingest_frame(&self, frame: &nous_engine::Frame) {
        let mut state = self.0.lock().unwrap();
        // 「线上还有东西来」的证据：进门就记，不管后面吃不吃得下。
        state.last_frame = Some(std::time::Instant::now());
        // 切会话之后旧会话的回包（重连竞态 / 重放帧）：身份对不上就整条丢弃。
        //
        // **「没有信封」不是「别的会话」**：老引擎（0.1.45 一类，contract 1）一帧都不带
        // `sessionId` —— 那是「这条流没有身份」，按 `wire.md` 的新旧矩阵退回按到达顺序
        // 处理。写成 `frame.session_id() != Some(bound)` 会把 `None` 判成不相等，
        // 于是旧引擎的**每一帧**（连首帧快照）都被丢掉：新 Desk 连旧引擎时正文、
        // 历史、收尾一个字都不动（2026-12-12 抓到的假「能跑」）。
        // 判据：`没有信封的帧不算别的会话` + 真产物 `compat_tests.rs`。
        if let Some(bound) = state.session
            && frame.session_id().is_some_and(|session| session != bound)
        {
            // 整条流一个字都不动时，用户看到的就是「不回复」—— 这条不是噪音，
            // 前 3 条 + 每 100 条打一行 warn，够定位又不刷屏（坑 242）。
            state.dropped_session += 1;
            if state.dropped_session <= 3 || state.dropped_session % 100 == 0 {
                log::warn!(
                    "不属于当前会话的帧（session {:?} != {bound}，type={}，累计 {}）：丢弃",
                    frame.session_id(),
                    frame.event.type_name(),
                    state.dropped_session
                );
            }
            return;
        }
        // 去重 / 重拉判定 / 搬运都在 `ingest_keyed`（`ingest` 裸事件那条共用）。
        self.ingest_keyed(&mut state, frame);
    }

    /// 信封校验 + 去重 + 重拉判定之后的搬运（`ingest_frame` / `ingest` 共用）。
    fn ingest_keyed(&self, state: &mut LiveState, frame: &nous_engine::Frame) {
        // Desk-A11（#90）判据 5：重复帧按 durable id 锚去重 —— 同一份提交重放 =
        // 逐字节相同的帧（#156），重放一个字都不能再吃一遍（字会翻倍、卡片会多一张）。
        // 快照不去重：它是替换基线，重放一份一模一样的快照也可能只是「重连后引擎没变」。
        //
        // 例外是 `message_start`：onYield 的第二段与第一段逐字节相同（流式中两条都
        // 还没有 id），但上一段**已定稿** = 新的一段，不是重放 —— 这时不丢（否则
        // 第二段不开新气泡，字会拼进第一段）。**但身份照样记进窗口** —— 不记的话
        // 这条之后的重放就再也对不上了。
        let is_new_segment = matches!(&frame.event, SseEvent::MessageStart { .. })
            && state.state.messages.last().is_none_or(|m| m.finalized);
        if let Some(key) = frame_key(frame) {
            let seen_before = state.dedup.check_and_remember(key.clone());
            if seen_before && !is_new_segment {
                state.dupes += 1;
                log::debug!(
                    "重复帧（type={} seq={:?} object={:?}）：丢弃",
                    frame.event.type_name(),
                    frame.seq(),
                    key.object
                );
                return;
            }
        }
        // 帧计数只记增量（快照是基线，不是流上的帧）；快照另有自己的账。
        if frame.is_snapshot() {
            state.snapshots += 1;
        } else {
            state.frames += 1;
            *state
                .frame_types
                .entry(frame.event.type_name().to_string())
                .or_insert(0) += 1;
        }
        // Desk-A8（#87）：`usage_changed` 只驱动软失效（`usage_dirty`），**不重连** ——
        // 它虽落在 `usage_` 关键族里，但账单屏软失效就够了，重连一次几十 KB 不值。
        let is_usage_changed = matches!(&frame.event, SseEvent::Other { type_name, .. } if type_name == "usage_changed");
        // 关键状态被一条我们看不懂的帧动过 → 让 UI 权威重拉（`#79` 判据 4）。
        // 认识的帧不走这里：它们已经落进强类型，消费方自己会处理。
        if frame.resync_policy() == ResyncPolicy::Refetch && !is_usage_changed {
            log::warn!(
                "看不懂的帧会改关键状态（type={} session={:?} seq={:?}）：请求权威重拉",
                frame.event.type_name(),
                frame.session_id(),
                frame.seq()
            );
            state.resync = Some(ResyncRequest {
                event: frame.event.type_name().to_string(),
                session_id: frame.session_id(),
                seq: frame.seq(),
            });
            state.dirty = true;
            return;
        }
        ingest_into(state, &frame.event, frame.envelope);
        // 引擎在轮内补的那帧快照（`run` 离场那一刻，`wire.md`「轮内终态信号」）
        // —— 这是「这一轮真的完了」的权威信号。只在这一轮还在等数据时记一行：
        // 订阅首帧、重连快照都别刷屏。
        if frame.is_snapshot() && state.expecting && state.state.idle_snapshot {
            log::info!(
                "引擎补帧：轮内快照，run 已离场（会话 {:?} seq {:?}）：这一轮该收场了",
                frame.session_id(),
                frame.seq()
            );
        }
    }

    /// 距离**上一帧到手**过了多久（一帧都没收到过 = `None`）。
    ///
    /// UI 看门狗用它判「这一轮是不是真的静了」：`drain` 有没有交付不算数 ——
    /// 帧在来就说明引擎在跑，哪怕这一拍没有可画的东西。
    pub fn silence(&self) -> Option<std::time::Duration> {
        self.0
            .lock()
            .unwrap()
            .last_frame
            .map(|at| at.elapsed())
    }

    /// 取走那条重拉请求（读流那只 tokio 任务用：它决定断开重连，取走之后不重复触发）。
    pub fn take_resync(&self) -> Option<ResyncRequest> {
        self.0.lock().unwrap().resync.take()
    }

    /// 从 UI 侧请求一次「断流重连拿新基线」（Desk-A5 修复）。
    ///
    /// 用途：老引擎轮内不补 `snapshot`，订阅那帧又是发送**之前**算的 —— 停止范围 /
    /// `abortRequested` / run 离场都看不见。读流任务在下一帧或下一个静默 tick 取走它，
    /// 走既有的重连循环（首帧新快照就是权威基线）。
    ///
    /// 已有一条在飞时不叠第二条：一次重连就够，叠了只是白断。
    pub fn request_resync(&self, reason: &str) {
        let mut state = self.0.lock().unwrap();
        if state.resync.is_none() {
            state.resync = Some(ResyncRequest {
                event: reason.to_string(),
                session_id: state.session,
                seq: state.state.last_seq,
            });
        }
    }

    /// 这一份 Live 吃过几帧快照（`SessionState::snapshots_applied` 的转发）。
    /// 发送时的读数就是「发送前基线」的分界线。
    pub fn snapshots_applied(&self) -> u64 {
        self.0.lock().unwrap().state.snapshots_applied()
    }

    /// Desk-A3（#82）：能力表变了 —— 审批中心能不能答（`signals` / `approvals`）跟着换。
    ///
    /// 判定只在 `capability.rs`（调用方递进来的是 [`SignalPolicy::from_caps`] 的产物），
    /// 这里只记「这份策略」并让视图失效。**默认全灰**：能力还没探到之前不许答。
    pub fn set_signal_policy(&self, policy: SignalPolicy) {
        let mut state = self.0.lock().unwrap();
        if state.approvals.set_policy(policy) {
            state.approvals_dirty = true;
            state.dirty = true;
        }
    }

    /// Desk-A3（#82）：点击 / 键盘 Action 的**唯一入口** —— 产出一份投递计划。
    ///
    /// 两道闸都在 `ApprovalCenter::submit` 里：相位（提交中 / 已答 / 只读）与值域
    /// （没值域就不许伪造答案）。过了才把相位推到「提交中」（防连点），UI / tokio
    /// 拿这份计划去打 `POST /v1/tasks/:id/signal`，回执走 [`Self::apply_gate_receipt`]。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "审批中心 UI（demo/desk-a3-approval 定案后接点击 / 键盘）")
    )]
    pub fn submit_gate(
        &self,
        identity: &GateKey,
        value: serde_json::Value,
    ) -> Result<SignalDelivery, SubmitError> {
        let mut state = self.0.lock().unwrap();
        let plan = state.approvals.submit(identity, value)?;
        state.approvals_dirty = true;
        state.dirty = true;
        Ok(plan)
    }

    /// Desk-A3（#82）：引擎回执 → 相位。`false` = 不认识的 `request_id`（迟到的回执）。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "审批中心 UI（demo/desk-a3-approval 定案后接投递回执）")
    )]
    pub fn apply_gate_receipt(&self, request_id: &str, outcome: ReceiptOutcome) -> bool {
        let mut state = self.0.lock().unwrap();
        let touched = state.approvals.on_receipt(request_id, outcome);
        if touched {
            state.approvals_dirty = true;
            state.dirty = true;
        }
        touched
    }

    /// 取走「这段时间吃过哪些帧」的直方图（次数降序），并清空。
    ///
    /// 与 [`Self::stats`] 分开：那份是累计账，这份按 60 秒窗口滚动，
    /// 才能看出「窗口里突然没有正文帧了」这一刻发生了什么（坑 242）。
    pub fn take_frame_types(&self) -> Vec<(String, u64)> {
        let mut state = self.0.lock().unwrap();
        let taken = std::mem::take(&mut state.frame_types);
        let mut out: Vec<(String, u64)> = taken.into_iter().collect();
        out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        out
    }

    /// Desk-A11 的性能账（判据：60 秒工具持续输出下记录帧数 / 内存）。
    /// 只读不取走 —— 每 60 秒打一行日志用，不触发任何请求。
    pub fn stats(&self) -> LiveStats {
        let state = self.0.lock().unwrap();
        LiveStats {
            frames: state.frames,
            snapshots: state.snapshots,
            dupes_dropped: state.dupes,
            session_dropped: state.dropped_session,
            round_dropped: state.dropped_round,
            tool_runs: state.tools.iter().filter(|run| !run.is_nested()).count(),
            tool_bytes: state
                .tools
                .iter()
                .filter(|run| !run.is_nested())
                .map(|run| run.output.len())
                .sum(),
            truncated: state.tools.iter().filter(|run| run.truncated).count(),
            nested_runs: state.tools.iter().filter(|run| run.is_nested()).count(),
            nested_bytes: state
                .tools
                .iter()
                .filter(|run| run.is_nested())
                .map(|run| run.output.len())
                .sum(),
        }
    }

    /// tokio 侧：吃一个事件（没有信封的老形状）。等价于 [`Self::ingest_frame`]。
    ///
    /// 老引擎不带 `sessionId` / `seq` 时走这条：身份是 `None`，行为一字不变
    /// （`wire.md` 的「新旧矩阵」：旧引擎缺信封不许让新 Desk 坏掉）。
    ///
    /// 生产路径现在都走 [`Self::ingest_frame`]（`EngineClient::events` 给的就是带信封的
    /// `Frame`）；这条留给「手上只有一个裸事件」的调用方与单测。
    #[cfg_attr(not(test), expect(dead_code, reason = "裸事件入口：生产走 ingest_frame，单测用这条"))]
    pub fn ingest(&self, event: &SseEvent) {
        let mut state = self.0.lock().unwrap();
        state.last_frame = Some(std::time::Instant::now());
        let frame = nous_engine::Frame::new(event.clone());
        self.ingest_keyed(&mut state, &frame);
    }

    /// 传输层断了（SSE 掉线 / 读超时 / 连不上）。**这不是「这一轮生成失败」**。
    ///
    /// 两条通道必须分开（`notes/engine.md` §7.4.2）：
    /// - 这一条：只记一句话给日志，**不写 error、不置 dirty** ——
    ///   红条与错误音只留给真的 `task_failed` / `submission.unanswered`，
    ///   否则「180 秒没数据断一下」会被说成「模型答挂了」，用户就去重试一个没坏的东西。
    /// - 连接状态本身（断没断 / 下次重连还有多久）归 `nous_engine::link` 那台状态机，
    ///   由 `app.rs` 的 `start_stream` 驱动；这里不存第二份。
    ///
    /// 断线时**状态不清**：重连回来引擎先推一帧 snapshot，状态机整份替换，
    /// 正在生成的字要能接上。
    pub fn note_transport(&self, why: &str) {
        log::warn!("SSE 传输层断开（不是这一轮失败，不出红条）：{why}");
    }

    /// UI 侧：有变化就把整份状态取走（状态机 + 攒下的通知 + 工具卡）。
    /// 没有就回 None。
    pub fn drain(&self) -> Option<Drained> {
        let mut state = self.0.lock().unwrap();
        if !state.dirty {
            return None;
        }
        state.dirty = false;
        let times = if state.times_dirty {
            state.times_dirty = false;
            Some(state.times.clone())
        } else {
            None
        };
        // Desk-A2 判据 10：工具表只在**变了**时克隆 —— 60 秒工具输出期间正文流
        // 每 16ms 一次 drain，不克隆的话每帧都在复制全部输出（内存带宽白烧）。
        let tools = if state.tools_dirty {
            state.tools_dirty = false;
            Some(state.tools.clone())
        } else {
            None
        };
        // Desk-A3（#82）：审批中心同理 —— 只在变了时克隆（不每 16ms 复制一遍待办）。
        let approvals = if state.approvals_dirty {
            state.approvals_dirty = false;
            Some(state.approvals.view())
        } else {
            None
        };
        // Desk-A10（#89）判据 1：`entry_appended` 增量 / 快照全量历史——「变了才给」，取走即清。
        let history = if state.history_dirty {
            state.history_dirty = false;
            Some(std::mem::take(&mut state.pending_history))
        } else {
            None
        };
        Some(Drained {
            state: state.state.clone(),
            notices: state.state.take_notices(),
            tools,
            times,
            usage_dirty: state.usage_dirty,
            approvals,
            history,
        })
    }

    /// 这一轮 run 已收下的 submission id（Desk-A10 / #89 历史对账用）。
    /// **只读一次状态机**，不另存一份。
    /// 发送收据回来时记一笔（我们自己提交的那条）—— 见
    /// `SessionState::note_submission` 为什么不能等快照。
    pub fn note_submission(&self, id: Option<i64>, request_id: &str) {
        self.0.lock().unwrap().state.note_submission(id, request_id);
    }

    pub fn placed_inputs(&self) -> Vec<i64> {
        self.0.lock().unwrap().state.placed_inputs()
    }

    /// 当前上下文起点（`snapshot.context.startEntryId`，Desk-A6 / #85）。
    /// Desk-A6R2（#94）：目录拿它画「起点之前」的灰段 —— **不另存一份边界**。
    pub fn context_start_entry_id(&self) -> Option<i64> {
        self.0.lock().unwrap().state.context_start_entry_id()
    }

    /// 引擎队列（Desk-A4 / #83）：`pi.inbox` 数组序 + 按 id 关联的 submission。
    ///
    /// `None` = 这一帧的快照里**没有** `pi.inbox` 文档（部署引擎的 faux 就不写它）——
    /// 调用方不许把它当成「队列是空的」，两种事要说不同的话（`delivery.rs` 的
    /// `queue #1` vs `排到下一轮`）。顺序不重排（`inbox.rs` 硬规矩 1）。
    pub fn inbox_queue(
        &self,
    ) -> Option<Vec<(nous_engine::InboxItem, Option<SubmissionState>)>> {
        let state = self.0.lock().unwrap();
        state.state.inbox.as_ref()?;
        Some(state.state.inbox_queue())
    }

    /// Desk-A7（#86）：历史加载里见到一条 `pi.compaction` 摘要 —— 更新观察状态
    /// （清失败用；只增不减，旧帧不复活已清的失败）。
    ///
    /// 为什么在 `Live` 而不是 UI：`CompactionState` 住在共享状态机里（一个会话一份），
    /// UI 手上那份是克隆 —— 在 UI 上补一刀只改本地，下一次 drain 就被覆盖回去。
    pub fn observe_compaction_summary(&self, entry_id: i64) {
        let mut state = self.0.lock().unwrap();
        state.state.observe_compaction_summary(entry_id);
        // 补出来的变化要让下一次 `drain` 把新视图交给 UI。
        state.dirty = true;
    }

    /// 前台错误（4xx 发件失败等「这一轮没起来」）：走状态机的 `fail_round`
    /// （红条 + 本轮收场），由下一次 `drain` 取走。
    pub fn fail(&self, message: String) {
        let mut state = self.0.lock().unwrap();
        state.state.fail_round(message);
        state.dirty = true;
    }
}

/// `#79` + `#80`：这一份是「协议层 → UI 线程」的交接形状。
///
/// `state` 是归好账的会话状态（`streaming` 门、红条、完成音、重拉历史的判据都从它读）；
/// `notices` 是这一帧**新归账**的变化（16ms 合帧只负责把它们交给 GPUI，
/// 不在 UI render 里推业务状态 —— #80 判据 11）。
/// 重同步（`resync`）不走这里 —— 它由读流那只 tokio 任务直接 `take_resync()` 取走
/// （`app.rs`），若也从 `Drained` 取会两边抢、把请求吞掉。
pub struct Drained {
    /// 归好账的会话状态（整份克隆；只在 dirty 时克隆一次）。
    pub state: SessionState,
    /// 这一帧新归账的变化（run 收场 / 前台失败 / 后台任务失败）。
    pub notices: UiNotices,
    /// 这一轮调过的工具卡（Desk-A2 画时间线）。
    pub tools: Option<Vec<ToolRun>>,
    /// 首帧时间戳有没有变（变了就把整张表递给 UI，目录重算一次）。
    pub times: Option<HashMap<String, i64>>,
    /// `usage_changed` 事件到过（Desk-A8 / #87 判据 5）。UI 据此软失效用量缓存，
    /// 不主动拉全量、不重建六屏。
    pub usage_dirty: bool,
    /// Desk-A3（#82）：审批中心变了才给的只读视图（待办 / 结算 / 拒绝 / 通知）。
    /// `None` = 没变（不重画、不重复弹通知）。
    pub approvals: Option<ApprovalView>,
    /// Desk-A10（#89）：这次 drain 要并进历史的条目（`entry_appended` 增量 +
    /// 重连快照的全量，旧的在前）。UI 按 durable id 幂等合并，**不整份替换**
    /// （整份替换会吞掉本地乐观气泡 / 正在显示的历史）。
    pub history: Option<Vec<Entry>>,
}

/// Desk-A11（#90）的性能账：帧数 / 去重命中 / 工具卡内存。只读不取走。
#[derive(Debug, Clone, Copy, Default)]
pub struct LiveStats {
    /// 吃进的增量帧数（快照除外）。
    pub frames: u64,
    /// 吃进的快照帧数（首帧基线 + 引擎轮内补的「run 离场」帧）。
    pub snapshots: u64,
    /// 去重窗口命中的重复帧数。
    pub dupes_dropped: u64,
    /// 信封 `sessionId` 对不上而丢掉的帧数（诊断）。
    pub session_dropped: u64,
    /// round 对不上而丢掉的帧数（诊断，理论上恒为 0）。
    pub round_dropped: u64,
    /// 这一轮攒了几张工具卡。
    pub tool_runs: usize,
    /// 工具卡正文总字节（内存上限在 `MAX_TOOL_OUTPUT`）。
    pub tool_bytes: usize,
    /// 正文被截断的工具卡数。
    pub truncated: usize,
    /// 嵌套工具现场（不画卡，但正文增量累加着）。
    pub nested_runs: usize,
    /// 嵌套工具正文总字节。
    pub nested_bytes: usize,
}

/// 快照里的 entry（新的在前的那份形状）→ 历史 `Entry`。
///
/// `SnapshotEntry` 把 `model` 单列、其余 flatten 进 `extra`；`Entry` 是
/// `GET /v1/entries` 的形状（`id` / `kind` / `text` / `parent` + 其余 extra）。
fn entry_of_snapshot(entry: &nous_engine::sse::SnapshotEntry) -> Entry {
    let mut extra = entry.extra.clone();
    extra.insert(
        "model".into(),
        serde_json::Value::Array(entry.model.clone()),
    );
    Entry {
        id: entry.id.clone(),
        kind: entry.kind.clone(),
        text: entry
            .extra
            .get("text")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        parent: entry
            .extra
            .get("parent")
            .cloned()
            .filter(|value| !value.is_null()),
        extra,
    }
}

/// `entry_appended` 的 `KindEntry`（kind 单列、其余 flatten）→ 历史 `Entry`。
///
/// ⚠ `entry_appended` 发的是**库里的原始 record**（`project.rs::entry_events`
/// `serde_json::to_value(entry)`），不是 `/v1/entries` 的投影：正文在 `model` 里、
/// 父指针叫 `head`，没有现成的 `text` / `parent`。这里按 `storage::entry_text`
/// 的同一条规则取最后一条 model 消息的正文；取不到就是空（不编）。
fn entry_of_kind(entry: &nous_engine::sse::KindEntry) -> Entry {
    let model_text = entry
        .extra
        .get("model")
        .and_then(model_text)
        .or_else(|| entry.extra.get("text").and_then(serde_json::Value::as_str).map(str::to_owned));
    Entry {
        id: entry
            .extra
            .get("id")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        kind: entry.kind.clone(),
        text: model_text,
        parent: entry
            .extra
            .get("parent")
            .or_else(|| entry.extra.get("head"))
            .cloned()
            .filter(|value| !value.is_null()),
        extra: entry.extra.clone(),
    }
}

/// 原始 record 的 `model[].content` → 正文（与引擎 `entry_text` 同一口径：
/// `content` 可以是字符串，也可以是 `[{type:"text",text}]` 段落数组）。
fn model_text(model: &serde_json::Value) -> Option<String> {
    let content = model
        .as_array()?
        .last()?
        .get("content")?;
    Some(match content {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(serde_json::Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    })
}

/// 真正的「帧 → 状态」搬运。**不碰 UI、不碰 IO。**
///
/// 快照走 `SnapshotState`（整份基线交给状态机）；增量事件直接喂状态机。
/// 拆成自由函数是为了让 `ingest`（没有信封的老形状）与 `ingest_frame`（信封）
/// 共用同一份语义 —— 两份实现迟早漂成「带信封的那条不更新状态机」。
fn ingest_into(state: &mut LiveState, event: &SseEvent, envelope: Envelope) {
    // 工具时间线（Desk-A2 #81）：按 durable callId 幂等归账。
    // （状态机不重复存一份 —— `apply_event` 对工具事件回 false。）
    match event {
        SseEvent::ToolExecutionStart {
            tool_call_id,
            tool_name,
            parent_call_id,
        } => apply_tool_start(state, tool_call_id, tool_name.as_deref(), parent_call_id.as_deref()),
        SseEvent::ToolExecutionUpdate { tool_call_id, output } => {
            apply_tool_update(state, tool_call_id, output.as_ref())
        }
        _ => {}
    }
    match event {
        SseEvent::Snapshot(snapshot) => {
            let entries = &snapshot.entries;
            let (generation, live, tasks) = (&snapshot.generation, &snapshot.live, &snapshot.tasks);
            let (submissions, documents) = (&snapshot.submissions, &snapshot.documents);
            let (signals, context) = (&snapshot.signals, &snapshot.context);
            // 快照里的全量历史带着 `model[].timestamp`。只取时间，不取正文 ——
            // 历史的真相仍是 GET /v1/entries。
            let mut times = HashMap::new();
            for e in entries {
                if let Some(ts) = e.timestamp() {
                    times.insert(crate::session_nav::entry_key(&e.id), ts);
                }
            }
            if !times.is_empty() || !state.snapshot_seen {
                state.times = times;
                state.snapshot_seen = true;
                state.times_dirty = true;
            }
            // `#79`：快照是**替换基线**。整份换掉 —— 不做增量合并，那是「叠加」，
            // 重连之后会留下上一份基线里的死对象（已经收场的 task / 已经投过的 signal）。
            let baseline = SnapshotState {
                envelope,
                entries: entries.clone(),
                generation: generation.clone(),
                live: live.clone().unwrap_or_default(),
                tasks: tasks.clone(),
                submissions: submissions.clone(),
                documents: documents.clone(),
                signals: signals.clone(),
                context: context.clone(),
            };
            state.snapshot = Some(baseline.clone());
            // Desk-A10（#89）判据 1 / 6：重连拿到的快照里可能带着断线期间落库的
            // entry（别的客户端写入 / 工具结果）。**并进历史**（按 id 幂等），
            // 不凭它整份替换 —— 替换会吞掉本地乐观气泡与正在显示的历史。
            // 快照是新的在前，历史要旧的在前。
            state.pending_history = entries.iter().rev().map(entry_of_snapshot).collect();
            state.history_dirty = !state.pending_history.is_empty();
            // 状态机整份替换（run / submission / task / inbox / 等待键 / 边界）。
            state.state.apply_snapshot(&baseline);
            // Desk-A2（#81）：工具时间线从快照整份恢复 —— 重连 / Desk 重启后
            // 顶层与嵌套调用都在（含还在 sleeping / waiting 的），同 callId 幂等。
            restore_tools(state, &baseline);
            // Desk-A3（#82）：审批中心只从这份快照归账（`tasks[].state.signals` 是
            // 唯一的待办来源）。工具卡先恢复好了，gate 才能借它拿到实参 / 工具名。
            let session = state.session;
            state.approvals_dirty |= state.approvals.apply_snapshot(session, &baseline, &state.tools);
            state.dirty = true;
        }
        _ => {
            // Desk-A8（#87）判据 5：`usage_changed` 只驱动软失效（`usage_dirty`），
            // 不拉全量、不重建六屏。
            if let SseEvent::Other { type_name, .. } = event {
                if type_name == "usage_changed" {
                    state.usage_dirty = true;
                    state.dirty = true;
                    return;
                }
            }
            // Desk-A2（#81）票点 9：模型原参数从 assistant 的 toolcall 块进卡 ——
            // beforeTool 改写参数时，展示层拿它跟实参对照，不让审批核对错对象。
            if let SseEvent::MessageUpdate { changes, .. } = event {
                capture_model_arguments(state, changes);
            }
            // Desk-A10（#89）判据 1：`entry_appended` 真正进历史（别的标签页 /
            // 客户端写入的事实不能靠下一次重连才出现）。状态机不存第二份。
            if let SseEvent::EntryAppended { entry } = event
                && let Some(entry) = entry.as_ref()
            {
                state.pending_history.push(entry_of_kind(entry));
                state.history_dirty = true;
                state.dirty = true;
            }
            // 老轮的迟到事件由 reducer 那只 guard 挡；这里把「挡了几条」也记下来 ——
            // 挡太多就是「帧全到、界面不动」的形状，日志里得看得见（坑 242）。
            if state.round != state.state.round() {
                state.dropped_round += 1;
            }
            if state.state.apply_event(event, state.round) {
                state.dirty = true;
            }
        }
    }
}

// ── Desk-A2（#81）：工具时间线 reducer ──────────────────────────────
//
// 三条入口（`tool_execution_start` / `tool_execution_update` / 快照）全按 durable
// callId 幂等归账：同 id 重复事件不新增卡片、不重复累加正文。
// 终态不从 `tool_execution_end` 帧读 —— 上游 Nous main（#156 之后）**不发**那个帧
// （`nous-wire` 明确不抄它），终态事实在快照 `live.tools[].status` / `entry` /
// 诊断里；万一将来引擎发了，它落「未知关键帧」→ 权威重拉 → 快照恢复照样对。

/// `tool_execution_start`：幂等开卡（同 callId 重复 start 不新增卡片）。
fn apply_tool_start(
    state: &mut LiveState,
    tool_call_id: &str,
    tool_name: Option<&str>,
    parent_call_id: Option<&str>,
) {
    let nested = parent_call_id.is_some();
    if let Some(run) = state.tools.iter_mut().find(|run| run.id == tool_call_id) {
        // 同 id 重复 start：只补名字（start 可能先于任何带名字的帧）——
        // 状态不动：状态归快照，不按到达顺序猜。
        if tool_name.is_some_and(|_| run.name == "工具") {
            run.name = tool_name.unwrap().to_string();
        }
        if nested != run.is_nested() {
            log::warn!("callId={tool_call_id} 的嵌套标记前后不一致（重放与首帧不同）：按已有卡不动");
        }
        return;
    }
    if state.tools.len() >= MAX_TOOL_RUNS {
        log::warn!(
            "工具卡超过 {MAX_TOOL_RUNS} 张（callId={tool_call_id}，嵌套={nested}）：不再开新卡，\
             正文归历史（Desk-A11 判据 9：内存封顶）"
        );
        return;
    }
    state.tools.push(ToolRun {
        id: tool_call_id.to_string(),
        name: tool_name.unwrap_or("工具").to_string(),
        status: "running".to_string(),
        parent_call_id: parent_call_id.map(str::to_string),
        parent_task_id: None,
        task_id: None,
        model_arguments: None,
        arguments: None,
        output: String::new(),
        summary: None,
        details: None,
        diagnostics: Vec::new(),
        entry: None,
        started_at: None,
        seen_at: Some(now_ms()),
        unoffered: false,
        park_deadline: None,
        park_signals: Vec::new(),
        park_on: Vec::new(),
        park_policy: None,
        park_phase: None,
        dropped_bytes: None,
        dropped_lines: None,
        truncated: false,
    });
    state.dirty = true;
    state.tools_dirty = true;
}

/// `tool_execution_update`：`set` 覆盖、`append` 追加 —— **严格分家**（票面硬伤：
/// `set` 曾被一律 `push_str` 成 append）。覆盖、清空（`set: ""`）、乱序迟到帧
/// 都按到达序应用；真相以快照为准（同提交重放逐字节相同帧，去重窗口已挡）。
fn apply_tool_update(
    state: &mut LiveState,
    tool_call_id: &str,
    output: Option<&serde_json::Value>,
) {
    let Some(output) = output else { return };
    // 外壳未钉死（上游两种都发过）：`set` 键优先（覆盖语义），其次 `append`；
    // 裸字符串按追加收（最保守的解读）。认不出来的形状记一行日志，不猜。
    let action = output
        .get("set")
        .and_then(Value::as_str)
        .map(|set| (ToolUpdateKind::Set, set.to_string()))
        .or_else(|| {
            output
                .get("append")
                .and_then(Value::as_str)
                .map(|append| (ToolUpdateKind::Append, append.to_string()))
        })
        .or_else(|| output.as_str().map(|text| (ToolUpdateKind::Append, text.to_string())));
    let Some((kind, text)) = action else {
        log::debug!("认不出来的工具输出外壳（callId={tool_call_id}）：{output}");
        return;
    };
    state.dirty = true;
    state.tools_dirty = true;

    let run = match state.tools.iter_mut().find(|run| run.id == tool_call_id) {
        Some(run) => run,
        // start 没见过的调用（漏帧 / 快照之后迟到）：懒开卡 —— 静默丢会让
        // 「输出有、正文无」的时间线对不上账。
        None => {
            apply_tool_start(state, tool_call_id, None, None);
            state.tools.iter_mut().find(|run| run.id == tool_call_id).unwrap()
        }
    };
    apply_tool_output(run, kind, &text);
}

/// 一次输出应用到一张卡（封顶逻辑只有这一处，顶层 / 嵌套共用）。
fn apply_tool_output(run: &mut ToolRun, kind: ToolUpdateKind, text: &str) {
    if run.truncated {
        return;
    }
    match kind {
        ToolUpdateKind::Set => {
            // 覆盖：`set: ""` 是清空，不是「追加一个空串」。
            if text.len() > MAX_TOOL_OUTPUT {
                run.output = text[..MAX_TOOL_OUTPUT].to_string();
                run.truncated = true;
                log::warn!(
                    "工具卡正文 set 后超过 {MAX_TOOL_OUTPUT} 字节（callId={}）：截断",
                    run.id
                );
            } else {
                run.output = text.to_string();
            }
        }
        ToolUpdateKind::Append => {
            if run.output.len() + text.len() > MAX_TOOL_OUTPUT {
                run.truncated = true;
                log::warn!(
                    "工具卡正文超过 {MAX_TOOL_OUTPUT} 字节（callId={}）：截断，后续增量不再累加",
                    run.id
                );
                return;
            }
            run.output.push_str(text);
        }
    }
    // 已 done 的卡收到迟到增量：正文照样收（乱序帧按到达序应用），
    // **状态不许降级回 running** —— 终态事实归快照。
    if run.status != "done" {
        run.status = if run.is_error() { "error".to_string() } else { "running".to_string() };
    }
}

/// 快照整份恢复工具时间线（Desk-A2 判据 8：重连 / Desk 重启后顶层与嵌套都在）。
///
/// **只动快照里在场的卡**：缺席的卡留着 —— 它们属于已收场的轮次（`live.tools`
/// 跟着结束的轮一起清），或者父工具已收场的嵌套卡（结果不在 entry 里，冻结
/// 最后一次正文，不许凭空消失）。在场卡按 callId upsert：状态、entry、诊断、
/// 参数、park 事实整份换；`done` 槽没有 output，**不许清掉已累积的正文**。
fn restore_tools(state: &mut LiveState, snap: &SnapshotState) {
    // park 事实：任务 id → 在等什么（sleeping 的 `until` / waiting 的依赖 /
    // checkpoint 的相位都在任务 state 里）。
    let mut parks: HashMap<i64, ParkFacts> = HashMap::new();
    for task in &snap.tasks {
        if task.kind.as_deref() == Some("pi.tool") {
            let state = task.state.as_ref();
            parks.insert(
                task.id,
                ParkFacts {
                    deadline: state.and_then(|s| s.until),
                    signals: task
                        .waiting()
                        .iter()
                        .map(|signal| (signal.signal.clone(), signal.key.clone()))
                        .collect(),
                    on: state.map(|s| s.on.clone()).unwrap_or_default(),
                    policy: state.and_then(|s| s.policy.clone()),
                    phase: state
                        .and_then(|s| s.checkpoint.as_ref())
                        .and_then(|checkpoint| checkpoint.get("phase"))
                        .and_then(Value::as_str)
                        .map(str::to_string),
                },
            );
        }
    }

    let mut changed = false;
    for slot in &snap.live.tools {
        changed |= upsert_top_tool(state, slot, &parks, snap);
    }
    for slot in &snap.live.nested_tools {
        changed |= upsert_nested_tool(state, slot, &parks, snap);
    }
    if changed {
        state.tools_dirty = true;
    }
}

/// 顶层槽 → 条目 → upsert。
fn upsert_top_tool(
    state: &mut LiveState,
    slot: &nous_engine::sse::ToolSlot,
    parks: &HashMap<i64, ParkFacts>,
    snap: &SnapshotState,
) -> bool {
    upsert_card(state, slot_to_run(slot, parks, snap))
}

/// 嵌套槽走同一条 upsert（类型不同、归账同路）。
fn upsert_nested_tool(
    state: &mut LiveState,
    slot: &nous_engine::sse::NestedTool,
    parks: &HashMap<i64, ParkFacts>,
    snap: &SnapshotState,
) -> bool {
    upsert_card(state, nested_to_run(slot, parks, snap))
}

/// 顶层槽 → 条目。模型发起的调用没有 `arguments`（在 assistant entry 里）——
/// 实际执行参数从任务 `input.arguments` 补（beforeTool 改写后的那份）。
fn slot_to_run(
    slot: &nous_engine::sse::ToolSlot,
    parks: &HashMap<i64, ParkFacts>,
    snap: &SnapshotState,
) -> ToolRun {
    let park = ParkFacts::of(parks, slot.task_id);
    ToolRun {
        id: slot.call_id.clone(),
        name: slot.name.clone().unwrap_or_else(|| "工具".into()),
        status: slot.status.clone().unwrap_or_else(|| "running".into()),
        parent_call_id: None,
        parent_task_id: None,
        task_id: slot.task_id,
        model_arguments: None,
        arguments: slot.arguments.clone().or_else(|| {
            slot.task_id.and_then(|id| {
                snap.tasks
                    .iter()
                    .find(|t| t.id == id)
                    .and_then(|task| task.input.as_ref().and_then(|input| input.get("arguments").cloned()))
            })
        }),
        output: slot
            .output
            .as_ref()
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_default(),
        summary: slot.summary.clone(),
        details: slot.details.clone(),
        diagnostics: slot.diagnostics.clone().unwrap_or_default(),
        entry: slot.entry,
        started_at: task_started_at(snap, slot.task_id),
        seen_at: None,
        unoffered: slot.unoffered,
        park_deadline: park.deadline,
        park_signals: park.signals,
        park_on: park.on,
        park_policy: park.policy,
        park_phase: park.phase,
        dropped_bytes: slot.dropped_bytes,
        dropped_lines: slot.dropped_lines,
        truncated: false,
    }
}

/// 嵌套槽 → 条目（自带 `arguments` = 实际执行的实参；父关系两级身份）。
fn nested_to_run(
    slot: &nous_engine::sse::NestedTool,
    parks: &HashMap<i64, ParkFacts>,
    snap: &SnapshotState,
) -> ToolRun {
    let park = ParkFacts::of(parks, slot.task_id);
    ToolRun {
        id: slot.call_id.clone(),
        name: slot.name.clone().unwrap_or_else(|| "工具".into()),
        status: slot.status.clone().unwrap_or_else(|| "running".into()),
        parent_call_id: slot.parent_call_id.clone(),
        parent_task_id: slot.parent_task_id,
        task_id: slot.task_id,
        model_arguments: None,
        arguments: slot.arguments.clone(),
        output: slot
            .output
            .as_ref()
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_default(),
        summary: slot.summary.clone(),
        details: slot.details.clone(),
        diagnostics: slot.diagnostics.clone().unwrap_or_default(),
        entry: None,
        started_at: task_started_at(snap, slot.task_id),
        seen_at: None,
        unoffered: false,
        park_deadline: park.deadline,
        park_signals: park.signals,
        park_on: park.on,
        park_policy: park.policy,
        park_phase: park.phase,
        dropped_bytes: slot.dropped_bytes,
        dropped_lines: slot.dropped_lines,
        truncated: false,
    }
}

/// 按 callId upsert：同 id 整份换事实（状态 / entry / 诊断 / 参数 / summary），
/// **正文只在快照带的时候换** —— 终态槽没有 output，冻结已累积的值。
/// 缺席的卡不动（已收场轮次 / 父已收场的嵌套）。
fn upsert_card(state: &mut LiveState, card: ToolRun) -> bool {
    match state.tools.iter_mut().find(|run| run.id == card.id) {
        Some(existing) => {
            let frozen = existing.output.clone();
            let was_truncated = existing.truncated;
            let snapshot_output = card.output.clone();
            // 时刻只补不丢：快照里没带这条任务时，已记下的开始 / 观测时刻留住。
            let started_at = card.started_at.or(existing.started_at);
            let seen_at = card.seen_at.or(existing.seen_at);
            *existing = card;
            existing.started_at = started_at;
            existing.seen_at = seen_at;
            // 快照没带 output（终态槽）→ 冻结累积值；带了 → 以快照为准（权威）。
            existing.output = if snapshot_output.is_empty() && !frozen.is_empty() {
                frozen
            } else {
                snapshot_output
            };
            // 截断位只涨不降：快照槽不带这个键，旧卡的截断位不许被抹掉。
            existing.truncated = was_truncated || existing.truncated;
            true
        }
        None => {
            if state.tools.len() >= MAX_TOOL_RUNS {
                log::warn!(
                    "快照恢复的工具卡超过 {MAX_TOOL_RUNS} 张（callId={}）：不再开新卡",
                    card.id
                );
                return false;
            }
            state.tools.push(card);
            true
        }
    }
}

/// 模型原参数（assistant 的 toolcall 块 → 卡）：`beforeTool` 改写参数时，
/// 展示层拿它跟 [`ToolRun::arguments`]（实参）对照 —— **不让审批核对错对象**
/// （Desk-A2 票点 9）。只在第一次见到时填（模型原参数不中途变）。
fn capture_model_arguments(state: &mut LiveState, changes: &[Change]) {
    for change in changes {
        let Change::ToolcallStart { block, .. } = change else { continue };
        let Some(block) = block else { continue };
        let Some(call_id) = block.get("toolCallId").and_then(Value::as_str) else {
            continue;
        };
        if let Some(run) = state.tools.iter_mut().find(|run| run.id == call_id) {
            // 只在第一次见到时填（模型原参数不中途变）；clone 是为了不从借用里 move。
            run.model_arguments = run.model_arguments.clone().or_else(|| block.get("arguments").cloned());
        }
    }
}

/// `set` / `append` 的严格分家（票面硬伤修复的那一刀）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolUpdateKind {
    /// `output.set`：整段覆盖（`""` = 清空）。
    Set,
    /// `output.append`：追加。
    Append,
}

/// Desk-A2（#81）历史重建：一串历史 entry → 这一轮工具调用的 `ToolRun`。
///
/// 为什么要这一层：`live_tools` 只活在内存里的**当前轮**，收场 / 换会话 / 重启就没了 ——
/// 那时一轮工具会退回「每个结果一张小卡」，A2 在历史里等于不存在（2026-12-17 真机）。
/// 所以历史按**结果 entry** 反推同一份 [`ToolRun`]，卡片渲染只认这一份形状，
/// 实时与历史共用一套画法（`app.rs::tools_round`）。
///
/// 只用引擎给过的事实：
/// - 名字 / `isError` / `durationMs` / callId ← `pi.tool-result` 的 `model[0]`（`history::tool_fact`）
/// - 实参 ← assistant entry 里同 callId 的 `toolCall` 块（模型发的那份）
/// - 开始时刻 ← 结果 entry 的 `timestamp - durationMs`（两个真值相减，不编）
/// - 嵌套 ← callId 带 `/`（durable 的两级身份，`history::tool_fact.nested`），父 id 取前缀
pub fn history_runs(entries: &[nous_engine::types::Entry]) -> Vec<ToolRun> {
    let args = crate::history::tool_arguments(entries);
    let mut out: Vec<ToolRun> = Vec::new();
    for entry in entries {
        let Some(fact) = crate::history::tool_fact(entry) else {
            continue;
        };
        let Some(id) = fact.call_id.clone() else {
            continue;
        };
        let dur = fact.duration_ms.map(|ms| ms.max(0) as u64);
        let finished = crate::history::entry_time(entry);
        let started_at = finished.map(|at| at - dur.unwrap_or(0) as i64);
        let text = entry.text.clone().unwrap_or_default();
        out.push(ToolRun {
            id: id.clone(),
            name: fact.name.clone().unwrap_or_else(|| "工具".into()),
            // 历史里的结果 entry 只有两个结局：成功 / 这次调用失败（不是整轮失败）。
            status: if fact.is_error { "blocked".into() } else { "done".into() },
            parent_call_id: fact
                .nested
                .then(|| id.rsplit_once('/').map(|(parent, _)| parent.to_string()))
                .flatten(),
            parent_task_id: None,
            task_id: None,
            model_arguments: args.get(&id).cloned(),
            arguments: args.get(&id).cloned(),
            output: text.clone(),
            summary: Some(nous_engine::sse::NestedToolSummary {
                is_error: fact.is_error,
                duration_ms: dur,
                usage: None,
                error: fact.is_error.then(|| text.clone()).filter(|t| !t.is_empty()),
                extra: Default::default(),
            }),
            details: None,
            diagnostics: Vec::new(),
            // Desk fork：反推出来的这一份也要知道「自己是哪条结果 entry」——
            // 分叉点就是它（`tool_fork_chip` 靠这个值决定有没有入口）。
            entry: entry.id.as_i64(),
            started_at,
            seen_at: None,
            unoffered: false,
            park_deadline: None,
            park_signals: Vec::new(),
            park_on: Vec::new(),
            park_policy: None,
            park_phase: None,
            dropped_bytes: None,
            dropped_lines: None,
            truncated: false,
        });
    }
    out
}

/// 任务 id → 开始时刻（epoch 毫秒）。快照的 `tasks[]` 里有 `startedAt`，
/// 工具槽只带 `taskId`：对上就是引擎真相，对不上就是 `None`（不编）。
fn task_started_at(snap: &SnapshotState, task_id: Option<i64>) -> Option<i64> {
    let id = task_id?;
    snap.tasks
        .iter()
        .find(|task| task.id == id)
        .and_then(nous_engine::Task::started_at)
}

/// 现在（epoch 毫秒）。只给「desk 观测到 start 帧」那种本地时刻用。
fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

// 测试名用中文写：读起来就是那句断言。非 snake_case 的告警在这里关掉。
#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use crate::session_state::GenerationPhase;
    use nous_engine::{Change, SseEvent};

    fn text_delta(index: usize, delta: &str) -> SseEvent {
        SseEvent::MessageUpdate {
            message_id: None,
            changes: vec![Change::TextDelta {
                content_index: index,
                delta: delta.into(),
            }],
        }
    }

    /// 构造一帧最小快照（`#79` 之后 `Snapshot` 有九个字段；测试只关心其中两三个）。
    fn snapshot(
        live: Option<nous_engine::Live>,
        tasks: Vec<nous_engine::Task>,
        submissions: Vec<nous_engine::SubmissionEntry>,
    ) -> SseEvent {
        SseEvent::Snapshot(Box::new(nous_engine::Snapshot {
            live,
            tasks,
            submissions,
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

    fn assistant_end() -> SseEvent {
        SseEvent::MessageEnd {
            entry: Some(nous_engine::sse::KindEntry {
                kind: "pi.assistant".into(),
                extra: Default::default(),
            }),
            message_id: None,
        }
    }

    /// 吃一帧（带信封的生产路径）。
    fn feed(live: &Live, event: SseEvent, seq: i64) {
        live.ingest_frame(&nous_engine::Frame::with_envelope(
            event,
            nous_engine::Envelope {
                session_id: Some(1),
                seq: Some(seq),
                seq_from: None,
            },
        ));
    }

    #[test]
    fn 文字按_delta_累加_取走之后不再重复给() {
        let live = Live::new();
        live.ingest(&assistant_start());
        live.ingest(&text_delta(0, "你"));
        live.ingest(&text_delta(0, "好"));

        let d1 = live.drain().expect("有变化就该给");
        assert_eq!(d1.state.open_message().unwrap().text(), "你好");
        // UI 每 16ms 取一次：没新内容就回 None，别让 UI 白重绘。
        assert!(live.drain().is_none(), "第二次 drain 应该是 None");
    }

    #[test]
    fn 多个_contentIndex_按序拼接() {
        let live = Live::new();
        live.ingest(&assistant_start());
        live.ingest(&text_delta(1, "后半"));
        live.ingest(&text_delta(0, "前半"));
        let d = live.drain().expect("drain");
        // 引擎给的 contentIndex 是权威顺序，不能按到达顺序拼。
        assert_eq!(d.state.open_message().unwrap().text(), "前半后半");
    }

    #[test]
    fn message_change_整条替换会覆盖已有块() {
        let live = Live::new();
        live.ingest(&assistant_start());
        live.ingest(&text_delta(0, "写了一半"));
        let _ = live.drain();

        // 结束时引擎给整条正文 —— 以它为准。
        live.ingest(&SseEvent::MessageUpdate {
            message_id: None,
            changes: vec![Change::Message {
                message: Some(serde_json::json!({
                    "role": "assistant",
                    "content": [{ "type": "text", "text": "最终正文" }]
                })),
            }],
        });
        assert_eq!(live.drain().expect("drain").state.open_message().unwrap().text(), "最终正文");
    }

    #[test]
    fn 新一轮_messageStart_清掉上一轮的字() {
        let live = Live::new();
        live.ingest(&assistant_start());
        live.ingest(&text_delta(0, "上一轮"));
        let _ = live.drain();

        live.reset_round();
        live.ingest(&assistant_start());
        live.ingest(&text_delta(0, "这一轮"));
        let d = live.drain().expect("drain");
        assert_eq!(d.state.open_message().unwrap().text(), "这一轮");
        assert_eq!(d.state.messages.len(), 1, "换轮之后旧消息不许留着");
    }

    #[test]
    fn 思考块不进正文() {
        let live = Live::new();
        live.ingest(&assistant_start());
        live.ingest(&SseEvent::MessageUpdate {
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
        });
        // 思考不是回答：气泡里不该出现它的字。
        let d = live.drain().expect("dirty 应该被置上了");
        assert_eq!(d.state.open_message().unwrap().text(), "");
    }

    #[test]
    fn 收尾时消息定稿_正文还在() {
        let live = Live::new();
        live.ingest(&assistant_start());
        live.ingest(&text_delta(0, "答完了"));
        live.ingest(&assistant_end());
        let d = live.drain().expect("drain");
        let message = &d.state.messages[0];
        assert!(message.finalized, "收尾要告诉 UI 该重拉历史了");
        assert_eq!(message.text(), "答完了");
        // 一条 message_end **不等于**整轮结束：run 还在就不 settle。
        assert!(!d.notices.run_settled);
    }

    #[test]
    fn 别的_entry_kind_不算收尾() {
        let live = Live::new();
        live.ingest(&SseEvent::MessageEnd {
            entry: Some(nous_engine::sse::KindEntry {
                kind: "pi.user".into(),
                extra: Default::default(),
            }),
            message_id: None,
        });
        assert!(live.drain().is_none(), "用户消息结束不该收尾");
    }

    #[test]
    fn 没答上来要带原因() {
        let live = Live::new();
        live.ingest(&SseEvent::Submission {
            record: Some(nous_engine::sse::SubmissionRecord {
                status: Some("unanswered".into()),
                reason: Some("模型没回".into()),
                detail: None,
            }),
            submission_id: Some(serde_json::json!(51)),
            request_id: Some("anchor".into()),
        });
        let d = live.drain().expect("drain");
        assert_eq!(
            d.notices.foreground_error.as_deref(),
            Some("没答上来，可以重试"),
            "不认识的 reason 落 Other，给自己的话"
        );
        // 这一轮结算：composer 回到能发的样子（旧 Desk 里 unanswered 也是 done）。
        assert!(d.notices.run_settled);
        assert_eq!(d.state.submissions.len(), 1);
        assert_eq!(d.state.submissions[0].id, Some(51));
    }

    #[test]
    fn task_failed_按_taskId_归因() {
        // run 的那个任务 → 前台红条。
        let live = Live::new();
        feed(
            &live,
            snapshot(
                Some(nous_engine::Live {
                    run: Some(nous_engine::sse::Run {
                        task_id: Some(70),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                vec![],
                vec![],
            ),
            1,
        );
        live.ingest(&SseEvent::TaskFailed {
            message: Some("炸了".into()),
            task_id: Some(serde_json::json!(70)),
        });
        let d = live.drain().expect("drain");
        assert_eq!(
            d.notices.foreground_error.as_deref(),
            Some("生成失败：炸了")
        );

        // 后台任务 → 只记账，不动前台。
        let live = Live::new();
        feed(
            &live,
            snapshot(
                Some(nous_engine::Live {
                    run: Some(nous_engine::sse::Run {
                        task_id: Some(70),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                vec![nous_engine::Task {
                    id: 701,
                    kind: Some("pi.afterRun".into()),
                    ..Default::default()
                }],
                vec![],
            ),
            1,
        );
        live.ingest(&SseEvent::TaskFailed {
            message: Some("后台任务炸了".into()),
            task_id: Some(serde_json::json!(701)),
        });
        let d = live.drain().expect("drain");
        assert!(d.notices.foreground_error.is_none(), "后台失败不许红条");
        assert_eq!(d.notices.background_failures.len(), 1);
        assert_eq!(d.state.tasks[0].failed.as_deref(), Some("后台任务炸了"));
    }

    #[test]
    fn 新旧两轮不是同一份_live() {
        // 旧循环靠这个判断自己该退场，别去改新一轮的 streaming。
        let a = Live::new();
        let b = Live::new();
        assert!(a.same_round(&a));
        assert!(a.same_round(&a.clone()));
        assert!(!a.same_round(&b));
    }

    #[test]
    fn 空快照说明此刻没在生成() {
        // 上游报错时失败事件可能早于我们订阅，之后只剩这一个空 snapshot。
        // UI 靠 idle_snapshot 决定「再等 8 秒就判这一轮没起来」，不然永远停在「停止」。
        let live = Live::new();
        live.ingest(&snapshot(None, vec![], vec![]));
        let d = live.drain().expect("快照也算一次变化");
        assert!(d.state.idle_snapshot);
        assert!(d.state.open_message().is_none());
        assert!(!d.notices.run_settled);
    }

    #[test]
    fn 快照单独记账_不进增量帧数() {
        let live = Live::new();
        live.ingest(&snapshot(None, vec![], vec![]));
        live.ingest(&snapshot(None, vec![], vec![]));
        let stats = live.stats();
        assert_eq!(
            stats.snapshots, 2,
            "快照要有自己的计数 —— 引擎补没补「run 离场」那一帧，PERF 得看得出来"
        );
        assert_eq!(stats.frames, 0, "快照是替换基线，不算流上的增量帧");
    }

    /// 「静了多久」按**最后一帧到手**算：帧在来就说明引擎在跑，哪怕这一拍没有
    /// 可画的东西（2026-12-06 真机：帧 2→8 一路在来，看门狗却在 2.0 秒抢跑）。
    #[test]
    fn 静默按最后一帧算不是按交付算() {
        let live = Live::new();
        assert!(live.silence().is_none(), "一帧都没来过：没有「静默」可言");

        live.ingest(&assistant_start());
        let _ = live.drain();
        assert!(
            live.silence().unwrap() < std::time::Duration::from_secs(2),
            "刚吃完一帧：静默要接近零"
        );

        // 用户消息的 `message_start`：吃进去了但不产交付（不该开助手气泡）。
        live.ingest(&SseEvent::MessageStart {
            message: Some(nous_engine::sse::RoleMessage {
                role: Some("user".into()),
            }),
            message_id: None,
        });
        assert!(live.drain().is_none(), "这一帧本来就不该产交付");
        assert!(
            live.silence().unwrap() < std::time::Duration::from_millis(100),
            "交付是空的，但线上明明有帧：静默必须被重置，否则看门狗会在正文流里抢跑"
        );
    }

    #[test]
    fn 有正在生成的消息就不是空快照() {
        let live = Live::new();
        live.ingest(&SseEvent::Snapshot(Box::new(nous_engine::Snapshot {
            generation: Some(nous_engine::sse::Generation {
                message: Some(serde_json::json!({ "role": "assistant" })),
                ..Default::default()
            }),
            ..Default::default()
        })));
        assert!(!live.drain().expect("drain").state.idle_snapshot);
    }

    #[test]
    fn 传输层断开不算这一轮失败() {
        // 归 05-B（Desk#62）：SSE 断一下是「连接断了」，不是「模型答挂了」。
        // 以前 `start_stream` 在这里调 `fail()`：180 秒没数据就跳红条 + 错误音，
        // 用户去重试一个压根没坏的东西。
        let live = Live::new();
        live.ingest(&assistant_start());
        live.ingest(&text_delta(0, "写了一半"));
        assert_eq!(live.drain().expect("drain").state.open_message().unwrap().text(), "写了一半");

        live.note_transport("error decoding response body");
        assert!(
            live.drain().is_none(),
            "断线本身没有新内容要给 UI —— 更不能给一条 error（那就是红条）"
        );

        // 重连回来引擎补一帧 snapshot：字接得上，也没被当成失败。
        live.ingest(&SseEvent::Snapshot(Box::new(nous_engine::Snapshot {
            live: Some(nous_engine::Live {
                run: Some(nous_engine::sse::Run {
                    task_id: Some(70),
                    ..Default::default()
                }),
                generation: Some(nous_engine::sse::LiveGeneration {
                    message: Some(serde_json::json!({
                        "role": "assistant",
                        "content": [{ "type": "text", "text": "写了一半，接着写" }]
                    })),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        })));
        let d = live.drain().expect("快照算一次变化");
        assert_eq!(d.state.open_message().unwrap().text(), "写了一半，接着写");
        assert!(d.notices.foreground_error.is_none(), "断线不许走到 error —— 红条只留给 task_failed / unanswered");
        assert!(!d.notices.run_settled, "断线不是「这一轮结束了」");

        // 真的失败了照样出红条：分家后两种通道各走各的，不互相吞掉。
        live.ingest(&SseEvent::TaskFailed {
            message: Some("炸了".into()),
            task_id: None,
        });
        let d = live.drain().expect("drain");
        assert_eq!(d.notices.foreground_error.as_deref(), Some("生成失败：炸了"));
    }

    #[test]
    fn 工具输出累加() {
        let live = Live::new();
        live.ingest(&SseEvent::ToolExecutionStart {
            tool_call_id: "t1".into(),
            tool_name: Some("read".into()),
            parent_call_id: None,
        });
        for chunk in ["第一段", "第二段"] {
            live.ingest(&SseEvent::ToolExecutionUpdate {
                tool_call_id: "t1".into(),
                output: Some(serde_json::json!({ "append": chunk })),
            });
        }
        let d = live.drain().expect("drain");
        let tools = d.tools.expect("工具变了要递给 UI");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "read", "名字不能被拼进输出里");
        assert_eq!(tools[0].output, "第一段第二段");
    }

    // ── #79：快照基线 / 信封 / 未知关键帧 ────────────────────────────

    /// 快照是**替换基线**：第二次快照把第一份整个换掉，不做增量合并。
    /// 否则重连之后会留着上一份里的死对象（已收场的 task / 已投过的 signal）。
    #[test]
    fn 快照是替换基线不是叠加() {
        let live = Live::new();
        feed(
            &live,
            snapshot(
                Some(nous_engine::Live {
                    run: Some(nous_engine::sse::Run {
                        task_id: Some(70),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                vec![nous_engine::Task {
                    id: 71,
                    kind: Some("pi.tool".into()),
                    ..Default::default()
                }],
                vec![],
            ),
            4,
        );
        let first = live.drain().expect("快照算变化");
        assert!(first.state.run.is_some());
        assert_eq!(first.state.run.as_ref().unwrap().task_id, Some(70));
        assert_eq!(first.state.tasks.len(), 1);
        assert!(!first.notices.run_settled, "刚连上不算收场");

        // 第二份快照：run 结束、任务收场。
        live.ingest_frame(&nous_engine::Frame::with_envelope(
            SseEvent::Snapshot(Box::new(nous_engine::Snapshot {
                live: Some(nous_engine::Live::default()),
                ..Default::default()
            })),
            nous_engine::Envelope {
                session_id: Some(1),
                seq: Some(9),
                seq_from: None,
            },
        ));
        let second = live.drain().expect("快照算变化");
        assert_eq!(second.state.last_seq, Some(9), "切点跟着新快照走");
        assert!(second.state.run.is_none(), "旧基线里的 run 不许留着");
        assert!(second.state.tasks.is_empty());
        // run Some → None：这一轮 settle（判据：重连后状态等于最新 snapshot）。
        assert!(second.notices.run_settled);
        assert!(live.drain().is_none(), "通知取过之后不再重复给");
    }

    /// 关键状态被一条看不懂的帧动过 → 请求权威重拉（判据 4）。
    #[test]
    fn 未知关键帧触发权威重拉() {
        let live = Live::new();
        let frame = nous_engine::Frame::with_envelope(
            SseEvent::Other {
                type_name: "run_end".into(),
                payload: serde_json::json!({ "taskId": 70 }),
            },
            nous_engine::Envelope {
                session_id: Some(3),
                seq: Some(11),
                seq_from: None,
            },
        );
        live.ingest_frame(&frame);
        // 重拉请求由读流那只 tokio 任务 `take_resync()` 取走（不走 `Drained`）。
        let resync = live.take_resync().expect("run_end 必须触发重拉");
        assert_eq!(resync.event, "run_end");
        assert_eq!(resync.session_id, Some(3));
        assert_eq!(resync.seq, Some(11));
        // 取走之后清掉：重连已经安排，不该每 16ms 再要一次。
        assert!(live.take_resync().is_none());
    }

    /// 噪音类的未知帧不重拉（否则每来一条心跳就重连一次）。
    #[test]
    fn 未知噪音帧不触发重拉() {
        let live = Live::new();
        live.ingest_frame(&nous_engine::Frame::new(SseEvent::Other {
            type_name: "typing_indicator".into(),
            payload: serde_json::json!({}),
        }));
        assert!(
            live.drain().is_none(),
            "噪音帧既不改状态也不该让 UI 重绘"
        );
    }

    /// 换一轮（`send()` 那一刻）要清掉**陈旧的**重拉请求：它的 `seq` 属于上一条流，
    /// 留着的话下一轮第一帧就会白断一次连接。
    #[test]
    fn 换轮清掉陈旧的重拉请求() {
        let live = Live::new();
        live.ingest_frame(&nous_engine::Frame::with_envelope(
            SseEvent::Other {
                type_name: "run_end".into(),
                payload: serde_json::json!({}),
            },
            nous_engine::Envelope {
                session_id: Some(1),
                seq: Some(9),
                seq_from: None,
            },
        ));
        assert!(live.take_resync().is_some(), "先有一条请求");
        live.ingest_frame(&nous_engine::Frame::with_envelope(
            SseEvent::Other {
                type_name: "inbox_update".into(),
                payload: serde_json::json!({}),
            },
            nous_engine::Envelope {
                session_id: Some(1),
                seq: Some(10),
                seq_from: None,
            },
        ));
        assert!(live.take_resync().is_some());
        live.reset_round();
        assert!(live.take_resync().is_none(), "换轮之后不该还挂着上一条流的请求");
    }

    /// 2026-12-06（会话 139294，回复在库里、界面卡了 16 分钟）：
    /// `reset_round()` 之后**不能再拿**连接时那帧快照的「idle」结论给这一轮收尾。
    /// `SessionState::new` 把它清成 false 是有意的（发出去了就可能有 run 了）；
    /// 代价是「这一轮一帧都不来」时看门狗永不点火 —— 救场的是读流侧的静默超时，
    /// 而它唯一的输入就是这里钉住的 `expecting`。
    #[test]
    fn 换轮之后在等数据_但上一份快照的_idle_不再算数() {
        let live = Live::new();
        // 连着（还没发）：快照说「此刻没在生成」。
        feed(&live, snapshot(None, vec![], vec![]), 1);
        assert!(live.drain().expect("快照算一次变化").state.idle_snapshot);
        assert!(!live.expecting(), "没在等数据时不许催读流");

        // 发出去 → 新一轮：从这一刻起在等数据。
        live.reset_round();
        assert!(live.expecting(), "发送那一刻起就是在等数据");

        // 之后的第一次 drain：上一份快照的 idle 结论**不许**驮给这一轮。
        feed(
            &live,
            SseEvent::Other {
                type_name: "usage_changed".into(),
                payload: serde_json::json!({}),
            },
            2,
        );
        assert!(
            !live.drain().expect("有变化就该给").state.idle_snapshot,
            "换轮之后没有权威快照：这就是为什么不能只靠「快照已 idle」的看门狗"
        );

        // 结算（app 侧把 `streaming` 抄下来）之后，读流任务回到长上限。
        live.set_expecting(false);
        assert!(!live.expecting());
    }

    /// 老引擎一帧都不带信封：`ingest` 这条路照样工作（不许因为缺 `seq` 就罢工）。
    #[test]
    fn 没有信封的老帧照样工作() {
        let live = Live::new();
        live.ingest(&snapshot(None, vec![], vec![]));
        let d = live.drain().expect("快照算变化");
        assert!(d.state.idle_snapshot);
        assert_eq!(d.state.last_seq, None);
    }

    /// `task_failed` 带 `taskId`：归因按 taskId 做，不因为多了这个字段就丢掉消息。
    #[test]
    fn task_failed_带_taskId_照样归因() {
        // Desk-A11（#90）起：归因前提是这条任务**在基线里**（快照的活任务表）。
        // 先给一份带 701 的快照，再喂失败 —— 按后台记账。
        let live = Live::new();
        feed(
            &live,
            snapshot(
                Some(nous_engine::Live {
                    run: Some(nous_engine::sse::Run {
                        task_id: Some(70),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                vec![nous_engine::Task {
                    id: 701,
                    kind: Some("pi.afterRun".into()),
                    ..Default::default()
                }],
                vec![],
            ),
            1,
        );
        live.ingest(&SseEvent::TaskFailed {
            message: Some("后台任务炸了".into()),
            task_id: Some(serde_json::json!(701)),
        });
        let d = live.drain().expect("drain");
        // 基线里是后台任务 → 按后台记账（不假装知道是谁挂了，不出红条）。
        assert!(d.notices.foreground_error.is_none());
        assert_eq!(d.notices.background_failures.len(), 1);
        assert_eq!(d.notices.background_failures[0].0, 701);

        // 基线里**没有**这条任务（旧 task 的迟到事件）→ 整条丢弃，不许多后台账。
        let live = Live::new();
        live.ingest(&SseEvent::TaskFailed {
            message: Some("没人见过的任务挂了".into()),
            task_id: Some(serde_json::json!(999)),
        });
        assert!(live.drain().is_none(), "旧 task 的迟到事件连 dirty 都不该置");
    }

    /// 嵌套工具（`parentCallId`）不开**顶层**卡片，但同表存 —— UI 按 parent
    /// 缩进画树（Desk-A2 判据 7：父先于子，创建序即数组序）。
    #[test]
    fn 嵌套工具不开顶层卡片但同表存() {
        let live = Live::new();
        live.ingest(&SseEvent::ToolExecutionStart {
            tool_call_id: "call-1/a".into(),
            tool_name: Some("search".into()),
            parent_call_id: Some("call-1".into()),
        });
        let d = live.drain().expect("嵌套工具也算一次变化");
        let tools = d.tools.expect("嵌套工具的现场要递给 UI");
        assert_eq!(tools.len(), 1);
        assert!(tools[0].is_nested(), "parentCallId 有值 = 嵌套调用");
        assert_eq!(tools[0].parent_call_id.as_deref(), Some("call-1"));
        // 顶层工具照旧开。
        live.ingest(&SseEvent::ToolExecutionStart {
            tool_call_id: "call-1".into(),
            tool_name: Some("script".into()),
            parent_call_id: None,
        });
        let d = live.drain().expect("drain");
        let tools = d.tools.expect("顶层工具开卡");
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].id, "call-1/a");
        assert_eq!(tools[1].id, "call-1");
    }

    /// Desk-A8（#87）判据 5：`usage_changed` 只驱动软失效（`usage_dirty`），
    /// 不拉全量、不重建六屏。UI 下次打开账单屏时重拉即可。
    #[test]
    fn usage_changed_只软失效不拉全量() {
        let live = Live::new();
        // `usage_changed` 走 `Other`（sse.rs 没为它单开变体 —— 它不改正文/工具状态）。
        live.ingest(&SseEvent::Other {
            type_name: "usage_changed".into(),
            payload: serde_json::json!({}),
        });
        let d = live.drain().expect("usage_changed 算一次变化");
        assert!(d.usage_dirty, "UI 该知道用量文档变了");
        // 取走之后清掉：不重复触发。
        assert!(live.drain().is_none(), "取走后不该再给");

        // 不认识的噪音事件不设 usage_dirty。
        let live = Live::new();
        live.ingest(&SseEvent::Other {
            type_name: "typing_indicator".into(),
            payload: serde_json::json!({}),
        });
        assert!(live.drain().is_none(), "噪音帧不改状态也不该让 UI 重绘");
    }

    /// 切会话之后旧会话的回包（信封 sessionId 对不上）整条丢弃。
    #[test]
    fn 旧会话的回包不进新会话() {
        let live = Live::new();
        live.bind_session(1);
        live.ingest_frame(&nous_engine::Frame::with_envelope(
            assistant_start(),
            nous_engine::Envelope {
                session_id: Some(2),
                seq: Some(1),
                seq_from: None,
            },
        ));
        assert!(live.drain().is_none(), "别的会话的帧一个字都不许进");
        // 本会话的照旧。
        live.ingest_frame(&nous_engine::Frame::with_envelope(
            assistant_start(),
            nous_engine::Envelope {
                session_id: Some(1),
                seq: Some(2),
                seq_from: None,
            },
        ));
        assert!(live.drain().is_some(), "本会话的帧照旧吃");
    }

    /// run 在场时 `streaming()` 为真；afterRun 期间（答已落、后台在跑）为假
    /// —— 输入区回到能发的样子，但 run_settled 不许提前触发。
    #[test]
    fn streaming_门跟着_run_相位走() {
        let live = Live::new();
        feed(
            &live,
            snapshot(
                Some(nous_engine::Live {
                    run: Some(nous_engine::sse::Run {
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
                    ..Default::default()
                }],
                vec![],
            ),
            1,
        );
        let d = live.drain().expect("快照算变化");
        assert!(!d.state.streaming(), "afterRun 期间前台生成已结束");
        assert_eq!(
            d.state.run.as_ref().unwrap().phase,
            GenerationPhase::AfterRun
        );
        assert!(!d.notices.run_settled, "run 还在，不许提前 settle");
    }

    // ── Desk-A11（#90）：重复帧 / seq 跳号 / 重同步 / 性能 ──────────────

    /// 判据 5：同一份提交重放 = 逐字节相同的帧（#156）。重放的 message_update
    /// 一个字都不能再吃一遍 —— 字会翻倍。
    #[test]
    fn 重放的_message_update_不多字() {
        let live = Live::new();
        live.ingest(&assistant_start());
        let delta = text_delta(0, "你好");
        feed(&live, delta.clone(), 5);
        feed(&live, delta, 5);
        let d = live.drain().expect("重放不该让 UI 白重绘");
        assert_eq!(d.state.open_message().unwrap().text(), "你好", "重放一个字都不许多");
        assert_eq!(live.stats().dupes_dropped, 1, "去重命中要记账");
    }

    /// 判据 5：重放的 message_start 不多开一条消息（否则 messages.len() == 2，
    /// 第二条是空的幽灵气泡）。
    #[test]
    fn 重放的_message_start_不多卡() {
        let live = Live::new();
        live.ingest(&assistant_start());
        live.ingest(&assistant_start());
        let d = live.drain().expect("第二条 start 不该再 dirty");
        assert_eq!(d.state.messages.len(), 1, "重放不多开消息");
        assert_eq!(live.stats().frames, 1, "重放不计数");
    }

    /// onYield 两段回答各走各的：`message_start` 逐字节相同（流式中都没 id），
    /// 但第一段已定稿 → 第二段**不去重**（否则第二段不开新气泡，字拼进第一段）。
    #[test]
    fn onYield_两段各自开气泡() {
        let live = Live::new();
        live.ingest(&assistant_start());
        feed(&live, text_delta(0, "第一段"), 1);
        live.ingest(&SseEvent::MessageEnd {
            entry: Some(nous_engine::sse::KindEntry {
                kind: "pi.assistant".into(),
                extra: serde_json::from_str(r#"{"id":"e1"}"#).unwrap(),
            }),
            message_id: None,
        });
        let _ = live.drain();
        // 第二段：逐字节相同的 start，但上一段已定稿 = 新的一段。
        live.ingest(&assistant_start());
        feed(&live, text_delta(0, "第二段"), 2);
        live.ingest(&SseEvent::MessageEnd {
            entry: Some(nous_engine::sse::KindEntry {
                kind: "pi.assistant".into(),
                extra: serde_json::from_str(r#"{"id":"e2"}"#).unwrap(),
            }),
            message_id: None,
        });
        let d = live.drain().expect("drain");
        assert_eq!(d.state.messages.len(), 2, "两段各自一条");
        assert_eq!(d.state.messages[0].text(), "第一段");
        assert_eq!(d.state.messages[1].text(), "第二段");
    }

    /// 判据 5：同一提交里的**多帧**各自生效（只按 seq 去重会把它们整条吞掉）。
    #[test]
    fn 同一提交的多帧各自生效() {
        let live = Live::new();
        live.ingest(&assistant_start());
        feed(&live, text_delta(0, "前半"), 5);
        feed(&live, text_delta(0, "后半"), 5);
        // 逐字节相同的那一帧才去重；内容不同即不同帧。
        assert_eq!(live.drain().expect("drain").state.open_message().unwrap().text(), "前半后半");
        assert_eq!(live.stats().frames, 3, "start + 两个不同 delta");
        assert_eq!(live.stats().dupes_dropped, 0);
    }

    /// 不同提交、内容相同的帧各自生效 —— 去重键含 seq，不按正文去重。
    #[test]
    fn 不同提交的相同正文各自生效() {
        let live = Live::new();
        live.ingest(&assistant_start());
        feed(&live, text_delta(0, "同一句"), 5);
        feed(&live, text_delta(0, "同一句"), 6);
        assert_eq!(
            live.drain().expect("drain").state.open_message().unwrap().text(),
            "同一句同一句",
            "seq 不同 = 不同提交，字要累加"
        );
    }

    /// 判据 5：重放的 submission 只归账一次（不多条、通知不重复）。
    #[test]
    fn 重放的_submission_只归账一次() {
        let live = Live::new();
        let event = SseEvent::Submission {
            record: Some(nous_engine::sse::SubmissionRecord {
                status: Some("placed".into()),
                reason: None,
                detail: None,
            }),
            submission_id: Some(serde_json::json!(51)),
            request_id: Some("anchor".into()),
        };
        feed(&live, event.clone(), 3);
        feed(&live, event, 3);
        let d = live.drain().expect("drain");
        assert_eq!(d.state.submissions.len(), 1, "重放不多条");
        assert_eq!(d.state.submissions[0].request_id.as_deref(), Some("anchor"));
    }

    /// 判据 5：重放的工具帧不多卡、不多字。
    #[test]
    fn 重放的工具帧不多卡不多字() {
        let live = Live::new();
        live.ingest(&SseEvent::ToolExecutionStart {
            tool_call_id: "t1".into(),
            tool_name: Some("read".into()),
            parent_call_id: None,
        });
        let update = SseEvent::ToolExecutionUpdate {
            tool_call_id: "t1".into(),
            output: Some(serde_json::json!({ "append": "第一段" })),
        };
        live.ingest(&update);
        live.ingest(&update);
        let d = live.drain().expect("drain");
        assert_eq!(d.tools.as_ref().expect("重放后工具表要给出").len(), 1, "重放不多卡");
        assert_eq!(
            d.tools.as_ref().expect("...")[0].output,
            "第一段",
            "重放不多字"
        );
        assert_eq!(live.stats().dupes_dropped, 1);
    }

    /// 判据（票面硬伤）：`set` 是覆盖不是追加 —— `set: "b"` 在已有 `"a"` 之后
    /// 得到 `"b"`，不是 `"ab"`；`set: ""` 是清空。
    #[test]
    fn set_覆盖不是追加() {
        let live = Live::new();
        live.ingest(&SseEvent::ToolExecutionStart {
            tool_call_id: "t1".into(),
            tool_name: Some("bash".into()),
            parent_call_id: None,
        });
        live.ingest(&SseEvent::ToolExecutionUpdate {
            tool_call_id: "t1".into(),
            output: Some(serde_json::json!({ "append": "a" })),
        });
        live.ingest(&SseEvent::ToolExecutionUpdate {
            tool_call_id: "t1".into(),
            output: Some(serde_json::json!({ "set": "b" })),
        });
        let d = live.drain().expect("drain");
        let tools = d.tools.expect("set 是一次变化");
        assert_eq!(tools[0].output, "b", "set 覆盖，不是拼成 ab");

        // 清空：set 空串。
        live.ingest(&SseEvent::ToolExecutionUpdate {
            tool_call_id: "t1".into(),
            output: Some(serde_json::json!({ "set": "" })),
        });
        let d = live.drain().expect("drain");
        assert_eq!(
            d.tools.as_ref().expect("清空是一次变化")[0].output,
            "",
            "set: \"\" 是清空"
        );
    }

    /// 同一 call 收到两次 start：只有一张卡（durable callId 幂等归账）。
    #[test]
    fn 重复_start_只有一张卡() {
        let live = Live::new();
        for _ in 0..3 {
            live.ingest(&SseEvent::ToolExecutionStart {
                tool_call_id: "t1".into(),
                tool_name: Some("read".into()),
                parent_call_id: None,
            });
        }
        let d = live.drain().expect("drain");
        assert_eq!(
            d.tools.as_ref().expect("...").len(),
            1,
            "重复 start 不多卡"
        );
        // 重放的 update（同正文）也不多字 —— 去重窗口挡逐字节相同的帧。
        let update = SseEvent::ToolExecutionUpdate {
            tool_call_id: "t1".into(),
            output: Some(serde_json::json!({ "append": "第一段" })),
        };
        live.ingest(&update);
        live.ingest(&update);
        let d = live.drain().expect("drain");
        assert_eq!(
            d.tools.as_ref().expect("...")[0].output,
            "第一段",
            "重放不多字"
        );
    }

    /// 判据 8：重连 / Desk 重启后从快照恢复工具时间线 —— 顶层与嵌套都在，
    /// 含还在 sleeping / waiting 的调用（park 无输出是合法态）。
    #[test]
    fn 快照恢复工具时间线含_park() {
        let live = Live::new();
        feed(
            &live,
            snapshot(
                Some(nous_engine::Live {
                    run: Some(nous_engine::sse::Run {
                        task_id: Some(70),
                        ..Default::default()
                    }),
                    tools: vec![
                        nous_engine::sse::ToolSlot {
                            call_id: "call-run".into(),
                            name: Some("bash".into()),
                            status: Some("running".into()),
                            task_id: Some(71),
                            output: Some(serde_json::json!("跑了一半")),
                            ..Default::default()
                        },
                        nous_engine::sse::ToolSlot {
                            call_id: "call-sleep".into(),
                            name: Some("wait".into()),
                            status: Some("sleeping".into()),
                            task_id: Some(72),
                            ..Default::default()
                        },
                        // waiting 的依赖 / policy / checkpoint 相位都从任务 record 补。
                        nous_engine::sse::ToolSlot {
                            call_id: "call-join".into(),
                            name: Some("join".into()),
                            status: Some("waiting".into()),
                            task_id: Some(74),
                            ..Default::default()
                        },
                    ],
                    nested_tools: vec![nous_engine::sse::NestedTool {
                        call_id: "call-run/a".into(),
                        parent_call_id: Some("call-run".into()),
                        parent_task_id: Some(71),
                        task_id: Some(73),
                        name: Some("search".into()),
                        status: Some("running".into()),
                        arguments: Some(serde_json::json!({ "q": "x" })),
                        output: Some(serde_json::json!("partial")),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                vec![
                    nous_engine::Task {
                        id: 72,
                        kind: Some("pi.tool".into()),
                        state: Some(nous_engine::sse::TaskState {
                            status: Some("sleeping".into()),
                            until: Some(1700000060000),
                            signals: vec![nous_engine::sse::WaitingSignal {
                                signal: "ci.done".into(),
                                key: "ci-1".into(),
                                ..Default::default()
                            }],
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    nous_engine::Task {
                        id: 74,
                        kind: Some("pi.tool".into()),
                        state: Some(nous_engine::sse::TaskState {
                            status: Some("waiting".into()),
                            on: vec![72, 73],
                            policy: Some("any".into()),
                            checkpoint: Some(serde_json::json!({ "phase": "call" })),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    nous_engine::Task {
                        id: 71,
                        kind: Some("pi.tool".into()),
                        input: Some(serde_json::json!({
                            "callId": "call-run",
                            "name": "bash",
                            "arguments": { "command": "ls" }
                        })),
                        ..Default::default()
                    },
                ],
                vec![],
            ),
            1,
        );
        let d = live.drain().expect("快照恢复工具");
        let tools = d.tools.expect("工具时间线要递给 UI");
        assert_eq!(tools.len(), 4, "顶层三张 + 嵌套一张");
        // 顶层 running：正文以快照为准。
        let run = &tools[0];
        assert_eq!(run.id, "call-run");
        assert_eq!(run.status, "running");
        assert_eq!(run.output, "跑了一半");
        // 顶层实际执行参数从任务 input 补（beforeTool 改写后跑的那份）。
        assert_eq!(run.arguments.as_ref().unwrap()["command"], "ls");
        // sleeping：park 无输出是合法态；deadline 与等的 key 可见。
        let sleep = &tools[1];
        assert_eq!(sleep.status, "sleeping");
        assert!(sleep.output.is_empty(), "park 的调用没有输出是合法态");
        assert_eq!(sleep.park_deadline, Some(1700000060000));
        assert_eq!(
            sleep.park_signals,
            vec![("ci.done".to_string(), "ci-1".to_string())]
        );
        // waiting：依赖 / policy / checkpoint 相位也补上了（UI 得说得出在等什么）。
        let join = &tools[2];
        assert_eq!(join.status, "waiting");
        assert_eq!(join.park_on, vec![72, 73]);
        assert_eq!(join.park_policy.as_deref(), Some("any"));
        assert_eq!(join.park_phase.as_deref(), Some("call"));
        // 嵌套：两级身份 + 实参。
        let nested = &tools[3];
        assert!(nested.is_nested());
        assert_eq!(nested.parent_call_id.as_deref(), Some("call-run"));
        assert_eq!(nested.parent_task_id, Some(71));
        assert_eq!(nested.arguments.as_ref().unwrap()["q"], "x");
    }

    /// 快照恢复**不**清掉已累积的正文：终态槽（`done`）在快照里没有 `output`
    /// —— 结果 entry 接管它，时间线上的正文冻结，不许凭空消失。
    #[test]
    fn 快照恢复不清掉已累积的正文() {
        let live = Live::new();
        live.ingest(&SseEvent::ToolExecutionStart {
            tool_call_id: "t1".into(),
            tool_name: Some("read".into()),
            parent_call_id: None,
        });
        live.ingest(&SseEvent::ToolExecutionUpdate {
            tool_call_id: "t1".into(),
            output: Some(serde_json::json!({ "append": "第一段第二段" })),
        });
        let _ = live.drain();
        // 终态快照：done 槽没有 output（引擎终态提交会把它清掉）。
        feed(
            &live,
            snapshot(
                Some(nous_engine::Live {
                    tools: vec![nous_engine::sse::ToolSlot {
                        call_id: "t1".into(),
                        name: Some("read".into()),
                        status: Some("done".into()),
                        task_id: Some(71),
                        entry: Some(900),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                vec![nous_engine::Task {
                    id: 71,
                    kind: Some("pi.tool".into()),
                    ..Default::default()
                }],
                vec![],
            ),
            2,
        );
        let d = live.drain().expect("快照算变化");
        let tools = d.tools.expect("工具表要给出");
        assert_eq!(tools[0].status, "done");
        assert_eq!(tools[0].entry, Some(900), "结果 entry 挂上");
        assert_eq!(
            tools[0].output, "第一段第二段",
            "终态槽没 output，正文冻结"
        );
    }

    /// 缺席的卡留着：已收场轮次的工具（快照 `live.tools` 跟着轮次清）不许被
    /// 一次无关快照抹掉 —— 嵌套结果不在 entry 里，抹掉就是丢时间线。
    #[test]
    fn 快照缺席的卡留着() {
        let live = Live::new();
        live.ingest(&SseEvent::ToolExecutionStart {
            tool_call_id: "t1".into(),
            tool_name: Some("read".into()),
            parent_call_id: None,
        });
        live.ingest(&SseEvent::ToolExecutionStart {
            tool_call_id: "call-1/a".into(),
            tool_name: Some("search".into()),
            parent_call_id: Some("call-1".into()),
        });
        let _ = live.drain();
        // 新一轮快照：live.tools 空（上一轮收场）—— 两张卡都留着。
        feed(
            &live,
            snapshot(
                Some(nous_engine::Live {
                    run: Some(nous_engine::sse::Run {
                        task_id: Some(70),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                vec![],
                vec![],
            ),
            1,
        );
        let d = live.drain().expect("快照算变化");
        assert!(d.tools.is_none(), "工具没变不重表（判据 10）");
        // 存活证明：再喂一条 t1 的增量，两张卡都还在（缺席的没被抹掉）。
        live.ingest(&SseEvent::ToolExecutionUpdate {
            tool_call_id: "t1".into(),
            output: Some(serde_json::json!({ "append": "x" })),
        });
        let d = live.drain().expect("drain");
        let tools = d.tools.expect("增量之后工具表给出");
        assert_eq!(tools.len(), 2, "已收场轮次的卡不许被快照抹掉");
        assert_eq!(tools[0].id, "t1");
        assert_eq!(tools[0].output, "x");
        assert_eq!(tools[1].id, "call-1/a");
    }

    /// 诊断与错误结果：fail-closed gate 决策 / `invalid_park` 落成**这张卡**的
    /// 错误（ExecutionEnv 错误走同一条），不是全局模型失败。
    #[test]
    fn 诊断落成卡片自己的错误() {
        let live = Live::new();
        live.ingest(&SseEvent::ToolExecutionStart {
            tool_call_id: "t1".into(),
            tool_name: Some("bash".into()),
            parent_call_id: None,
        });
        feed(
            &live,
            snapshot(
                Some(nous_engine::Live {
                    tools: vec![nous_engine::sse::ToolSlot {
                        call_id: "t1".into(),
                        name: Some("bash".into()),
                        status: Some("done".into()),
                        task_id: Some(71),
                        diagnostics: Some(vec![nous_engine::sse::ToolDiagnostic {
                            severity: "error".into(),
                            message: "审批扩展不可用（fail-closed）".into(),
                            code: Some("gate_unavailable".into()),
                            ..Default::default()
                        }]),
                        summary: Some(nous_engine::sse::NestedToolSummary {
                            is_error: true,
                            duration_ms: Some(4200),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                vec![nous_engine::Task {
                    id: 71,
                    kind: Some("pi.tool".into()),
                    ..Default::default()
                }],
                vec![],
            ),
            1,
        );
        let d = live.drain().expect("快照算变化");
        let tools = d.tools.expect("诊断要递给 UI");
        assert!(tools[0].is_error(), "错误级诊断 = 这张卡失败");
        assert_eq!(
            tools[0].error_text().as_deref(),
            Some("[gate_unavailable] 审批扩展不可用（fail-closed）"),
            "给用户看的原因带码"
        );
        assert_eq!(tools[0].duration_ms(), Some(4200), "durationMs 含整段 park");
    }

    /// 判据 10：工具表只在**变了**时克隆 —— 正文流每 16ms 一次 drain，不克隆
    /// 的话 60 秒工具输出期间每帧都在复制全部输出。
    #[test]
    fn 工具表只在变化时克隆() {
        let live = Live::new();
        live.ingest(&SseEvent::ToolExecutionStart {
            tool_call_id: "t1".into(),
            tool_name: Some("read".into()),
            parent_call_id: None,
        });
        live.ingest(&SseEvent::ToolExecutionUpdate {
            tool_call_id: "t1".into(),
            output: Some(serde_json::json!({ "append": "第一段" })),
        });
        let d = live.drain().expect("工具变了");
        assert!(d.tools.is_some(), "工具变了要克隆");

        // 纯正文增量：工具没变 —— tools 是 None（不复制 256KB 输出）。
        live.ingest(&assistant_start());
        feed(&live, text_delta(0, "答"), 1);
        let d = live.drain().expect("正文变了");
        assert!(d.tools.is_none(), "工具没变不许克隆工具表");
        assert_eq!(d.state.open_message().unwrap().text(), "答");
    }

    /// 票点 9：模型原参数从 assistant 的 toolcall 块进卡 —— beforeTool 改写参数时，
    /// 展示层拿它跟实参对照，不让审批核对错对象。
    #[test]
    fn 模型原参数从_toolcall_块进卡() {
        let live = Live::new();
        live.ingest(&SseEvent::ToolExecutionStart {
            tool_call_id: "t1".into(),
            tool_name: Some("bash".into()),
            parent_call_id: None,
        });
        live.ingest(&SseEvent::MessageUpdate {
            message_id: None,
            changes: vec![nous_engine::Change::ToolcallStart {
                content_index: 0,
                block: Some(serde_json::json!({
                    "type": "toolCall",
                    "toolCallId": "t1",
                    "name": "bash",
                    "arguments": { "command": "ls -la" }
                })),
            }],
        });
        let d = live.drain().expect("drain");
        let tools = d.tools.expect("工具表给出");
        assert_eq!(
            tools[0].model_arguments.as_ref().unwrap()["command"],
            "ls -la",
            "模型原参数进卡（跟实参对照用）"
        );
    }

    /// 快照**不去重**：重连后引擎没变时一模一样的快照也可能是真的（替换基线 +
    /// run_settled 这类通知就是从它算出来的）。丢了它 composer 会卡在「停止」。
    #[test]
    fn 快照不去重() {
        let live = Live::new();
        feed(
            &live,
            snapshot(
                Some(nous_engine::Live {
                    run: Some(nous_engine::sse::Run {
                        task_id: Some(70),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                vec![],
                vec![],
            ),
            1,
        );
        let _ = live.drain();
        feed(
            &live,
            snapshot(
                Some(nous_engine::Live {
                    run: Some(nous_engine::sse::Run {
                        task_id: Some(70),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                vec![],
                vec![],
            ),
            1,
        );
        // 第二份一模一样的快照照样吃（不去重），状态照旧。
        assert!(live.drain().is_some(), "一模一样的快照也当变化吃");
        assert_eq!(live.stats().frames, 0, "快照不进帧计数");
    }

    /// 信封语义（#91 矩阵 19 抓到的 bug）：**没有 `sessionId`** 不等于「不是这条会话」。
    ///
    /// 老引擎（contract 1）一帧都不带信封；写成 `!= Some(bound)` 时 `None` 恒不等，
    /// 于是绑了会话之后旧引擎的每一帧都被当「别的会话」丢掉。这里把两半钉在一起：
    /// 无信封 → 进；带了**别的**会话 id → 仍然整条丢（隔离不能因为这次修复放宽）。
    #[test]
    fn 没有信封的帧不算别的会话() {
        let live = Live::new();
        live.bind_session(1);
        live.ingest_frame(&nous_engine::Frame::new(assistant_start()));
        live.ingest(&text_delta(0, "旧引擎的字"));
        let d = live.drain().expect("没有信封的帧必须进");
        assert_eq!(d.state.messages[0].text(), "旧引擎的字");

        let before = live.stats().frames;
        live.ingest_frame(&nous_engine::Frame::with_envelope(
            assistant_start(),
            nous_engine::Envelope {
                session_id: Some(2),
                seq: Some(9),
                seq_from: None,
            },
        ));
        assert_eq!(live.stats().frames, before, "信封说是别的会话 → 照旧丢");
        assert_eq!(
            live.stats().session_dropped,
            1,
            "丢掉要记账：界面一个字不动时，日志里得看得见是身份挡的（坑 242）"
        );
        assert!(live.drain().is_none(), "丢掉之后没有新变化");
    }

    /// 坑 242 的诊断：光有「吃了 N 帧」分不清「引擎没发正文帧」与「发了但被丢掉」——
    /// 前者改连接，后者改 reducer。直方图按 60 秒窗口滚动（`take` 后清空）。
    #[test]
    fn 帧类型直方图按窗口滚动() {
        let live = Live::new();
        live.ingest(&assistant_start());
        live.ingest(&text_delta(0, "半"));
        live.ingest(&text_delta(1, "句"));
        assert_eq!(
            live.take_frame_types(),
            vec![
                ("message_update".to_string(), 2),
                ("message_start".to_string(), 1)
            ],
            "按次数降序"
        );
        assert!(
            live.take_frame_types().is_empty(),
            "取走后清空：下一个 60 秒窗口从零数"
        );
        live.ingest(&text_delta(2, "再"));
        assert_eq!(
            live.take_frame_types(),
            vec![("message_update".to_string(), 1)]
        );
        assert_eq!(live.stats().frames, 4, "`stats` 是累计账，不随窗口清");
    }

    /// 矩阵 16（#91）：group commit 合帧可以**跨提交**（`seqFrom` = 第一条，`seq` = 最后一条）。
    /// Desk 只按身份去重，**不拿 seq 判连续性**：5 → 7 之间那两条提交没产帧，不是丢帧；
    /// 同一条合帧重放只归账一次；它之后的 9（跳号）也照吃。
    #[test]
    fn 合帧跨提交的_seqFrom_不参与连续性判断() {
        let live = Live::new();
        live.ingest_frame(&nous_engine::Frame::new(assistant_start()));
        let merged = |text: &str| {
            nous_engine::Frame::with_envelope(
                text_delta(0, text),
                nous_engine::Envelope {
                    session_id: None,
                    seq: Some(7),
                    seq_from: Some(5),
                },
            )
        };
        live.ingest_frame(&merged("合帧"));
        live.ingest_frame(&merged("合帧")); // 同一份提交重放 = 逐字节相同的帧
        live.ingest_frame(&nous_engine::Frame::with_envelope(
            text_delta(0, "之后"),
            nous_engine::Envelope {
                session_id: None,
                seq: Some(9),
                seq_from: None,
            },
        ));
        let d = live.drain().expect("合帧照常归账");
        assert_eq!(d.state.messages[0].text(), "合帧之后", "重放不多字、跳号不丢字");
        assert_eq!(live.stats().dupes_dropped, 1, "同一条合帧只吃一次");
        assert!(live.take_resync().is_none(), "cross-submission 合帧不许触发重拉");
    }

    /// 判据 2：`seq` 跳号不是丢帧（一条提交可以产 0 帧）。不许因为 1 → 5
    /// 就当 gap 重同步，也不许丢字。
    #[test]
    fn seq_跳号不是丢帧() {
        let live = Live::new();
        live.ingest(&assistant_start());
        feed(&live, text_delta(0, "一"), 1);
        feed(&live, text_delta(0, "二"), 5);
        feed(&live, text_delta(0, "三"), 6);
        feed(&live, text_delta(0, "四"), 100);
        let d = live.drain().expect("跳号不挡帧");
        assert_eq!(d.state.open_message().unwrap().text(), "一二三四");
        assert!(live.take_resync().is_none(), "跳号不许触发重拉");
        assert_eq!(live.stats().frames, 5, "start + 四个 delta 都算帧");
    }

    /// 判据 3：断流重连拿到的快照**替换** reducer 基线 —— 之前拼的字不许留着，
    /// 最终文本/工具/队列等于 snapshot（不继续拼）。
    #[test]
    fn 断流重连的快照替换基线不继续拼() {
        let live = Live::new();
        // 断线前的基线：run 在场、正文写了一半。
        feed(
            &live,
            snapshot(
                Some(nous_engine::Live {
                    run: Some(nous_engine::sse::Run {
                        task_id: Some(70),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                vec![],
                vec![],
            ),
            1,
        );
        let _ = live.drain();
        live.ingest(&assistant_start());
        feed(&live, text_delta(0, "断线前拼的字"), 2);
        let _ = live.drain();

        // 重连：引擎先推一帧原子 snapshot（同一读事务的切点），说生成已收场、
        // 最终正文以 entry 为准。旧基线的增量一个字都不许留着。
        feed(
            &live,
            snapshot(
                None,
                vec![],
                vec![nous_engine::SubmissionEntry {
                    id: 51,
                    status: Some("unanswered".into()),
                    ..Default::default()
                }],
            ),
            9,
        );
        let d = live.drain().expect("快照算变化");
        assert!(d.state.run.is_none(), "新基线说 run 没了");
        assert!(d.notices.run_settled, "run Some → None = 本轮收场");
        // 旧基线的半截字留在内存消息里（onYield 多段不清），但**不许被快照改写 /
        // 拼接** —— 最终正文以重拉回来的历史为准（run_settled 触发 UI 重拉）。
        assert_eq!(d.state.messages[0].text(), "断线前拼的字", "旧基线的字不被快照拼接");
        assert_eq!(
            d.state.submissions[0].status,
            crate::session_state::SubmissionStatus::Unanswered(
                crate::session_state::UnansweredReason::Other
            ),
            "队列以快照为准"
        );
    }

    /// 判据 5：旧连接的迟到帧（信封 sessionId 对不上）在去重**之前**就被丢 ——
    /// 去重不是会话隔离的替代品。
    #[test]
    fn 旧会话的重复帧也不进() {
        let live = Live::new();
        live.bind_session(1);
        let frame = || {
            nous_engine::Frame::with_envelope(
                assistant_start(),
                nous_engine::Envelope {
                    session_id: Some(2),
                    seq: Some(1),
                    seq_from: None,
                },
            )
        };
        live.ingest_frame(&frame());
        live.ingest_frame(&frame());
        assert!(live.drain().is_none(), "旧会话的帧一个字都不进");
        assert_eq!(live.stats().frames, 0, "进都进不去，不计数");
    }

    /// 判据 9：工具卡正文超上限封顶 —— 不再累加、只记一次，内存有顶。
    #[test]
    fn 工具卡正文超上限封顶() {
        let live = Live::new();
        live.ingest(&SseEvent::ToolExecutionStart {
            tool_call_id: "t1".into(),
            tool_name: Some("read".into()),
            parent_call_id: None,
        });
        let chunk = "x".repeat(1024);
        for i in 0..(super::MAX_TOOL_OUTPUT / 1024 + 10) {
            live.ingest(&SseEvent::ToolExecutionUpdate {
                tool_call_id: "t1".into(),
                // 每帧载荷带序号：逐字节相同才是重放，同正文多帧是正常增量。
                output: Some(serde_json::json!({ "append": format!("{chunk}{i}") })),
            });
        }
        let d = live.drain().expect("drain");
        let tools = d.tools.as_ref().expect("超限要置截断位");
        assert!(tools[0].truncated, "超限要置截断位");
        assert!(
            tools[0].output.len() > super::MAX_TOOL_OUTPUT - 4096,
            "攒到上限附近（实测 {}）",
            tools[0].output.len()
        );
        assert!(
            tools[0].output.len() <= super::MAX_TOOL_OUTPUT,
            "封顶后不再累加（实测 {}）",
            tools[0].output.len()
        );
    }

    /// 判据 8：1000 个 delta 一口气吃进来，16ms 合帧后**一次**取走 ——
    /// 不按帧 notify（可解释的测量：吃帧 + 归账总耗时应远低一帧的预算）。
    /// 断言「一次 drain 取走全部正文」+「吃帧耗时上界」两件事。
    #[test]
    fn 一千个增量合帧后一次取走且吃帧有上界() {
        let live = Live::new();
        live.ingest(&assistant_start());
        let t0 = std::time::Instant::now();
        for i in 0..1000 {
            feed(&live, text_delta(0, "字"), i);
        }
        let elapsed = t0.elapsed();
        let d = live.drain().expect("全部合进一次 drain");
        assert_eq!(
            d.state.open_message().unwrap().text().chars().count(),
            1000,
            "一次 drain 取走全部正文"
        );
        // 上界给得宽（CI 机器抖动）：每秒 10 万帧都绰绰有余 —— 这条钉的是
        // 「O(n²) / 每帧一次锁争用」那类实现会红。
        assert!(
            elapsed.as_millis() < 500,
            "1000 帧吃 + 归账应远低于一帧预算（实测 {elapsed:?}）"
        );
        assert_eq!(live.stats().frames, 1001, "start + 1000 个 delta");
    }

    // ── Desk-A3（#82）：审批中心接线（快照 → 待办 → 投递计划 → 回执）──

    /// 一条审批门的快照（形状抄 `tests/fixtures/agent/approval.json`）。
    fn approval_snapshot(arrived: bool, with_task: bool) -> SseEvent {
        let tools = vec![nous_engine::sse::ToolSlot {
            call_id: "call-approve".into(),
            name: Some("bash".into()),
            status: Some("sleeping".into()),
            task_id: Some(73),
            ..Default::default()
        }];
        let tasks = if with_task {
            vec![nous_engine::Task {
                id: 73,
                kind: Some("pi.tool".into()),
                input: Some(serde_json::json!({ "arguments": { "command": "rm -rf build" } })),
                state: Some(nous_engine::TaskState {
                    status: Some("sleeping".into()),
                    until: Some(1_700_086_400_000),
                    signals: vec![nous_engine::sse::WaitingSignal {
                        signal: "app.approval".into(),
                        key: "approve".into(),
                        extra: Default::default(),
                    }],
                    checkpoint: Some(serde_json::json!({ "phase": "call" })),
                    ..Default::default()
                }),
                ..Default::default()
            }]
        } else {
            Vec::new()
        };
        let signals = if with_task {
            vec![nous_engine::Signal {
                task_id: Some(73),
                signal: "app.approval".into(),
                key: "approve".into(),
                version: Some(1),
                deadline: Some(1_700_086_400_000),
                arrived,
                extra: Default::default(),
            }]
        } else {
            Vec::new()
        };
        SseEvent::Snapshot(Box::new(nous_engine::Snapshot {
            live: Some(nous_engine::Live {
                tools,
                ..Default::default()
            }),
            tasks,
            signals,
            ..Default::default()
        }))
    }

    fn approved_policy() -> SignalPolicy {
        SignalPolicy {
            signals: true,
            approvals: true,
            signals_reason: None,
            approvals_reason: None,
        }
    }

    /// 快照 → 一条待批；点批准 → 投递计划（防连点）；回执 → 已送达；快照撤键 → 已结算。
    #[test]
    fn 审批中心从快照归账_回执落相位() {
        let live = Live::new();
        // 能力还没探到 = 全灰（fail-closed）。
        feed(&live, approval_snapshot(false, true), 1);
        let view = live.drain().expect("快照有变化").approvals.expect("审批视图");
        assert_eq!(view.pending.len(), 1);
        assert_eq!(
            view.pending[0].phase,
            crate::approval::GatePhase::ReadOnly,
            "能力没探到之前不许答"
        );
        live.set_signal_policy(approved_policy());
        feed(&live, approval_snapshot(false, true), 2);
        let view = live.drain().expect("策略变了要重画").approvals.expect("审批视图");
        assert_eq!(
            view.pending[0].phase,
            crate::approval::GatePhase::Pending
        );
        assert_eq!(view.answerable(), 1);
        let identity = view.pending[0].identity();
        let plan = live
            .submit_gate(&identity, serde_json::json!({ "allow": true }))
            .expect("待批可以答");
        assert_eq!(plan.task_id, 73);
        // 连点：第二次拿不到计划（相位已经是「提交中」）。
        assert!(live
            .submit_gate(&identity, serde_json::json!({ "allow": true }))
            .is_err());
        assert!(live.apply_gate_receipt(&plan.request_id, ReceiptOutcome::Delivered));
        let view = live.drain().expect("回执改了相位").approvals.expect("审批视图");
        assert_eq!(view.pending[0].phase, crate::approval::GatePhase::Delivered);
        // 任务被唤醒：等待键与任务都不在快照里 → 已结算。
        feed(&live, approval_snapshot(false, false), 3);
        let view = live.drain().expect("快照撤键").approvals.expect("审批视图");
        assert!(view.pending.is_empty(), "不再等待的条目离开在场表");
        assert_eq!(view.settled.len(), 1, "结算的那条留在最近结算里");
        assert_eq!(view.settled[0].phase, crate::approval::GatePhase::Consumed);
        assert!(!view.has_open());
    }

    /// 迟到的回执（不认识的 request_id）不改任何状态。
    #[test]
    fn 迟到的审批回执被丢弃() {
        let live = Live::new();
        live.set_signal_policy(approved_policy());
        feed(&live, approval_snapshot(false, true), 1);
        let _ = live.drain();
        assert!(!live.apply_gate_receipt("gate-unknown", ReceiptOutcome::Delivered));
        assert!(live.drain().is_none(), "不认识的回执不弄脏任何状态");
    }

    /// Desk-A10（#89）判据 1：`entry_appended` 真的交给 UI 历史（别的客户端 /
    /// 标签页写入不再等下一次重连）。
    #[test]
    fn entry_appended_进历史() {
        let live = Live::new();
        feed(
            &live,
            SseEvent::EntryAppended {
                entry: Some(nous_engine::sse::KindEntry {
                    kind: "pi.user".into(),
                    extra: std::collections::HashMap::from([
                        ("id".into(), serde_json::json!(31)),
                        ("text".into(), serde_json::json!("别的标签页写的")),
                    ]),
                }),
            },
            1,
        );
        let d = live.drain().expect("有增量");
        let history = d.history.expect("entry_appended 要进 history");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].id, serde_json::json!(31));
        assert_eq!(history[0].kind, "pi.user");
        assert_eq!(history[0].text.as_deref(), Some("别的标签页写的"));
        assert!(live.drain().is_none(), "取走之后不重复给");
    }

    /// Desk-A6R2（#94）判据 1：上下文编辑的 `entry_appended` 帧原样交给历史 ——
    /// `edits` 一个字节不丢（灰态由 `history::project_context_edit` 按它落地），
    /// 而且**不需要**第二次 HTTP。
    #[test]
    fn 上下文编辑帧的_edits_原样交给历史() {
        let live = Live::new();
        live.bind_session(1);
        feed(
            &live,
            SseEvent::EntryAppended {
                entry: Some(nous_engine::sse::KindEntry {
                    kind: "pi.context-edit".into(),
                    extra: std::collections::HashMap::from([
                        ("id".into(), serde_json::json!(12)),
                        ("text".into(), serde_json::json!("")),
                        (
                            "edits".into(),
                            serde_json::json!([{ "action": "omit", "target": 11 }]),
                        ),
                    ]),
                }),
            },
            5,
        );
        let d = live.drain().expect("有增量");
        let history = d.history.expect("编辑帧要进 history");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].kind, "pi.context-edit");
        assert_eq!(
            history[0].extra.get("edits"),
            Some(&serde_json::json!([{ "action": "omit", "target": 11 }])),
            "edits 是完整数组，别在这里解码"
        );
        assert!(
            !history[0].extra.contains_key("contextExcluded"),
            "原始 record 不带投影字段 —— 灰态由目标条目自己落"
        );
    }

    /// 判据 2（#94 评审 SP-4 的哨兵）：重连快照覆盖**同一个 durable id** 的目标时，
    /// 本地从 `edits` 推的灰态必须让位给引擎投影。
    ///
    /// 这条走的是 `app.rs:5498` 的真实路径 —— SSE 快照 → `live` → `history::merge`
    /// （不是首帧/切会话的 `replace`）。同 id 的内容一旦被换掉，`contextExcluded`
    /// 回 `false`、本机水位（`history::AUDITED_BY`）一起消失：快照是权威面。
    #[test]
    fn 重连快照按_durable_id_覆盖同一目标的灰态() {
        let live = Live::new();
        live.bind_session(1);
        let mut entries: Vec<nous_engine::types::Entry> = Vec::new();

        // 1) 目标是本机先收到的（`entry_appended` 的原始 record：正文在 model 里）。
        feed(
            &live,
            SseEvent::EntryAppended {
                entry: Some(nous_engine::sse::KindEntry {
                    kind: "pi.assistant".into(),
                    extra: std::collections::HashMap::from([
                        ("id".into(), serde_json::json!(11)),
                        (
                            "model".into(),
                            serde_json::json!([{
                                "role": "assistant",
                                "content": [{ "type": "text", "text": "two" }]
                            }]),
                        ),
                    ]),
                }),
            },
            5,
        );
        crate::history::merge(&mut entries, &live.drain().expect("目标进历史").history.unwrap());
        assert!(entries.iter().all(|e| !e.context_excluded()));

        // 2) omit 帧：目标当场灰（本地按 `edits` 推，因为原始 record 没有投影键）。
        feed(
            &live,
            SseEvent::EntryAppended {
                entry: Some(nous_engine::sse::KindEntry {
                    kind: "pi.context-edit".into(),
                    extra: std::collections::HashMap::from([
                        ("id".into(), serde_json::json!(12)),
                        (
                            "edits".into(),
                            serde_json::json!([{ "action": "omit", "target": 11 }]),
                        ),
                    ]),
                }),
            },
            7,
        );
        crate::history::merge(&mut entries, &live.drain().expect("审计帧进历史").history.unwrap());
        let target = entries.iter().find(|e| e.id == serde_json::json!(11)).unwrap();
        assert!(target.context_excluded(), "omit 之后目标灰");
        assert_eq!(target.context_excluded_by(), Some(12));
        assert_eq!(
            target.extra.get(crate::history::AUDITED_BY).and_then(|v| v.as_i64()),
            Some(12),
            "本机水位记着这条审计"
        );

        // 3) 重连：同一 id 的目标在快照里带着引擎投影 `false/null`（别人 restore 过）。
        feed(
            &live,
            SseEvent::Snapshot(Box::new(nous_engine::Snapshot {
                entries: vec![
                    nous_engine::sse::SnapshotEntry {
                        id: serde_json::json!(12),
                        kind: "pi.context-edit".into(),
                        model: Vec::new(),
                        extra: std::collections::HashMap::from([
                            ("text".into(), serde_json::json!("")),
                            ("contextExcluded".into(), serde_json::json!(false)),
                            ("contextExcludedBy".into(), serde_json::Value::Null),
                        ]),
                    },
                    nous_engine::sse::SnapshotEntry {
                        id: serde_json::json!(11),
                        kind: "pi.assistant".into(),
                        model: Vec::new(),
                        extra: std::collections::HashMap::from([
                            ("text".into(), serde_json::json!("two")),
                            ("contextExcluded".into(), serde_json::json!(false)),
                            ("contextExcludedBy".into(), serde_json::Value::Null),
                        ]),
                    },
                ],
                ..Default::default()
            })),
            40,
        );
        let snapshot = live.drain().expect("快照带历史").history.expect("快照历史");
        crate::history::merge(&mut entries, &snapshot);
        let target = entries.iter().find(|e| e.id == serde_json::json!(11)).unwrap();
        assert!(
            !target.context_excluded(),
            "快照投影说没排除 → 合并后目标不许还灰着（SP-4）"
        );
        assert_eq!(target.context_excluded_by(), None);
        assert!(
            !target.extra.contains_key(crate::history::AUDITED_BY),
            "快照盖掉本机水位，不留第二份记忆"
        );
    }

    /// 判据「fork 后不跨会话泄漏」：子会话的快照**整份替换**上一轮的增量 ——
    /// 父会话那些审计 / 灰态不会跟着流进来，只认子会话引擎给的投影。
    #[test]
    fn 新会话的快照整份替换上一轮的增量() {
        let live = Live::new();
        live.bind_session(1);
        feed(
            &live,
            SseEvent::EntryAppended {
                entry: Some(nous_engine::sse::KindEntry {
                    kind: "pi.context-edit".into(),
                    extra: std::collections::HashMap::from([
                        ("id".into(), serde_json::json!(12)),
                        (
                            "edits".into(),
                            serde_json::json!([{ "action": "omit", "target": 11 }]),
                        ),
                    ]),
                }),
            },
            5,
        );
        let first = live.drain().expect("父会话的增量").history.unwrap();
        assert_eq!(first.len(), 1);

        // 换会话：订阅改绑到子会话（`app.rs` 直接换一份 `Live`，这里等价地重绑）；
        // 新连接第一帧是子会话的快照（fork 点之后的 edit 子会话读不到）。
        live.bind_session(2);
        live.ingest_frame(&nous_engine::Frame::with_envelope(
            SseEvent::Snapshot(Box::new(nous_engine::Snapshot {
                entries: vec![nous_engine::sse::SnapshotEntry {
                    id: serde_json::json!(10),
                    kind: "pi.user".into(),
                    model: Vec::new(),
                    extra: std::collections::HashMap::from([
                        ("text".into(), serde_json::json!("子会话的问题")),
                        ("contextExcluded".into(), serde_json::json!(false)),
                        ("contextExcludedBy".into(), serde_json::Value::Null),
                    ]),
                }],
                ..Default::default()
            })),
            nous_engine::Envelope {
                session_id: Some(2),
                seq: Some(40),
                seq_from: None,
            },
        ));
        let d = live.drain().expect("快照有变化");
        let history = d.history.expect("快照带历史");
        assert_eq!(history.len(), 1, "上一轮的增量被整份替换掉");
        assert_eq!(history[0].id, serde_json::json!(10));
        assert!(
            !history.iter().any(|e| e.kind == "pi.context-edit"),
            "父会话的排除不跨会话泄漏"
        );
        assert!(!history[0].context_excluded());
    }

    /// `entry_appended` 发的是**库里的原始 record**：正文在 `model` 里、父指针叫
    /// `head`（不是 `/v1/entries` 投影的 `text` / `parent`）。转换必须按这个形状取。
    #[test]
    fn entry_appended_原始_record_取正文与_head() {
        let live = Live::new();
        feed(
            &live,
            SseEvent::EntryAppended {
                entry: Some(nous_engine::sse::KindEntry {
                    kind: "pi.user".into(),
                    extra: std::collections::HashMap::from([
                        ("id".into(), serde_json::json!(33)),
                        (
                            "model".into(),
                            serde_json::json!([{
                                "role": "user",
                                "timestamp": 1_700_000_000_000i64,
                                "content": [{ "type": "text", "text": "原始 record 正文" }]
                            }]),
                        ),
                        ("head".into(), serde_json::json!(31)),
                    ]),
                }),
            },
            3,
        );
        let history = live.drain().expect("有增量").history.expect("进历史");
        assert_eq!(history[0].text.as_deref(), Some("原始 record 正文"));
        assert_eq!(history[0].parent, Some(serde_json::json!(31)));
    }

    /// Desk-A10（#89）判据 6：重连快照里的全量历史也并给 UI（旧的在前），
    /// 断线期间落库的 entry 不必等下一次整份 GET。
    #[test]
    fn 重连快照的历史并给_ui_且旧的在前() {
        let live = Live::new();
        feed(
            &live,
            SseEvent::Snapshot(Box::new(nous_engine::Snapshot {
                entries: vec![
                    nous_engine::sse::SnapshotEntry {
                        id: serde_json::json!(42),
                        kind: "pi.assistant".into(),
                        model: Vec::new(),
                        extra: std::collections::HashMap::from([(
                            "text".into(),
                            serde_json::json!("新答案"),
                        )]),
                    },
                    nous_engine::sse::SnapshotEntry {
                        id: serde_json::json!(41),
                        kind: "pi.user".into(),
                        model: Vec::new(),
                        extra: std::collections::HashMap::from([(
                            "text".into(),
                            serde_json::json!("问题"),
                        )]),
                    },
                ],
                ..Default::default()
            })),
            2,
        );
        let d = live.drain().expect("快照有变化");
        let history = d.history.expect("快照历史要交给 UI");
        let ids: Vec<i64> = history.iter().filter_map(|e| e.id.as_i64()).collect();
        assert_eq!(ids, vec![41, 42], "旧的在前（UI 侧按 id 幂等合并）");
        assert_eq!(history[1].text.as_deref(), Some("新答案"));
    }

    /// 秒回收场（#80 补丁）的前置事实：desk 的 SSE 连接建立晚于「一轮秒回」时，
    /// reset_round 之后的**首帧快照已 idle**（run / generation 都不在）——
    /// `apply_snapshot` 因 `had_run = false` 不会发 `run_settled`（旧逻辑只能等
    /// 8 秒看门狗报「没跑起来」）；但快照 entries 里的 assistant 照样进 history，
    /// 所以 app 层「idle + 本地有回复 → 立即收场重拉」能接住，回复不会丢。
    #[test]
    fn 秒回_首帧快照即_idle_不触发_run_settled_但_history_带回复() {
        let live = Live::new();
        // 用户刚发一条 → 新一轮（run 从 None 起）。
        live.reset_round();
        // 连接建立时这一轮已经答完：快照 run=None，entries 带 user + assistant。
        feed(
            &live,
            SseEvent::Snapshot(Box::new(nous_engine::Snapshot {
                entries: vec![
                    nous_engine::sse::SnapshotEntry {
                        id: serde_json::json!(139247),
                        kind: "pi.assistant".into(),
                        model: vec![serde_json::json!({
                            "role": "assistant",
                            "timestamp": 1_700_000_000_001i64,
                            "content": "你好！我是混元",
                        })],
                        extra: std::collections::HashMap::from([(
                            "text".into(),
                            serde_json::json!("你好！我是混元"),
                        )]),
                    },
                    nous_engine::sse::SnapshotEntry {
                        id: serde_json::json!(139243),
                        kind: "pi.user".into(),
                        model: vec![serde_json::json!({
                            "role": "user",
                            "timestamp": 1_700_000_000_000i64,
                            "content": "你好",
                        })],
                        extra: std::collections::HashMap::from([(
                            "text".into(),
                            serde_json::json!("你好"),
                        )]),
                    },
                ],
                ..Default::default()
            })),
            2,
        );
        let d = live.drain().expect("快照有变化");
        // ① 首帧快照即 idle（run / generation 都不在）——
        assert!(d.state.idle_snapshot, "快照里没 run，就是 idle");
        // ② 旧逻辑的发条：run_settled **不发**（had_run=false）——这是要修的那条缝。
        assert!(
            !d.notices.run_settled,
            "reset 后首帧 idle 快照不会发 run_settled（旧看门狗因此误报）"
        );
        // ③ 但 history 仍带 assistant —— app 合并后末条就是它，
        //    「idle + 本地有回复」判据成立，能立即收场重拉，回复不丢。
        let history = d.history.expect("快照历史要交给 UI");
        let last = history.last().expect("有历史");
        assert_eq!(last.kind, "pi.assistant");
        assert_eq!(last.text.as_deref(), Some("你好！我是混元"));
    }
}

