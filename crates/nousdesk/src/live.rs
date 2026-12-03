//! 流式接收：tokio 侧读 SSE 攒进共享状态，UI 侧 16ms 取一次。
//!
//! **一个 token 一次 `cx.notify()` 是这一层最容易犯的错。** 所以分成两半：
//! - `Live::ingest`（tokio 任务里跑）：只改内存，不碰 UI。
//! - `Live::drain`（UI 侧 16ms 定时器里跑）：把攒下的文字取出来写进气泡。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use nous_engine::{Envelope, ResyncPolicy, SseEvent};

use crate::session_nav::entry_key;

/// 共享给 tokio 任务和 UI 的那份「正在生成的消息」。
#[derive(Default)]
pub struct LiveState {
    /// contentIndex → 已累积的文字。
    blocks: HashMap<usize, String>,
    /// 有没有新内容，UI 取走之后清掉。
    dirty: bool,
    /// 这一轮生成结束了。
    done: bool,
    /// 出错 / 没答上来，给 UI 显示一句话。
    error: Option<String>,
    /// 连上时引擎给的 `snapshot` 说「此刻没有正在生成的消息」。
    ///
    /// 这条是「粘住不动」的救命信息：上游报错（比如模型 id 不存在）时，失败事件可能在
    /// 我们订阅**之前**就发完了，之后这条流只剩一个空 snapshot，永远等不到 `message_end`。
    /// UI 靠它决定「再等几秒还是直接判这一轮没起来」。
    idle_snapshot: bool,
    /// SSE 首帧 `snapshot.entries[]` 带的时间戳：entry id（字符串）→ epoch ms。
    /// 按天分组目录读它。UI 每 16ms 来 drain 一次，只在「快照来了」时更新，
    /// 平时不碰 —— 目录不因此产生任何新状态。
    times: HashMap<String, i64>,
    /// 首帧到过没有（哪怕 entries 是空的，也说明「这份会话没有时间信息」）。
    snapshot_seen: bool,
    /// `times` 有没有变，UI 取走后清掉。
    times_dirty: bool,
    /// 工具卡片：名字和输出**分开存**。
    /// 以前是一个 `(id, "名字+输出")` 的二元组，名字会被拼到输出前面（「read第一段…」）——
    /// 以前没人渲染工具卡片所以看不出来，但谁先画谁踩。
    tools: Vec<ToolRun>,
    /// #79：最近一次**权威快照**（`pi.live` 全量 + 活任务 + 未收场提交 + 文档 + 等待键 +
    /// 上下文边界）。快照是**替换基线**，不是叠加 —— 每次来一帧整份换掉。
    ///
    /// 状态机（Desk-A1 #80 起）读的是这一份，而不是 `streaming + done` 两个布尔：
    /// 那几个布尔答不了「run 还在跑、只是这一条消息结束了」这种局面。
    snapshot: Option<SnapshotState>,
    /// 收到了我们看不懂、但会改关键状态的帧 —— UI 该去权威重拉（重连拿新快照）。
    ///
    /// `#79` 判据 4：**关键状态事件不能因为未知而被当成没有发生**。
    resync: Option<ResyncRequest>,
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
}

