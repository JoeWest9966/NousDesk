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

use nous_engine::{Envelope, ResyncPolicy, SseEvent};

use crate::session_state::{SessionState, UiNotices};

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
    /// 工具卡片：名字和输出**分开存**。
    /// 以前是一个 `(id, "名字+输出")` 的二元组，名字会被拼到输出前面（「read第一段…」）——
    /// 以前没人渲染工具卡片所以看不出来，但谁先画谁踩。时间线归 Desk-A2（#81），
    /// 这里只把正文累加着。
    tools: Vec<ToolRun>,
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
    /// 嵌套工具的输出（`parentCallId` 有值的调用不开顶层卡片，但正文也不许静默丢 ——
    /// 增量累加着，Desk-A2 时间线落地时直接读）。同样封顶。
    nested: HashMap<String, NestedRun>,
    /// 有界去重窗口（Desk-A11：重复帧按 durable id 锚去重）。
    dedup: Dedup,
    /// 有没有新变化，UI 取走之后清掉。
    dirty: bool,
    /// `usage_changed` 事件到过（Desk-A8 / #87 判据 5）：UI 可据此软失效用量缓存
    /// （账单屏下次打开时重拉），**不随 token 每个 delta 拉全量或重建六屏**。
    /// 只在 drain 时递给 UI，不主动触发请求。
    usage_dirty: bool,
}

/// 一次工具调用。`output` 是引擎 `append`/`set` 累起来的。
#[derive(Debug, Clone)]
pub struct ToolRun {
    pub id: String,
    pub name: String,
    pub output: String,
    /// 正文超上限后置位：不再累加，只记一次日志（截断可见，不静默丢）。
    pub truncated: bool,
}