/// 一次权威快照。**整份替换**，不做增量合并（快照就是基线）。
///
/// 每一件都来自 `wire.md` §「首帧 snapshot」的表；缺的键在 `SseEvent` 里是
/// `None` / 空表，所以这里没有「有没有这一件」的二义：老引擎没有 = 空。
// `#79` 的边界是「承接契约，不写状态机」：这一份基线现在只由 `ingest_frame` 填、
// 由 `Drained` 递给 UI 线程，真正读它的状态机是 Desk-A1 #80（run / submission /
// connection 分家）与 Desk-A2 #81（工具时间线）。
//
// 每个字段都标了 `#[expect(dead_code, reason = "由 #80 消费")]`（`cfg_attr(not(test), …)`
// 是为了让单测读它时不报「expectation 没兑现」）：**这不是永久豁免** —— #80 接上、字段
// 真被读之后，这个 expect 会变成「未兑现的预期」而报警，正好提醒把它摘掉。
// 测试里读的字段（`tasks` / `envelope` / `live`(经方法) / `signals`(经方法)）用 cfg 版本，
// 测试不读的（`submissions` / `documents` / `context`）直接 expect。
#[derive(Debug, Clone, Default)]
pub struct SnapshotState {
    /// 快照的切点（`sessionId` + `seq`）。之后的帧 `seq` 只会更大（不保证 +1）。
    #[cfg_attr(not(test), expect(dead_code, reason = "由 #80 消费"))]
    pub envelope: Envelope,
    /// 完整 `pi.live`。
    #[cfg_attr(not(test), expect(dead_code, reason = "由 #80 消费"))]
    pub live: nous_engine::Live,
    /// 活的 `tasks`（`status != "terminal"`），id 升序。
    #[cfg_attr(not(test), expect(dead_code, reason = "由 #80 / #81 消费"))]
    pub tasks: Vec<nous_engine::Task>,
    /// 还没收场的提交，id 升序 = 队列顺序。
    #[expect(dead_code, reason = "由 #80 / #82 消费")]
    pub submissions: Vec<nous_engine::SubmissionEntry>,
    /// 会话作用域文档的当前值（`pi.inbox` / `pi.agent` …）。
    #[expect(dead_code, reason = "由 #80 消费（pi.inbox 见 nous_engine::InboxState）")]
    pub documents: Vec<nous_engine::DocumentValue>,
    /// 还没消费 / 没过期的等待键。
    #[cfg_attr(not(test), expect(dead_code, reason = "由 #80 / #85 消费"))]
    pub signals: Vec<nous_engine::Signal>,
    /// 当前上下文起点与 reset / compaction 边界。
    #[expect(dead_code, reason = "由 #80 消费")]
    pub context: Option<nous_engine::ContextBoundary>,
}

impl SnapshotState {
    /// run 还在跑吗（`pi.live.run` 有值）。**这不是「正在生成一条消息」** ——
    /// afterRun / onYield 的时候 run 在跑、消息已经收尾了。
    #[cfg_attr(not(test), expect(dead_code, reason = "由 #80 消费"))]
    pub fn run_active(&self) -> bool {
        self.live.run.is_some()
    }

    /// run 的身份（= generation 的那个任务）。
    #[cfg_attr(not(test), expect(dead_code, reason = "由 #80 消费"))]
    pub fn run_id(&self) -> Option<i64> {
        self.live.run_id()
    }

    /// 这条会话此刻在等哪些 signal（`arrived:false` 的那些）。
    #[cfg_attr(not(test), expect(dead_code, reason = "由 #80 / #85 消费"))]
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

#[derive(Clone, Default)]
pub struct Live(Arc<Mutex<LiveState>>);

impl Live {
    pub fn new() -> Self {
        Self::default()
    }

    /// 开始新一轮：清掉上一轮的残留，**不换 Arc**。
    ///
    /// 常连 SSE 的合帧循环靠 `Arc::ptr_eq` 认身份；`send()` 里如果直接
    /// `Live::new()`，循环会以为「换轮了」当场退场，新的一轮就再也没人合帧。
    pub fn reset_round(&self) {
        let mut state = self.0.lock().unwrap();
        state.blocks.clear();
        state.dirty = false;
        state.done = false;
        state.error = None;
        state.idle_snapshot = false;
        state.tools.clear();
        // `#79`：**重拉请求必须清**。它是「上一条流」里某帧的身份（`sessionId` + `seq`），
        // 留着的话下一轮第一帧就会拿一条陈旧的请求去断流重连 —— 白断一次。
        state.resync = None;
        // 换一轮不清时间：目录按天分组靠它，清了会闪回「更早」。
        // 也不清 `snapshot`：它是**最近一次权威基线**，清掉只会让读它的人（Desk-A1 #80）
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
        // 关键状态被一条我们看不懂的帧动过 → 让 UI 权威重拉（`#79` 判据 4）。
        // 认识的帧不走这里：它们已经落进强类型，消费方自己会处理。
        if frame.resync_policy() == ResyncPolicy::Refetch {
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
        }
        ingest_into(&mut state, &frame.event, frame.envelope);
    }