/// 嵌套工具的现场（不开顶层卡片，正文增量累加）。身份 = map 的键（callId）。
#[derive(Debug, Clone, Default)]
pub struct NestedRun {
    pub output: String,
    pub truncated: bool,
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
        state.tools.clear();
        state.nested.clear();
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
        // 切会话之后旧会话的回包（重连竞态 / 重放帧）：身份对不上就整条丢弃。
        if let Some(bound) = state.session
            && frame.session_id() != Some(bound)
        {
            log::debug!(
                "不属于当前会话的帧（session {:?} != {bound}，type={}）：丢弃",
                frame.session_id(),
                frame.event.type_name()
            );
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
        // 帧计数只记增量（快照是基线，不是流上的帧）。
        if !frame.is_snapshot() {
            state.frames += 1;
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
    }

    /// 取走那条重拉请求（读流那只 tokio 任务用：它决定断开重连，取走之后不重复触发）。
    pub fn take_resync(&self) -> Option<ResyncRequest> {
        self.0.lock().unwrap().resync.take()
    }

    /// Desk-A11 的性能账（判据：60 秒工具持续输出下记录帧数 / 内存）。
    /// 只读不取走 —— 每 60 秒打一行日志用，不触发任何请求。
    pub fn stats(&self) -> LiveStats {
        let state = self.0.lock().unwrap();
        LiveStats {
            frames: state.frames,
            dupes_dropped: state.dupes,
            tool_runs: state.tools.len(),
            tool_bytes: state.tools.iter().map(|run| run.output.len()).sum(),
            truncated: state.tools.iter().filter(|run| run.truncated).count(),
            nested_runs: state.nested.len(),
            nested_bytes: state.nested.values().map(|run| run.output.len()).sum(),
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
        Some(Drained {
            state: state.state.clone(),
            notices: state.state.take_notices(),
            tools: state.tools.clone(),
            times,
            usage_dirty: state.usage_dirty,
        })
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
    pub tools: Vec<ToolRun>,
    /// 首帧时间戳有没有变（变了就把整张表递给 UI，目录重算一次）。
    pub times: Option<HashMap<String, i64>>,
    /// `usage_changed` 事件到过（Desk-A8 / #87 判据 5）。UI 据此软失效用量缓存，
    /// 不主动拉全量、不重建六屏。
    pub usage_dirty: bool,
}

/// Desk-A11（#90）的性能账：帧数 / 去重命中 / 工具卡内存。只读不取走。
#[derive(Debug, Clone, Copy, Default)]
pub struct LiveStats {
    /// 吃进的增量帧数（快照除外）。
    pub frames: u64,
    /// 去重窗口命中的重复帧数。
    pub dupes_dropped: u64,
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

/// 真正的「帧 → 状态」搬运。**不碰 UI、不碰 IO。**
///
/// 快照走 `SnapshotState`（整份基线交给状态机）；增量事件直接喂状态机。
/// 拆成自由函数是为了让 `ingest`（没有信封的老形状）与 `ingest_frame`（信封）
/// 共用同一份语义 —— 两份实现迟早漂成「带信封的那条不更新状态机」。
fn ingest_into(state: &mut LiveState, event: &SseEvent, envelope: Envelope) {
    // 工具卡正文：Desk-A2（#81）画时间线，这里只把名字 / 输出累加着。
    // （状态机不重复存一份 —— `apply_event` 对工具事件回 false。）
    match event {
        SseEvent::ToolExecutionStart {
            tool_call_id,
            tool_name,
            parent_call_id,
        } => {
            // 嵌套工具（`parentCallId` 有值）不开卡片：记一行日志，不静默丢。
            if let Some(parent) = parent_call_id {
                log::debug!("嵌套工具开始：{tool_call_id}（父 {parent}）");
                return;
            }
            let name = tool_name.clone().unwrap_or_else(|| "工具".into());
            if state.tools.len() >= MAX_TOOL_RUNS {
                log::warn!(
                    "工具卡超过 {MAX_TOOL_RUNS} 张（callId={tool_call_id}）：不再开新卡，\
                     正文归历史（Desk-A11 判据 9：内存封顶）"
                );
                return;
            }
            state.tools.push(ToolRun {
                id: tool_call_id.clone(),
                name,
                output: String::new(),
                truncated: false,
            });
            state.dirty = true;
        }
        SseEvent::ToolExecutionUpdate { tool_call_id, output } => {
            let Some(output) = output else { return };
            let chunk = output
                .get("append")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| {
                    output
                        .get("set")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                })
                .unwrap_or_default();
            if let Some(run) = state.tools.iter_mut().find(|run| &run.id == tool_call_id) {
                // Desk-A11（#90）判据 9：长输出封顶。超了不再累加、只记一次日志 ——
                // 卡片显示「已截断」，真相在 entry 里；不封顶的话一张失控的工具卡
                // 就能把内存吃穿（慢 UI 反压到引擎那侧已经由 SSE_UNSENT_LIMIT 管，
                // 本地这份也得有顶）。
                if run.truncated {
                    return;
                }
                if run.output.len() + chunk.len() > MAX_TOOL_OUTPUT {
                    run.truncated = true;
                    log::warn!(
                        "工具卡正文超过 {MAX_TOOL_OUTPUT} 字节（callId={tool_call_id}）：截断，\
                         后续增量不再累加"
                    );
                    return;
                }
                run.output.push_str(&chunk);
                state.dirty = true;
            } else if state.nested.len() < MAX_TOOL_RUNS {
                // 嵌套工具（`parentCallId` 有值）：不开顶层卡片，但正文增量累加 ——
                // 静默丢的话三层 nested 的输出就再也对不上了（Desk-A2 落地时直接读）。
                let run = state.nested.entry(tool_call_id.clone()).or_default();
                if run.truncated {
                    // 已经截过：不再累加。
                } else if run.output.len() + chunk.len() > MAX_TOOL_OUTPUT {
                    run.truncated = true;
                    log::warn!("嵌套工具正文超过 {MAX_TOOL_OUTPUT} 字节（callId={tool_call_id}）：截断");
                } else {
                    run.output.push_str(&chunk);
                }
            }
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
            // 状态机整份替换（run / submission / task / inbox / 等待键 / 边界）。
            state.state.apply_snapshot(&baseline);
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
            if state.state.apply_event(event, state.round) {
                state.dirty = true;
            }
        }
    }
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
        assert_eq!(d.tools.len(), 1);
        assert_eq!(d.tools[0].name, "read", "名字不能被拼进输出里");
        assert_eq!(d.tools[0].output, "第一段第二段");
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

    /// 嵌套工具（`parentCallId`）不开顶层卡片，但也不静默丢。
    #[test]
    fn 嵌套工具不开顶层卡片() {
        let live = Live::new();
        live.ingest(&SseEvent::ToolExecutionStart {
            tool_call_id: "call-1/a".into(),
            tool_name: Some("search".into()),
            parent_call_id: Some("call-1".into()),
        });
        assert!(live.drain().is_none(), "嵌套工具不该在顶层开卡片");
        // 顶层工具照旧开。
        live.ingest(&SseEvent::ToolExecutionStart {
            tool_call_id: "call-1".into(),
            tool_name: Some("script".into()),
            parent_call_id: None,
        });
        let d = live.drain().expect("drain");
        assert_eq!(d.tools.len(), 1);
        assert_eq!(d.tools[0].id, "call-1");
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
        assert_eq!(d.tools.len(), 1, "重放不多卡");
        assert_eq!(d.tools[0].output, "第一段", "重放不多字");
        assert_eq!(live.stats().dupes_dropped, 1);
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
        assert!(d.tools[0].truncated, "超限要置截断位");
        assert!(
            d.tools[0].output.len() > super::MAX_TOOL_OUTPUT - 4096,
            "攒到上限附近（实测 {}）",
            d.tools[0].output.len()
        );
        assert!(
            d.tools[0].output.len() <= super::MAX_TOOL_OUTPUT,
            "封顶后不再累加（实测 {}）",
            d.tools[0].output.len()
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
}