    /// 取走那条重拉请求（读流那只 tokio 任务用：它决定断开重连，取走之后不重复触发）。
    pub fn take_resync(&self) -> Option<ResyncRequest> {
        self.0.lock().unwrap().resync.take()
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
        if event.resync_policy() == ResyncPolicy::Refetch {
            log::warn!(
                "看不懂的帧会改关键状态（type={}）：请求权威重拉",
                event.type_name()
            );
            state.resync = Some(ResyncRequest {
                event: event.type_name().to_string(),
                session_id: None,
                seq: None,
            });
            state.dirty = true;
        }
        ingest_into(&mut state, event, Envelope::default());
    }

    pub fn fail(&self, message: String) {
        let mut state = self.0.lock().unwrap();
        state.error = Some(message);
        state.done = true;
        state.dirty = true;
    }

    /// 传输层断了（SSE 掉线 / 读超时 / 连不上）。**这不是「这一轮生成失败」**。
    ///
    /// 两条通道必须分开（`notes/engine.md` §7.4.2）：
    /// - 这一条：只记一句话给日志，**不写 `error`、不置 `done`、不置 dirty** ——
    ///   红条与错误音只留给真的 `task_failed` / `submission.unanswered`，
    ///   否则「180 秒没数据断一下」会被说成「模型答挂了」，用户就去重试一个没坏的东西。
    /// - 连接状态本身（断没断 / 下次重连还有多久）归 `nous_engine::link` 那台状态机，
    ///   由 `app.rs` 的 `start_stream` 驱动；这里不存第二份。
    ///
    /// 断线时**不清 `blocks`**：重连回来引擎先推一帧 snapshot，正在生成的字要能接上
    /// （`live.rs` 的 `ingest` 那一段，别动）。
    pub fn note_transport(&self, why: &str) {
        log::warn!("SSE 传输层断开（不是这一轮失败，不出红条）：{why}");
    }

    /// UI 侧：有变化就把整份文字取走（按 contentIndex 拼好）。没有就回 None。
    pub fn drain(&self) -> Option<Drained> {
        let mut state = self.0.lock().unwrap();
        if !state.dirty {
            return None;
        }
        state.dirty = false;
        let mut indexes: Vec<usize> = state.blocks.keys().copied().collect();
        indexes.sort_unstable();
        let text = indexes
            .into_iter()
            .filter_map(|i| state.blocks.get(&i).cloned())
            .collect::<Vec<_>>()
            .join("");
        Some(Drained {
            text,
            done: state.done,
            error: state.error.clone(),
            idle_snapshot: state.idle_snapshot,
            tools: state.tools.clone(),
            times: if state.times_dirty {
                state.times_dirty = false;
                Some(state.times.clone())
            } else {
                None
            },
            snapshot: state.snapshot.clone(),
            usage_dirty: state.usage_dirty,
        })
    }
}

// `#79`：这一份是「协议层 → UI 线程」的交接形状。`snapshot` 现在只有单测在读，真正的
// 消费方是 Desk-A1 #80 的状态机。重同步（`resync`）不走这里 —— 它由读流那只 tokio 任务
// 直接 `take_resync()` 取走（`app.rs`），若也从 `Drained` 取会两边抢、把请求吞掉。
pub struct Drained {
    pub text: String,
    pub done: bool,
    pub error: Option<String>,
    /// 见 `LiveState::idle_snapshot`。
    pub idle_snapshot: bool,
    pub tools: Vec<ToolRun>,
    /// 首帧时间戳有没有变（变了就把整张表递给 UI，目录重算一次）。
    pub times: Option<HashMap<String, i64>>,
    /// 最近一次权威快照（`#79`）。UI 只在它变了的时候整份替换本地状态。
    #[cfg_attr(not(test), expect(dead_code, reason = "由 #80 消费"))]
    pub snapshot: Option<SnapshotState>,
    /// `usage_changed` 事件到过（Desk-A8 / #87 判据 5）。UI 据此软失效用量缓存，
    /// 不主动拉全量、不重建六屏。
    #[cfg_attr(not(test), expect(dead_code, reason = "由 #80 消费"))]
    pub usage_dirty: bool,
}

/// 真正的「事件 → 内存状态」搬运。**不碰 UI、不碰 IO。**
///
/// 拆成自由函数是为了让 `ingest`（没有信封的老形状）与 `ingest_frame`（`#156` 的信封）
/// 共用同一份语义 —— 两份实现迟早漂成「带信封的那条不更新 `idle_snapshot`」。
fn ingest_into(state: &mut LiveState, event: &SseEvent, envelope: Envelope) {
    match event {
        SseEvent::Snapshot(snapshot) => {
            let (generation, entries) = (&snapshot.generation, &snapshot.entries);
            let (live, tasks) = (&snapshot.live, &snapshot.tasks);
            let (submissions, documents) = (&snapshot.submissions, &snapshot.documents);
            let (signals, context) = (&snapshot.signals, &snapshot.context);
            // 快照里的全量历史带着 `model[].timestamp`。只取时间，不取正文 ——
            // 历史的真相仍是 GET /v1/entries。
            let mut times = HashMap::new();
            for e in entries {
                if let Some(ts) = e.timestamp() {
                    times.insert(entry_key(&e.id), ts);
                }
            }
            if !times.is_empty() || !state.snapshot_seen {
                state.times = times;
                state.snapshot_seen = true;
                state.times_dirty = true;
            }
            // `#79`：快照是**替换基线**。整份换掉 —— 不做增量合并，那是「叠加」，
            // 重连之后会留下上一份基线里的死对象（已经收场的 task / 已经投过的 signal）。
            state.snapshot = Some(SnapshotState {
                envelope,
                live: live.clone().unwrap_or_default(),
                tasks: tasks.clone(),
                submissions: submissions.clone(),
                documents: documents.clone(),
                signals: signals.clone(),
                context: context.clone(),
            });
            // 常连：刚连上（或重连）时引擎先推一帧 snapshot。有正在生成的消息就续上，
            // 没有就只当「连上了」。**别把它当错误，也别清空已有内容。**
            if let Some(text) = generation
                .as_ref()
                .and_then(|g| g.message.clone())
                .and_then(|m| message_text(&Some(m)))
                && !text.is_empty()
            {
                state.blocks.clear();
                state.blocks.insert(0, text);
                state.done = false;
                state.error = None;
                state.dirty = true;
            }
            // 快照里**没有**正在生成的消息 = 此刻是空的（这一轮结束过、或者还没轮到它）。
            // UI 靠这个决定「再等 8 秒就判这一轮没起来」，不然会永远停在「停止」。
            state.idle_snapshot = generation
                .as_ref()
                .and_then(|g| g.message.as_ref())
                .is_none();
            state.dirty = true;
        }
        SseEvent::MessageStart { message, .. } => {
            if message.as_ref().and_then(|m| m.role.as_deref()) == Some("assistant") {
                state.blocks.clear();
                // 常连的流可能已经结束过一轮：`done` 不复位，下一轮的第一帧就会被
                // 当成「结束了」，气泡当场被清掉。
                state.done = false;
                state.error = None;
                state.dirty = true;
            }
        }
        SseEvent::MessageUpdate { changes, .. } => {
            for change in changes {
                match change {
                    // 块开头：block 里已经有全文（可能为空）。
                    nous_engine::Change::TextStart {
                        content_index,
                        block,
                    } => {
                        if let Some(text) = block_text(block) {
                            state.blocks.insert(*content_index, text);
                            state.dirty = true;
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
                        state
                            .blocks
                            .entry(*content_index)
                            .or_default()
                            .push_str(delta);
                        state.dirty = true;
                    }
                    nous_engine::Change::Block {
                        content_index,
                        block,
                    } => {
                        state
                            .blocks
                            .insert(*content_index, block_text(block).unwrap_or_default());
                        state.dirty = true;
                    }
                    nous_engine::Change::Message { message } => {
                        // 结束时给整条：以它为准。
                        if let Some(text) = message_text(message) {
                            state.blocks.clear();
                            state.blocks.insert(0, text);
                            state.dirty = true;
                        }
                    }
                    // 未知 change 保留在 `sse.rs` 里给日志用；正文增量重拉也补不出来
                    // （真相在 entry 里，收尾的 `message_end` 会到）。
                    nous_engine::Change::Other { type_name, .. } => {
                        log::debug!("不认识的 change（正文增量）：{type_name}");
                    }
                }
            }
        }
        SseEvent::MessageEnd { entry, .. } => {
            if entry.as_ref().map(|e| e.kind.as_str()) == Some("pi.assistant") {
                state.done = true;
                state.dirty = true;
            }
        }
        SseEvent::ToolExecutionStart {
            tool_call_id,
            tool_name,
            parent_call_id,
        } => {
            // 嵌套工具（`parentCallId` 有值）不在这里开卡片：`#79` 的边界是「承接契约」，
            // 工具时间线归 Desk-A2 #81。现在只把顶层槽开出来（与改动前行为一致），
            // 嵌套的那条记一行日志 —— 不静默丢，也不假装它是顶层工具。
            if let Some(parent) = parent_call_id {
                log::debug!("嵌套工具开始：{tool_call_id}（父 {parent}）");
                return;
            }
            let name = tool_name.clone().unwrap_or_else(|| "工具".into());
            state.tools.push(ToolRun {
                id: tool_call_id.clone(),
                name,
                output: String::new(),
            });
            state.dirty = true;
        }
        SseEvent::ToolExecutionUpdate {
            tool_call_id,
            output,
        } => {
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
                run.output.push_str(&chunk);
                state.dirty = true;
            }
        }
        SseEvent::Submission { record, .. } => {
            if record.as_ref().and_then(|r| r.status.as_deref()) == Some("unanswered") {
                let why = record
                    .as_ref()
                    .and_then(|r| r.detail.clone().or_else(|| r.reason.clone()))
                    .unwrap_or_else(|| "没答上来".into());
                state.error = Some(why);
                state.done = true;
                state.dirty = true;
            }
        }
        SseEvent::TaskFailed { message, task_id } => {
            // `#79`：`task_failed` 只说「某条任务终态且 failed」，**不带前台/后台归属**。
            // 后台任务（afterRun / compaction）失败不许把前台这一轮判死 —— 归属判定
            // 归 Desk-A1 #80；这里只把 taskId 记进日志，行为保持「出红条」（改动前的样子），
            // 但不再假装自己知道是谁挂了。
            log::warn!(
                "任务失败（taskId={:?}）：{}",
                task_id,
                message.as_deref().unwrap_or("（没有消息）")
            );
            state.error = Some(message.clone().unwrap_or_else(|| "任务挂了".into()));
            state.done = true;
            state.dirty = true;
        }
        SseEvent::EntryAppended { .. } => {
            // 别的标签页 / 客户端加的东西：历史重拉会带上它（`reload` 那条路），
            // 这里不自己往 `entries` 里塞（那是 UI 线程的状态，ingest 不许碰）。
        }
        SseEvent::Other { type_name, payload } => {
            // `usage_changed`：用量文档变了。软失效 —— UI 下次打开账单屏时重拉，
            // 不随每个 token delta 拉全量（判据 5）。
            if type_name == "usage_changed" {
                state.usage_dirty = true;
                state.dirty = true;
                return;
            }
            // 关键的那些已经在 `ingest_frame` 里换成 `ResyncRequest` 了；到这里的是噪音。
            log::debug!("不认识的事件（忽略）：{type_name} {}", payload);
        }
    }
}

/// 从 `{type:"text", text:"…"}` 这种块里取正文。不是 text 块就返回 None。
fn block_text(block: &Option<serde_json::Value>) -> Option<String> {
    let block = block.as_ref()?;
    if block.get("type").and_then(|t| t.as_str()) != Some("text") {
        return None;
    }
    Some(block.get("text").and_then(|t| t.as_str())?.to_string())
}

/// 从整条 assistant message 里把 text 块拼起来（`content` 是块数组）。
fn message_text(message: &Option<serde_json::Value>) -> Option<String> {
    let message = message.as_ref()?;
    if message.get("role").and_then(|r| r.as_str()) != Some("assistant") {
        return None;
    }
    let content = message.get("content")?.as_array()?;
    let mut out = String::new();
    for block in content {
        if block.get("type").and_then(|t| t.as_str()) == Some("text") {
            if let Some(text) = block.get("text").and_then(|t| t.as_str()) {
                out.push_str(text);
            }
        }
    }
    Some(out)
}

// 测试名用中文写：读起来就是那句断言。非 snake_case 的告警在这里关掉。
#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use nous_engine::{Change, SseEvent};

    fn text_start(index: usize, text: &str) -> SseEvent {
        SseEvent::MessageUpdate {
            message_id: None,
            changes: vec![Change::TextStart {
                content_index: index,
                block: Some(serde_json::json!({ "type": "text", "text": text })),
            }],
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

    /// 构造一帧最小快照（`#79` 之后 `Snapshot` 有九个字段；测试只关心其中两三个）。
    fn snapshot(
        generation: Option<nous_engine::sse::Generation>,
        entries: Vec<nous_engine::sse::SnapshotEntry>,
    ) -> SseEvent {
        SseEvent::Snapshot(Box::new(nous_engine::Snapshot {
            session: None,
            generation,
            entries,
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

    #[test]
    fn 文字按_delta_累加_取走之后不再重复给() {
        let live = Live::new();
        live.ingest(&assistant_start());
        live.ingest(&text_start(0, ""));
        live.ingest(&text_delta(0, "你"));
        live.ingest(&text_delta(0, "好"));

        let d1 = live.drain().expect("有变化就该给");
        assert_eq!(d1.text, "你好");
        assert!(!d1.done);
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
        assert_eq!(d.text, "前半后半");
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
        assert_eq!(live.drain().expect("drain").text, "最终正文");
    }

    #[test]
    fn 新一轮_messageStart_清掉上一轮的字() {
        let live = Live::new();
        live.ingest(&assistant_start());
        live.ingest(&text_delta(0, "上一轮"));
        let _ = live.drain();

        live.ingest(&assistant_start());
        live.ingest(&text_delta(0, "这一轮"));
        assert_eq!(live.drain().expect("drain").text, "这一轮");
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
        assert_eq!(d.text, "");
    }

    #[test]
    fn 收尾时_done_置上_正文还在() {
        let live = Live::new();
        live.ingest(&assistant_start());
        live.ingest(&text_delta(0, "答完了"));
        live.ingest(&assistant_end());
        let d = live.drain().expect("drain");
        assert!(d.done, "收尾要告诉 UI 该重拉历史了");
        assert_eq!(d.text, "答完了");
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
            submission_id: None,
            request_id: None,
        });
        let d = live.drain().expect("drain");
        assert!(d.done);
        assert_eq!(d.error.as_deref(), Some("模型没回"));
    }

    #[test]
    fn task_failed_要带消息() {
        let live = Live::new();
        live.ingest(&SseEvent::TaskFailed {
            message: Some("炸了".into()),
            task_id: None,
        });
        let d = live.drain().expect("drain");
        assert_eq!(d.error.as_deref(), Some("炸了"));
        assert!(d.done);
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
        live.ingest(&snapshot(None, vec![]));
        let d = live.drain().expect("快照也算一次变化");
        assert!(d.idle_snapshot);
        assert!(d.text.is_empty());
        assert!(!d.done);
    }

    #[test]
    fn 有正在生成的消息就不是空快照() {
        let live = Live::new();
        live.ingest(&snapshot(
            Some(nous_engine::sse::Generation {
                message: Some(serde_json::json!({ "role": "assistant" })),
                ..Default::default()
            }),
            vec![],
        ));
        assert!(!live.drain().expect("drain").idle_snapshot);
    }

    #[test]
    fn 传输层断开不算这一轮失败() {
        // 归 05-B（Desk#62）：SSE 断一下是「连接断了」，不是「模型答挂了」。
        // 以前 `start_stream` 在这里调 `fail()`：180 秒没数据就跳红条 + 错误音，
        // 用户去重试一个压根没坏的东西。
        let live = Live::new();
        live.ingest(&assistant_start());
        live.ingest(&text_delta(0, "写了一半"));
        assert_eq!(live.drain().expect("drain").text, "写了一半");

        live.note_transport("error decoding response body");
        assert!(
            live.drain().is_none(),
            "断线本身没有新内容要给 UI —— 更不能给一条 error（那就是红条）"
        );

        // 重连回来引擎补一帧 snapshot：字接得上，也没被当成失败。
        live.ingest(&snapshot(
            Some(nous_engine::sse::Generation {
                message: Some(serde_json::json!({
                    "role": "assistant",
                    "content": [{ "type": "text", "text": "写了一半，接着写" }]
                })),
                ..Default::default()
            }),
            vec![],
        ));
        let d = live.drain().expect("快照算一次变化");
        assert_eq!(d.text, "写了一半，接着写");
        assert_eq!(d.error, None, "断线不许走到 error —— 红条只留给 task_failed / unanswered");
        assert!(!d.done, "断线不是「这一轮结束了」");

        // 真的失败了照样出红条：分家后两种通道各走各的，不互相吞掉。
        live.ingest(&SseEvent::TaskFailed {
            message: Some("炸了".into()),
            task_id: None,
        });
        let d = live.drain().expect("drain");
        assert_eq!(d.error.as_deref(), Some("炸了"));
        assert!(d.done);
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
        live.ingest_frame(&nous_engine::Frame::with_envelope(
            SseEvent::Snapshot(Box::new(nous_engine::Snapshot {
                live: Some(nous_engine::Live {
                    run: Some(nous_engine::Run {
                        task_id: Some(70),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                tasks: vec![nous_engine::Task {
                    id: 71,
                    kind: Some("pi.tool".into()),
                    ..Default::default()
                }],
                signals: vec![nous_engine::Signal {
                    task_id: Some(71),
                    signal: "ci.done".into(),
                    key: "ci-1".into(),
                    arrived: false,
                    ..Default::default()
                }],
                ..Default::default()
            })),
            nous_engine::Envelope {
                session_id: Some(1),
                seq: Some(4),
                seq_from: None,
            },
        ));
        let first = live.drain().expect("快照算变化").snapshot.expect("有基线");
        assert_eq!(first.envelope.seq, Some(4));
        assert!(first.run_active());
        assert_eq!(first.run_id(), Some(70));
        assert_eq!(first.tasks.len(), 1);
        assert_eq!(first.waiting_signals().count(), 1);

        // 第二份快照：run 结束、任务收场、signal 没了。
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
        let second = live.drain().expect("快照算变化").snapshot.expect("有基线");
        assert_eq!(second.envelope.seq, Some(9), "切点跟着新快照走");
        assert!(!second.run_active(), "旧基线里的 run 不许留着");
        assert!(second.tasks.is_empty());
        assert_eq!(second.waiting_signals().count(), 0);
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
        // 再放一条回去，然后换轮。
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
        live.ingest_frame(&nous_engine::Frame::with_envelope(
            SseEvent::Other {
                type_name: "inbox_update".into(),
                payload: serde_json::json!({}),
            },
            nous_engine::Envelope {
                session_id: Some(1),
                seq: Some(11),
                seq_from: None,
            },
        ));
        live.reset_round();
        assert!(live.take_resync().is_none(), "换轮之后不该还挂着上一条流的请求");
    }

    /// 老引擎一帧都不带信封：`ingest` 这条路照样工作（不许因为缺 `seq` 就罢工）。
    #[test]
    fn 没有信封的老帧照样工作() {
        let live = Live::new();
        live.ingest(&snapshot(None, vec![]));
        let d = live.drain().expect("快照算变化");
        assert!(d.idle_snapshot);
        assert_eq!(
            d.snapshot.expect("基线在").envelope,
            nous_engine::Envelope::default()
        );
    }

    /// `task_failed` 带 `taskId`：现在只记日志，但**不许**因为多了这个字段就丢掉消息。
    #[test]
    fn task_failed_带_taskId_照样出红条() {
        let live = Live::new();
        live.ingest(&SseEvent::TaskFailed {
            message: Some("后台任务炸了".into()),
            task_id: Some(serde_json::json!(701)),
        });
        let d = live.drain().expect("drain");
        assert_eq!(d.error.as_deref(), Some("后台任务炸了"));
        assert!(d.done);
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
}
