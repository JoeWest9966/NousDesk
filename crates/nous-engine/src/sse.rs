//! SSE 帧解析：把 `bytes_stream` 转成 [`Frame`] 流。
//!
//! 只做三件事：按空行切帧、剥出**信封**（`sessionId` / `seq` / `seqFrom`）、把事件体喂给 serde。
//! 不存状态、不攒整条消息 —— 攒是 UI 层的事（16ms 合帧）。
//!
//! 切帧按**字节**做，不先转 String：一个中文字 3 字节，TCP 完全可能在中间切开，
//! 逐 chunk 转码就会把半个字变成 U+FFFD（流式回答里偶发「丢字/花屏」）。
//! 所以：字节缓冲 → 切出完整帧 → 再 UTF-8 解码。
//!
//! 心跳（`: keepalive`）和 `retry:` 这种没有 `data:` 的帧**静默跳过**：
//! 它们在 SSE 规范里是合法的，当成错误会让整条流在生成途中断掉。
//!
//! # 信封（Nous #156，Desk #79）
//!
//! 每一帧都带 `sessionId`（哪条会话）+ `seq`（哪一次提交）；合帧跨提交时另有 `seqFrom`
//! （合并的第一条提交，`seq` 是最后一条）。信封是**加法**：事件体一个字段都没改。
//!
//! 三条铁律，全在这一层体现：
//!
//! 1. **`seq` 跳号不是丢帧**：一条提交可以产 0 帧，所以这里绝不按 `seq + 1` 校验。
//!    唯一认丢帧的方式是连接被关（重连拿新 `snapshot`，见 [`Frame::is_snapshot`]）。
//! 2. **身份不是下标**：能挂对象的键只有 `sessionId` / `seq` / `taskId` / `submissionId` /
//!    `requestId` / `callId` / `parentCallId` / `entryId` / `messageId`。`contentIndex`
//!    是块下标，不是身份。
//! 3. **未知事件不许被当成「没发生」**：不认识的事件保留 `type` 与原始 payload，
//!    并按 [`SseEvent::resync_policy`] 决定要不要让 UI 权威重拉（见 [`ResyncPolicy`]）。

use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures_util::Stream;
use serde::{Deserialize, Deserializer};

#[derive(Debug, thiserror::Error)]
pub enum SseError {
    #[error("HTTP 流断了：{0}")]
    Transport(String),
    #[error("一帧看不懂：{0}")]
    Parse(String),
}

// ── 信封 ────────────────────────────────────────────────────────────────

/// 一帧的信封：`sessionId` + `seq` +（只在合帧跨提交时有的）`seqFrom`。
///
/// 三个都是 `Option`：老引擎一帧都不带，那不是错误 —— 只是「这条流没有身份」，
/// 客户端退回按到达顺序处理（`wire.md` 的「新旧矩阵」写着这条）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Envelope {
    pub session_id: Option<i64>,
    /// 这一帧对应的**最后一次**提交序。
    pub seq: Option<i64>,
    /// 合帧跨提交时**第一条**提交序。单提交帧不带它。
    pub seq_from: Option<i64>,
}

/// 一帧：事件体 + 信封。
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub event: SseEvent,
    pub envelope: Envelope,
}

impl Frame {
    pub fn new(event: SseEvent) -> Self {
        Self {
            event,
            envelope: Envelope::default(),
        }
    }

    pub fn with_envelope(event: SseEvent, envelope: Envelope) -> Self {
        Self { event, envelope }
    }

    pub fn session_id(&self) -> Option<i64> {
        self.envelope.session_id
    }

    pub fn seq(&self) -> Option<i64> {
        self.envelope.seq
    }

    /// 这一帧覆盖的提交区间：`(第一条, 最后一条)`。只有 `seq` 时两头相同。
    pub fn seq_span(&self) -> Option<(i64, i64)> {
        let last = self.envelope.seq?;
        Some((self.envelope.seq_from.unwrap_or(last), last))
    }

    pub fn is_snapshot(&self) -> bool {
        matches!(self.event, SseEvent::Snapshot(_))
    }

    /// 这条帧要不要让 UI 权威重拉（重连 `snapshot` / 重读历史）。
    pub fn resync_policy(&self) -> ResyncPolicy {
        self.event.resync_policy()
    }
}

impl<'de> Deserialize<'de> for Frame {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        let value = serde_json::Value::deserialize(deserializer)?;
        let serde_json::Value::Object(object) = value else {
            return Err(D::Error::custom("SSE 帧必须是 JSON 对象"));
        };
        let mut object = object;
        let take = |object: &mut serde_json::Map<String, serde_json::Value>, key: &str| {
            object.remove(key).and_then(|value| match value {
                serde_json::Value::Null => None,
                other => other.as_i64(),
            })
        };
        let envelope = Envelope {
            session_id: take(&mut object, "sessionId"),
            seq: take(&mut object, "seq"),
            seq_from: take(&mut object, "seqFrom"),
        };
        let event: SseEvent = serde_json::from_value(serde_json::Value::Object(object))
            .map_err(D::Error::custom)?;
        Ok(Self { event, envelope })
    }
}

// ── 事件 ────────────────────────────────────────────────────────────────

/// qrd3wh `/v1/sessions/:id/events` 的一帧事件体（信封已剥掉）。
///
/// 强类型的只有 `wire.md` **点名依赖**的那些；其余一律 [`SseEvent::Other`] ——
/// 保留 `type` 与原始 payload，`nous_wire` 那边是「丢掉 type 的 Unknown」，我们不吃那一套：
/// 丢掉 type 就再也没法按名字判定「这一条会不会改变关键状态」。
#[derive(Debug, Clone, PartialEq)]
pub enum SseEvent {
    /// 重连第一帧，也是**完整基线**（`wire.md` §「首帧 snapshot」）。
    ///
    /// 载荷装箱（[`Snapshot`]）：这个变体 1.5KB，而 `message_update` 只有几十字节 ——
    /// 不装箱的话**每一帧**都得搬 1.5KB，流式回答里一秒钟几十次。
    Snapshot(Box<Snapshot>),
    MessageStart {
        message: Option<RoleMessage>,
        /// `= entry.id`。流式中的那条消息还没有它（收尾时才有）。
        message_id: Option<String>,
    },
    MessageUpdate {
        changes: Vec<Change>,
        message_id: Option<String>,
    },
    MessageEnd {
        entry: Option<KindEntry>,
        message_id: Option<String>,
    },
    EntryAppended {
        entry: Option<KindEntry>,
    },
    Submission {
        record: Option<SubmissionRecord>,
        /// 哪一次提交（durable 身份，别用到达顺序）。
        submission_id: Option<serde_json::Value>,
        /// 幂等锚。
        request_id: Option<String>,
    },
    TaskFailed {
        message: Option<String>,
        /// 哪条任务挂了。`task_failed` 只说「终态且 failed」，不带前台/后台的归属 ——
        /// 后台任务失败**不许**被当成前台这一轮失败（归属判定在 UI 层按 taskId 做）。
        task_id: Option<serde_json::Value>,
    },
    ToolExecutionStart {
        tool_call_id: String,
        tool_name: Option<String>,
        /// 嵌套工具才有（`= <父 callId>/<key>` 的前缀）。
        parent_call_id: Option<String>,
    },
    ToolExecutionUpdate {
        tool_call_id: String,
        output: Option<serde_json::Value>,
    },
    /// 不认识的事件：**保留 type 与原始 payload**。
    ///
    /// 不 panic、不断连接，但也不是「什么都没发生」—— 见 [`SseEvent::resync_policy`]。
    Other {
        type_name: String,
        payload: serde_json::Value,
    },
}

/// `snapshot` 的载荷。九个键逐条对应 `wire.md` §「首帧 snapshot」的表；
/// 老引擎缺的键一律 `None` / 空表（**不许编**）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    /// `GET /v1/sessions` 里那一条。**不具名解析**：形状归引擎，解析失败不许把整帧弄丢。
    pub session: Option<serde_json::Value>,
    /// 正在生成的半截消息（= `live.generation.message`）。
    pub generation: Option<Generation>,
    /// 历史 entry，**新的在前**。唯一的时间源（`model[].timestamp`）。
    pub entries: Vec<SnapshotEntry>,
    /// 完整 `pi.live`。老引擎没有这个键 → `None`。
    pub live: Option<Live>,
    /// 活的 `tasks`（`status != "terminal"`），id 升序。
    pub tasks: Vec<Task>,
    /// 还没收场的提交，**id 升序 = 队列顺序**。
    pub submissions: Vec<SubmissionEntry>,
    /// 会话作用域文档的当前值（`pi.inbox` / `pi.agent` …）。
    pub documents: Vec<DocumentValue>,
    /// 还没消费 / 没过期的等待键。
    pub signals: Vec<Signal>,
    /// 当前 context 起点与 reset / compaction 边界。
    pub context: Option<ContextBoundary>,
}

impl SseEvent {
    /// 这一条帧要不要让 UI 权威重拉。
    ///
    /// 只对**不认识**的事件有意义：认识的都已经落进强类型了，UI 自己会消费。
    /// 未知事件的判定按 `type` 名字的**族**做（[`CRITICAL_FAMILIES`]），因为
    /// 「未知」不等于「不重要」：
    ///
    /// - 一条 `run_end` / `compaction_end` / `inbox_update` 被当成没发生，界面就会
    ///   永远停在「正在生成」或者「还没压缩」—— 这类必须重拉。
    /// - 一条 `typing_indicator` 之类被忽略是安全的。
    ///
    /// 保守方向是明确的：**判不出来就重拉**。重拉一次 `snapshot` 的代价是几十 KB，
    /// 猜错的代价是界面说谎。
    pub fn resync_policy(&self) -> ResyncPolicy {
        match self {
            SseEvent::Other { type_name, .. } => {
                let name = type_name.to_ascii_lowercase();
                let critical = CRITICAL_FAMILIES.iter().any(|family| name.starts_with(family))
                    || CRITICAL_NAMES.contains(&name.as_str());
                if critical {
                    ResyncPolicy::Refetch
                } else {
                    ResyncPolicy::Ignore
                }
            }
            // 认识的帧都被消费了；`message_update` 里未知的 change 只可能是正文/思考块，
            // 重拉也补不出它（正文的真相在 entry 里，而 entry 收尾时会来一条 `message_end`）。
            _ => ResyncPolicy::Ignore,
        }
    }

    /// 事件的 `type` 字面量（`Other` 保留原值）。
    pub fn type_name(&self) -> &str {
        match self {
            SseEvent::Snapshot(_) => "snapshot",
            SseEvent::MessageStart { .. } => "message_start",
            SseEvent::MessageUpdate { .. } => "message_update",
            SseEvent::MessageEnd { .. } => "message_end",
            SseEvent::EntryAppended { .. } => "entry_appended",
            SseEvent::Submission { .. } => "submission",
            SseEvent::TaskFailed { .. } => "task_failed",
            SseEvent::ToolExecutionStart { .. } => "tool_execution_start",
            SseEvent::ToolExecutionUpdate { .. } => "tool_execution_update",
            SseEvent::Other { type_name, .. } => type_name,
        }
    }
}

/// 未知事件的处理方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResyncPolicy {
    /// 忽略（并记一行日志）。
    Ignore,
    /// **权威重拉**：这条变化我们看不懂，但看懂了会改变界面 —— 重连拿新 `snapshot`。
    Refetch,
}

/// 会改变 agent 权威状态的未知事件**族**（前缀）。
///
/// 来源：`wire.md` 的事件全集（`run_start` / `run_end` / `turn_start` / `turn_end` /
/// `inbox_update` / `agent_changed` / `usage_changed` / `auto_retry_*` / `deferred_poll` /
/// `tool_execution_end` / `compaction_*`）+ Nous #132 那批票里的状态名（task / signal /
/// gate / approval / reset / handoff / park / sleep / wake / nested）。
///
/// 加新族之前先问一句：「漏掉这一条，界面会不会停在错误的状态上？」会 → 加进来。
pub const CRITICAL_FAMILIES: &[&str] = &[
    "run_",
    "turn_",
    "task_",
    "submission",
    "inbox",
    "compaction",
    "signal",
    "gate",
    "approval",
    "reset",
    "handoff",
    "agent_",
    "usage_",
    "auto_retry",
    "retry",
    "deferred",
    "tool_execution",
    "nested",
    "park",
    "sleep",
    "wake",
    "queue",
];

/// 不带下划线、但同样关键的名字（整名相等，不走前缀）。
pub const CRITICAL_NAMES: &[&str] = &["abort", "aborted", "steer", "followup", "follow_up"];

impl<'de> Deserialize<'de> for SseEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        let value = serde_json::Value::deserialize(deserializer)?;
        let serde_json::Value::Object(mut object) = value else {
            return Err(D::Error::custom("SSE 事件必须是 JSON 对象"));
        };
        // 直接解 `SseEvent`（没走 `Frame`）时信封也在这里剥掉，免得它混进 `Other.payload`。
        for key in ["sessionId", "seq", "seqFrom"] {
            object.remove(key);
        }
        let type_name = object
            .remove("type")
            .and_then(|value| value.as_str().map(str::to_string))
            .ok_or_else(|| D::Error::custom("SSE 事件缺 type"))?;
        let body = serde_json::Value::Object(object);
        // 每种事件一个只含自己的字段的中间体，`unknown` 一律进 `extra`。
        let event = match type_name.as_str() {
            "snapshot" => {
                let body: SnapshotBody = serde_json::from_value(body).map_err(D::Error::custom)?;
                SseEvent::Snapshot(Box::new(Snapshot {
                    session: body.session,
                    generation: body.generation,
                    entries: body.entries,
                    live: body.live,
                    tasks: body.tasks,
                    submissions: body.submissions,
                    documents: body.documents,
                    signals: body.signals,
                    context: body.context,
                }))
            }
            "message_start" => {
                let body: MessageStartBody = serde_json::from_value(body).map_err(D::Error::custom)?;
                SseEvent::MessageStart {
                    message: body.message,
                    message_id: body.message_id,
                }
            }
            "message_update" => {
                let body: MessageUpdateBody = serde_json::from_value(body).map_err(D::Error::custom)?;
                SseEvent::MessageUpdate {
                    changes: body.changes,
                    message_id: body.message_id,
                }
            }
            "message_end" => {
                let body: MessageEndBody = serde_json::from_value(body).map_err(D::Error::custom)?;
                SseEvent::MessageEnd {
                    entry: body.entry,
                    message_id: body.message_id,
                }
            }
            "entry_appended" => {
                let body: EntryAppendedBody = serde_json::from_value(body).map_err(D::Error::custom)?;
                SseEvent::EntryAppended { entry: body.entry }
            }
            "submission" => {
                let body: SubmissionBody = serde_json::from_value(body).map_err(D::Error::custom)?;
                SseEvent::Submission {
                    record: body.record,
                    submission_id: body.submission_id,
                    request_id: body.request_id,
                }
            }
            "task_failed" => {
                let body: TaskFailedBody = serde_json::from_value(body).map_err(D::Error::custom)?;
                SseEvent::TaskFailed {
                    message: body.message,
                    task_id: body.task_id,
                }
            }
            "tool_execution_start" => {
                let body: ToolStartBody = serde_json::from_value(body).map_err(D::Error::custom)?;
                SseEvent::ToolExecutionStart {
                    tool_call_id: body.tool_call_id,
                    tool_name: body.tool_name,
                    parent_call_id: body.parent_call_id,
                }
            }
            "tool_execution_update" => {
                let body: ToolUpdateBody = serde_json::from_value(body).map_err(D::Error::custom)?;
                SseEvent::ToolExecutionUpdate {
                    tool_call_id: body.tool_call_id,
                    output: body.output,
                }
            }
            _ => SseEvent::Other {
                type_name,
                payload: body,
            },
        };
        Ok(event)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotBody {
    #[serde(default)]
    session: Option<serde_json::Value>,
    #[serde(default)]
    generation: Option<Generation>,
    #[serde(default)]
    entries: Vec<SnapshotEntry>,
    #[serde(default)]
    live: Option<Live>,
    #[serde(default)]
    tasks: Vec<Task>,
    #[serde(default)]
    submissions: Vec<SubmissionEntry>,
    #[serde(default)]
    documents: Vec<DocumentValue>,
    #[serde(default)]
    signals: Vec<Signal>,
    #[serde(default)]
    context: Option<ContextBoundary>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessageStartBody {
    #[serde(default)]
    message: Option<RoleMessage>,
    #[serde(default)]
    message_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessageUpdateBody {
    #[serde(default)]
    changes: Vec<Change>,
    #[serde(default)]
    message_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessageEndBody {
    #[serde(default)]
    entry: Option<KindEntry>,
    #[serde(default)]
    message_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct EntryAppendedBody {
    #[serde(default)]
    entry: Option<KindEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubmissionBody {
    #[serde(default)]
    record: Option<SubmissionRecord>,
    #[serde(default)]
    submission_id: Option<serde_json::Value>,
    #[serde(default)]
    request_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaskFailedBody {
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    task_id: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToolStartBody {
    tool_call_id: String,
    #[serde(default)]
    tool_name: Option<String>,
    #[serde(default)]
    parent_call_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToolUpdateBody {
    tool_call_id: String,
    #[serde(default)]
    output: Option<serde_json::Value>,
}

// ── 快照的子形状（Nous #156 逐条钉过；未知字段原样收）─────────────────────

/// `snapshot.generation`：正在生成的那条。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Generation {
    /// 有值 = 重连后接着收这条消息的增量。
    #[serde(default)]
    pub message: Option<serde_json::Value>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// SSE 首帧 `snapshot.entries[]` 里的一条。
///
/// `GET /v1/entries` 不给时间，但快照里每条的 `model[].timestamp` 带着落库时刻
/// （epoch ms）。桌面端按天分组目录读它 —— 引擎没给就没有，不拿别的冒充。
/// 正文也在这里，但**只拿时间**：历史的真相仍以 `GET /v1/entries` 为准。
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct SnapshotEntry {
    pub id: serde_json::Value,
    pub kind: String,
    #[serde(default)]
    pub model: Vec<serde_json::Value>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

impl SnapshotEntry {
    /// 第一个 `model[].timestamp`，没有就是 `None`。
    pub fn timestamp(&self) -> Option<i64> {
        self.model
            .iter()
            .filter_map(|m| m.get("timestamp").and_then(|v| v.as_i64()))
            .next()
    }

    /// id 统一成字符串，跟 `GET /v1/entries` 那边对得上。
    pub fn key(&self) -> String {
        match &self.id {
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct RoleMessage {
    pub role: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct KindEntry {
    pub kind: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct SubmissionRecord {
    pub status: Option<String>,
    pub reason: Option<String>,
    pub detail: Option<String>,
}

/// 完整的 `pi.live`（`#156`）。**run 的身份是 `run.taskId`，没有单独的 `runId`。**
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Live {
    #[serde(default)]
    pub run: Option<Run>,
    #[serde(default)]
    pub generation: Option<LiveGeneration>,
    #[serde(default)]
    pub tools: Vec<ToolSlot>,
    #[serde(default)]
    pub nested_tools: Vec<NestedTool>,
    #[serde(default)]
    pub compactions: Vec<Compaction>,
    #[serde(default)]
    pub compaction_failure: Option<CompactionFailure>,
    #[serde(default)]
    pub run_failure: Option<RunFailure>,
    /// `pi.live.contextUsage`（Nous#186）：当前活动上下文的规模与生效阈值。
    ///
    /// 缺席 = 窗口未知（编目没写 `contextWindow`）或这一轮还没起过 —— **不是**「占用 0」：
    /// 没有分母就不画进度条（判据同引擎侧 `wire.md` 的那一节）。
    #[serde(default)]
    pub context_usage: Option<ContextUsage>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `pi.live.contextUsage`：**当前活动上下文**占了多少，以及引擎正在用的三档阈值。
///
/// 这份是**引擎算好的数**（`estimate_context` 与阈值判定同一个口径），Desk 只画：
/// 自己按 entry 的 `usage` 再估一遍就会变成第二套算法，卡上的进度和引擎的判定立刻分家。
/// 也**不是** `pi.usage`（那是只增不减的累计花费账本，压完不回落）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsage {
    /// 当前活动上下文估算出的 token 数。
    #[serde(default)]
    pub used_tokens: i64,
    /// 模型窗口。
    #[serde(default)]
    pub window_tokens: i64,
    /// 给回答留的空间（生效值）。
    #[serde(default)]
    pub reserve_tokens: i64,
    /// 最近多少 token 原样保留（生效值）。
    #[serde(default)]
    pub keep_recent_tokens: i64,
    /// 阻塞阈值：`windowTokens - reserveTokens`。
    #[serde(default)]
    pub threshold_tokens: i64,
    /// 后台压缩的提前量（`0` = 关闭）。
    #[serde(default)]
    pub background_tokens: i64,
    /// 后台阈值：`thresholdTokens - backgroundTokens`。
    #[serde(default)]
    pub background_threshold_tokens: i64,
    /// `thresholdTokens - usedTokens`；**可以为负**（已越线、在等压缩）。
    #[serde(default)]
    pub remaining_tokens: i64,
    /// 自动压缩开着没有（四层取值之后的生效值）。
    #[serde(default)]
    pub enabled: bool,
    /// 这份窗口 / 阈值属于哪个模型（`provider/modelId`）。
    #[serde(default)]
    pub model: String,
    /// 观测时刻（epoch ms）。
    #[serde(default)]
    pub at: i64,
}

impl ContextUsage {
    /// 已用 / 阈值，夹到 `0..=1`（画条用）。阈值 <= 0 时给 0，不除零。
    pub fn ratio(&self) -> f32 {
        if self.threshold_tokens <= 0 {
            return 0.;
        }
        (self.used_tokens as f32 / self.threshold_tokens as f32).clamp(0., 1.)
    }

    /// 已到 / 过了触发点。
    pub fn past_threshold(&self) -> bool {
        self.threshold_tokens > 0 && self.used_tokens >= self.threshold_tokens
    }
}

impl Live {
    /// run 的 durable 身份（= generation 的那个任务）。
    pub fn run_id(&self) -> Option<i64> {
        self.run.as_ref().and_then(|run| run.task_id)
    }

    /// 顶层工具槽按 `callId` 找。
    pub fn tool(&self, call_id: &str) -> Option<&ToolSlot> {
        self.tools.iter().find(|tool| tool.call_id == call_id)
    }

    /// 某个父调用下的嵌套工具（按 `parentCallId` 归组，不按数组下标）。
    pub fn nested_of<'a>(&'a self, parent_call_id: &'a str) -> impl Iterator<Item = &'a NestedTool> {
        self.nested_tools
            .iter()
            .filter(move |tool| tool.parent_call_id.as_deref() == Some(parent_call_id))
    }
}

/// `live.run`：一次 run 的输入、轮数与收尾计划。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    /// **run 的身份**。
    #[serde(default)]
    pub task_id: Option<i64>,
    #[serde(default)]
    pub inputs: Vec<serde_json::Value>,
    #[serde(default)]
    pub turns: Option<i64>,
    #[serde(default)]
    pub first: Option<i64>,
    #[serde(default)]
    pub after_run: Option<AfterRun>,
    /// `yield` 是 Rust 关键字，键名仍是 `yield`。
    #[serde(rename = "yield", default)]
    pub yield_: Option<Yield>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `run.afterRun`：跑完之后还要跑哪些后台任务。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AfterRun {
    #[serde(default)]
    pub tasks: Vec<i64>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `run.yield`：onYield 续跑的现场。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Yield {
    #[serde(default)]
    pub answer: Option<serde_json::Value>,
    #[serde(default)]
    pub tasks: Vec<serde_json::Value>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `live.generation`：attempt / retry / deferred poll。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LiveGeneration {
    #[serde(default)]
    pub attempt: Option<i64>,
    #[serde(default)]
    pub started_at: Option<i64>,
    #[serde(default)]
    pub message: Option<serde_json::Value>,
    #[serde(default)]
    pub retry: Option<Retry>,
    #[serde(default)]
    pub deferred: Option<Deferred>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 自动重试的现场：`at` 是下次尝试的时刻，`error` 是上一次的错。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Retry {
    #[serde(default)]
    pub at: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 延后轮询：`pollAt` 之前不会有新帧。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Deferred {
    #[serde(default)]
    pub poll_at: Option<i64>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 一条工具诊断（上游 `ToolDiagnostic`：`api.diagnostic()` 记下的）。
///
/// `code` 是机器可读码（`invalid_park` / `tool_error` …），`severity` 是字面量
/// （`info` / `warn` / `error`）——**未知值原样留着，不猜**（未知字段 Value 规矩的
/// 同一条纪律：一个不认识的新严重度不该让整帧解析失败）。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDiagnostic {
    /// `info` / `warn` / `error`。
    pub severity: String,
    pub message: String,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

impl ToolDiagnostic {
    /// 这条诊断是不是错误级（fail-closed gate 决策、`invalid_park` 都落这里）。
    pub fn is_error(&self) -> bool {
        self.severity == "error"
    }
}

/// 嵌套调用收尾时的状态行（结果本身在调用方的嵌套调用文档里）。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NestedToolSummary {
    /// 是不是失败结束（`ExecutionEnv` 错误、`invalid_park` 也走它 ——
    /// **是对应工具的错误结果，不是全局模型失败**）。
    pub is_error: bool,
    /// 跑了多久（毫秒，**含 park 的整段**）。
    #[serde(default)]
    pub duration_ms: Option<u64>,
    /// 这次调用自己的花费（`pi.usage` 的原料）。
    #[serde(default)]
    pub usage: Option<serde_json::Value>,
    /// 错误文本（最多 500 字）。
    #[serde(default)]
    pub error: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 顶层工具槽。身份是 `callId`。
///
/// 字段对齐上游 durable 的 `SlotProgress` + `ToolSlot`（`live.tools` 全量可观察）。
/// `output` 只有跑着的时候才写 —— **终态提交会把它连同 `details` / `diagnostics`
/// 一起清掉**（结果 entry 接管），所以 `done` 槽没有输出是**正常**，不是丢帧。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ToolSlot {
    pub call_id: String,
    #[serde(default)]
    pub name: Option<String>,
    /// `pending` / `running` / `sleeping` / `waiting` / `done` …（引擎给的字面量，别在客户端枚举死）。
    #[serde(default)]
    pub status: Option<String>,
    /// 这个槽跑在哪个任务上。
    #[serde(default)]
    pub task_id: Option<i64>,
    /// **模型发起的调用没有它**（参数在 assistant entry 里，工具槽不编一份）。
    /// 嵌套调用才有：开始执行时换成**实际跑的**实参（修复 / `beforeTool` / 强转之后）。
    #[serde(default)]
    pub arguments: Option<serde_json::Value>,
    #[serde(default)]
    pub output: Option<serde_json::Value>,
    #[serde(default)]
    pub summary: Option<NestedToolSummary>,
    /// 上一次 `details()` 的值（park 前随 checkpoint 一起落库的缓冲）。
    #[serde(default)]
    pub details: Option<serde_json::Value>,
    /// 通过 `api.diagnostic()` 记下的诊断（`invalid_park` / `tool_error` 的码在这）。
    #[serde(default)]
    pub diagnostics: Option<Vec<ToolDiagnostic>>,
    /// 被节流配速丢掉多少字节。
    #[serde(default)]
    pub dropped_bytes: Option<u64>,
    /// 被节流配速丢掉多少行。
    #[serde(default)]
    pub dropped_lines: Option<u64>,
    /// 请求里没提供这个工具：任务直接以 `tool_unavailable` 结束，什么都不跑。
    /// `false` 时引擎整个键不出现（缺席 = 没标注，不是「提供了」）。
    #[serde(default)]
    pub unoffered: bool,
    /// 做完之后的结果 entry；工具任务 faulted / 孤儿时没有。
    #[serde(default)]
    pub entry: Option<i64>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 嵌套工具槽：`callId` + `parentCallId` 两级身份。
///
/// 槽按**创建序**摆：父先于子、任务 id 递增（客户端建树按这个序，不许按数组下标猜父子）。
/// `summary` 只在结束的那个上有（`isError` / `durationMs` / `usage` / `error`）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NestedTool {
    pub call_id: String,
    #[serde(default)]
    pub parent_call_id: Option<String>,
    #[serde(default)]
    pub parent_task_id: Option<i64>,
    #[serde(default)]
    pub task_id: Option<i64>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    /// 这次调用拿到的参数；开始执行之后换成修复 / `beforeTool` / 强转之后的实参。
    #[serde(default)]
    pub arguments: Option<serde_json::Value>,
    #[serde(default)]
    pub output: Option<serde_json::Value>,
    #[serde(default)]
    pub summary: Option<NestedToolSummary>,
    #[serde(default)]
    pub details: Option<serde_json::Value>,
    #[serde(default)]
    pub diagnostics: Option<Vec<ToolDiagnostic>>,
    #[serde(default)]
    pub dropped_bytes: Option<u64>,
    #[serde(default)]
    pub dropped_lines: Option<u64>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 正在跑的压缩。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Compaction {
    #[serde(default)]
    pub task_id: Option<i64>,
    /// `threshold` / `overflow` / `manual`（引擎字面量）。
    #[serde(default)]
    pub trigger: Option<String>,
    #[serde(default)]
    pub attempt: Option<i64>,
    /// 有没有一次生成在等它（阻塞阈值压缩：生成等的压缩失败 = 生成失败）。
    #[serde(default)]
    pub blocking: Option<bool>,
    /// 下一次摘要尝试前的退避 `{ at, error }`。
    #[serde(default)]
    pub retry: Option<CompactionRetry>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `live.compactions[].retry`：下一次摘要尝试前的退避。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CompactionRetry {
    /// 下次尝试时刻（epoch ms）。
    #[serde(default)]
    pub at: Option<i64>,
    /// 这次为什么退避（溢出等）。
    #[serde(default)]
    pub error: Option<String>,
}

/// 上一次压缩失败。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CompactionFailure {
    #[serde(default)]
    pub task_id: Option<i64>,
    #[serde(default)]
    pub trigger: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// run 失败（`turn_limit` 等）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RunFailure {
    #[serde(default)]
    pub task_id: Option<i64>,
    #[serde(default)]
    pub inputs: Vec<serde_json::Value>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 活的 `tasks` 记录。身份是 `id`。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: i64,
    #[serde(default)]
    pub conversation_id: Option<i64>,
    /// `pi.generation` / `pi.tool` / `pi.afterRun` / `pi.compaction` …
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub version: Option<i64>,
    #[serde(default)]
    pub input: Option<serde_json::Value>,
    #[serde(default)]
    pub background: Option<bool>,
    #[serde(default)]
    pub abort_requested: Option<bool>,
    #[serde(default)]
    pub state: Option<TaskState>,
    /// `pi.signal.<name>/<key>` 这类 memo 都在这里（signal 值到没到就看它）。
    #[serde(default)]
    pub memos: Option<serde_json::Value>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

impl Task {
    pub fn status(&self) -> Option<&str> {
        self.state.as_ref().and_then(|state| state.status.as_deref())
    }

    /// 这条任务开始执行的时刻（epoch 毫秒）。
    ///
    /// 引擎把 `startedAt` 挂在任务上（`pi.tool` 任务的这个值 = 工具调用开始时刻），
    /// 契约正文没单列它，所以走 `extra` 读（跟 `Device::device_facts` 同路）。
    /// **没给就是 `None`** —— 界面不许自己编一个时刻。
    pub fn started_at(&self) -> Option<i64> {
        self.extra.get("startedAt").and_then(serde_json::Value::as_i64)
    }

    /// 这条任务在等哪些 `(signal, key)`（`sleeping` / `waiting` 时才非空）。
    pub fn waiting(&self) -> &[WaitingSignal] {
        self.state
            .as_ref()
            .map(|state| state.signals.as_slice())
            .unwrap_or_default()
    }
}

/// `task.state`：状态 + deadline + 等待键 + 依赖。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TaskState {
    #[serde(default)]
    pub status: Option<String>,
    /// `sleeping` 的 deadline（epoch ms）。
    #[serde(default)]
    pub until: Option<i64>,
    #[serde(default)]
    pub signals: Vec<WaitingSignal>,
    /// `waiting` 的依赖任务 id。
    #[serde(default)]
    pub on: Vec<i64>,
    /// `any` / `all`。
    #[serde(default)]
    pub policy: Option<String>,
    #[serde(default)]
    pub checkpoint: Option<serde_json::Value>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WaitingSignal {
    pub signal: String,
    pub key: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 还没收场的提交。`id` 升序 = 队列顺序。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionEntry {
    pub id: i64,
    #[serde(default)]
    pub conversation_id: Option<i64>,
    /// `input` / …（引擎字面量）。
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    /// `queued` / `placed` / `unanswered`。
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub entry: Option<serde_json::Value>,
    /// 幂等锚。
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 会话作用域文档的当前值（`pi.inbox` / `pi.agent` / `pi.live` …）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DocumentValue {
    #[serde(default)]
    pub document_id: Option<i64>,
    pub kind: String,
    #[serde(default)]
    pub key: serde_json::Value,
    #[serde(default)]
    pub value: serde_json::Value,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 一个等待键：`arrived: true` = 值已到、任务还没消费（early signal）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Signal {
    #[serde(default)]
    pub task_id: Option<i64>,
    pub signal: String,
    pub key: String,
    #[serde(default)]
    pub version: Option<i64>,
    #[serde(default)]
    pub deadline: Option<i64>,
    #[serde(default)]
    pub arrived: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `snapshot.context`：当前上下文起点与 reset / compaction 边界。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ContextBoundary {
    /// `null` = 从第一条 entry 起。
    #[serde(default)]
    pub start_entry_id: Option<i64>,
    #[serde(default)]
    pub boundary: Option<Boundary>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Boundary {
    #[serde(default)]
    pub entry_id: Option<i64>,
    /// `pi.reset` / `pi.compaction`。
    #[serde(default)]
    pub kind: Option<String>,
    /// `"self"` 或那条被保留 entry 的 id。
    #[serde(default)]
    pub head: serde_json::Value,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

// ── `message_update.changes[]` ──────────────────────────────────────────

/// `message_update` 的 `changes[]`。
///
/// 全集来自 `@earendil-works/pi-durable` 的 `MessageChange`
/// （`dist/harness/events.d.ts`）—— **不是猜的**。少接一种就是「能发出去但字不出来」。
///
/// 认不出来的 change 也**保留 type 与 payload**：它是正文/思考块的增量，不影响权威状态，
/// 所以 [`SseEvent::resync_policy`] 不会因此重拉；但日志里要能看见「引擎又加了一种块」。
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// 一个内容块开头，`block` 里已有（可能为空的）全文。
    TextStart {
        content_index: usize,
        block: Option<serde_json::Value>,
    },
    ThinkingStart {
        content_index: usize,
        block: Option<serde_json::Value>,
    },
    ToolcallStart {
        content_index: usize,
        block: Option<serde_json::Value>,
    },
    TextDelta {
        content_index: usize,
        delta: String,
    },
    ThinkingDelta {
        content_index: usize,
        delta: String,
    },
    ToolcallDelta {
        content_index: usize,
        delta: serde_json::Value,
    },
    /// 整块替换（一个块后续的变化都已在批里）。
    Block {
        content_index: usize,
        block: Option<serde_json::Value>,
    },
    Message {
        message: Option<serde_json::Value>,
    },
    /// 不认识的 change：保留 type 与原始 payload（只给日志/诊断）。
    Other {
        type_name: String,
        payload: serde_json::Value,
    },
}

impl Change {
    pub fn type_name(&self) -> &str {
        match self {
            Change::TextStart { .. } => "text_start",
            Change::ThinkingStart { .. } => "thinking_start",
            Change::ToolcallStart { .. } => "toolcall_start",
            Change::TextDelta { .. } => "text_delta",
            Change::ThinkingDelta { .. } => "thinking_delta",
            Change::ToolcallDelta { .. } => "toolcall_delta",
            Change::Block { .. } => "block",
            Change::Message { .. } => "message",
            Change::Other { type_name, .. } => type_name,
        }
    }
}

impl<'de> Deserialize<'de> for Change {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        let value = serde_json::Value::deserialize(deserializer)?;
        let serde_json::Value::Object(mut object) = value else {
            return Err(D::Error::custom("change 必须是 JSON 对象"));
        };
        let type_name = object
            .remove("type")
            .and_then(|value| value.as_str().map(str::to_string))
            .ok_or_else(|| D::Error::custom("change 缺 type"))?;
        let body = serde_json::Value::Object(object);
        let change = match type_name.as_str() {
            "text_start" => {
                let body: BlockBody = serde_json::from_value(body).map_err(D::Error::custom)?;
                Change::TextStart {
                    content_index: body.content_index,
                    block: body.block,
                }
            }
            "thinking_start" => {
                let body: BlockBody = serde_json::from_value(body).map_err(D::Error::custom)?;
                Change::ThinkingStart {
                    content_index: body.content_index,
                    block: body.block,
                }
            }
            "toolcall_start" => {
                let body: BlockBody = serde_json::from_value(body).map_err(D::Error::custom)?;
                Change::ToolcallStart {
                    content_index: body.content_index,
                    block: body.block,
                }
            }
            "text_delta" => {
                let body: DeltaBody = serde_json::from_value(body).map_err(D::Error::custom)?;
                Change::TextDelta {
                    content_index: body.content_index,
                    delta: body.delta,
                }
            }
            "thinking_delta" => {
                let body: DeltaBody = serde_json::from_value(body).map_err(D::Error::custom)?;
                Change::ThinkingDelta {
                    content_index: body.content_index,
                    delta: body.delta,
                }
            }
            "toolcall_delta" => {
                let body: ToolcallDeltaBody = serde_json::from_value(body).map_err(D::Error::custom)?;
                Change::ToolcallDelta {
                    content_index: body.content_index,
                    delta: body.delta,
                }
            }
            "block" => {
                let body: BlockBody = serde_json::from_value(body).map_err(D::Error::custom)?;
                Change::Block {
                    content_index: body.content_index,
                    block: body.block,
                }
            }
            "message" => {
                let body: MessageBody = serde_json::from_value(body).map_err(D::Error::custom)?;
                Change::Message {
                    message: body.message,
                }
            }
            _ => Change::Other {
                type_name,
                payload: body,
            },
        };
        Ok(change)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BlockBody {
    #[serde(default)]
    content_index: usize,
    #[serde(default)]
    block: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeltaBody {
    #[serde(default)]
    content_index: usize,
    #[serde(default)]
    delta: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToolcallDeltaBody {
    #[serde(default)]
    content_index: usize,
    #[serde(default)]
    delta: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct MessageBody {
    #[serde(default)]
    message: Option<serde_json::Value>,
}

// ── 流 ──────────────────────────────────────────────────────────────────

/// 把 reqwest 的字节流解析成帧流。
pub fn parse<S>(inner: S) -> SseParser<S>
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Unpin,
{
    SseParser {
        inner,
        buf: Vec::new(),
        ready: VecDeque::new(),
    }
}

pub struct SseParser<S> {
    inner: S,
    /// **字节**缓冲。不能是 String：切在多字节字符中间会丢字（见文件头）。
    buf: Vec<u8>,
    ready: VecDeque<Result<Frame, SseError>>,
}

impl<S> Stream for SseParser<S>
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Unpin,
{
    type Item = Result<Frame, SseError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            if let Some(item) = self.ready.pop_front() {
                return Poll::Ready(Some(item));
            }
            match Pin::new(&mut self.inner).poll_next(cx) {
                Poll::Ready(Some(Ok(chunk))) => {
                    self.buf.extend_from_slice(&chunk);
                    self.drain_frames();
                }
                Poll::Ready(Some(Err(e))) => {
                    return Poll::Ready(Some(Err(SseError::Transport(e.to_string()))));
                }
                Poll::Ready(None) => {
                    // 流到底了，把残余 buf 当最后一帧（可能不完整，丢了也不该崩）。
                    if !self.buf.is_empty() {
                        let rest = std::mem::take(&mut self.buf);
                        if let Some(item) = decode_frame(&String::from_utf8_lossy(&rest)) {
                            self.ready.push_back(item);
                        }
                        continue;
                    }
                    return Poll::Ready(None);
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl<S> SseParser<S> {
    fn drain_frames(&mut self) {
        while let Some((end, skip)) = frame_boundary(&self.buf) {
            let frame: Vec<u8> = self.buf[..end].to_vec();
            self.buf.drain(..end + skip);
            // 空帧（连续空行）和白帧不当事件，但也不报错。
            if frame.iter().all(|b| b.is_ascii_whitespace()) {
                continue;
            }
            if let Some(item) = decode_frame(&String::from_utf8_lossy(&frame)) {
                self.ready.push_back(item);
            }
        }
    }
}

/// 找最早的帧边界，返回 `(帧尾下标, 分隔符长度)`。
///
/// SSE 规范两种都合法：`\n\n`（引擎现在用的）和 `\r\n\r\n`（反代/CDN 会改写）。
/// 只看 `\n\n` 的话，一旦哪天前面站着个会改写行尾的代理，整条流就再也不出帧了。
fn frame_boundary(buf: &[u8]) -> Option<(usize, usize)> {
    let lf = find_sub(buf, b"\n\n").map(|i| (i, 2));
    let crlf = find_sub(buf, b"\r\n\r\n").map(|i| (i, 4));
    match (lf, crlf) {
        (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
        (a, b) => a.or(b),
    }
}

/// 最早的一处出现位置。手写比引一个 memchr 划算。
fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// 解一帧。
///
/// 返回 `None` = 这帧不该变成事件（心跳 `: keepalive`、`retry:` 之类没有 `data:` 的行），
/// **静默跳过**。以前这里返回 Err，结果心跳一来整条流就被判「生成失败」。
fn decode_frame(frame: &str) -> Option<Result<Frame, SseError>> {
    // 一帧里可能有多个 `data:` 行，拼接后 parse。qrd3wh 一个事件一个 data 行，
    // 这里 join 是为了以后万一多行 data 也不崩。
    let data = frame
        .lines()
        .filter_map(|line| line.strip_prefix("data:").map(str::trim))
        .collect::<Vec<_>>()
        .join("\n");

    if data.is_empty() {
        return None;
    }
    // data 行存在但 JSON 坏：**照旧报错**。引擎改了字段就该在我们这里炸，
    // 静默吞掉等于让协议漂移没人知道。
    Some(serde_json::from_str(&data).map_err(|e| SseError::Parse(format!("{e}：{data}"))))
}

// 测试名用中文写：读起来就是那句断言。非 snake_case 的告警在这里关掉。
#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    /// 把字节块喂进解析器，用 noop waker 一直 poll 到结束。
    /// `stream::iter` 永远立刻 Ready，不需要 async runtime。
    fn collect_chunks(chunks: Vec<Vec<u8>>) -> Vec<Result<Frame, SseError>> {
        let items: Vec<Result<Bytes, reqwest::Error>> =
            chunks.into_iter().map(|c| Ok(Bytes::from(c))).collect();
        let mut parser = parse(futures_util::stream::iter(items));
        let waker = futures_util::task::noop_waker();
        let mut cx = Context::from_waker(&waker);
        let mut out = Vec::new();
        loop {
            match Pin::new(&mut parser).poll_next(&mut cx) {
                Poll::Ready(Some(item)) => out.push(item),
                // 真实流里 Pending 会等网络；这里 iter 不会 Pending，但别写死。
                Poll::Ready(None) | Poll::Pending => break,
            }
        }
        out
    }

    fn collect(text: &str) -> Vec<Result<Frame, SseError>> {
        collect_chunks(vec![text.as_bytes().to_vec()])
    }

    fn frame(text: &str) -> Frame {
        let mut all = collect(text);
        assert_eq!(all.len(), 1, "应当只有一帧，实际 {} 帧", all.len());
        all.remove(0).expect("这一帧不该报错")
    }

    #[test]
    fn contextUsage_按加法键解析_缺席为_None() {
        // Nous#186：`pi.live.contextUsage` 是加法键，老引擎不发它 → `None`（不是 0）。
        let live: Live = serde_json::from_str(r#"{"run":{"taskId":1}}"#).unwrap();
        assert!(live.context_usage.is_none(), "老引擎没有这一项");

        let live: Live = serde_json::from_str(
            r#"{"contextUsage":{"usedTokens":96400,"windowTokens":200000,
                "reserveTokens":16384,"keepRecentTokens":20000,"thresholdTokens":183616,
                "backgroundTokens":32768,"backgroundThresholdTokens":150848,
                "remainingTokens":87216,"enabled":true,"model":"a/b","at":1700000000000}}"#,
        )
        .unwrap();
        let usage = live.context_usage.expect("应当解出来");
        assert_eq!(usage.used_tokens, 96_400);
        assert_eq!(usage.threshold_tokens, 183_616);
        assert_eq!(usage.remaining_tokens, 87_216);
        assert!(usage.enabled);
        assert_eq!(usage.model, "a/b");
        assert!(!usage.past_threshold());
        assert!((usage.ratio() - 96_400. / 183_616.).abs() < 1e-6);

        // 越线：remaining 可以是负数，`ratio` 夹到 1。
        let live: Live = serde_json::from_str(
            r#"{"contextUsage":{"usedTokens":190000,"windowTokens":200000,
                "thresholdTokens":183616,"remainingTokens":-6384}}"#,
        )
        .unwrap();
        let usage = live.context_usage.unwrap();
        assert!(usage.past_threshold());
        assert_eq!(usage.ratio(), 1.0);
    }

    #[test]
    fn 一帧解析出事件() {
        match frame("data: {\"type\":\"task_failed\",\"message\":\"boom\"}\n\n").event {
            SseEvent::TaskFailed { message, .. } => assert_eq!(message.as_deref(), Some("boom")),
            other => panic!("事件不对：{other:?}"),
        }
    }

    #[test]
    fn 一个块里两帧按顺序出() {
        let all = collect(
            "data: {\"type\":\"message_start\",\"message\":{\"role\":\"assistant\"}}\n\n\
             data: {\"type\":\"message_end\",\"entry\":{\"kind\":\"pi.assistant\"}}\n\n",
        );
        assert_eq!(all.len(), 2);
        assert!(matches!(
            all[0].as_ref().unwrap().event,
            SseEvent::MessageStart { .. }
        ));
        assert!(matches!(
            all[1].as_ref().unwrap().event,
            SseEvent::MessageEnd { .. }
        ));
    }

    #[test]
    fn crlf_行尾也认() {
        // 反代 / CDN 会把行尾改写成 \r\n，只认 \n\n 的话整条流就不出帧了。
        match frame("data: {\"type\":\"task_failed\",\"message\":\"crlf\"}\r\n\r\n").event {
            SseEvent::TaskFailed { message, .. } => assert_eq!(message.as_deref(), Some("crlf")),
            other => panic!("事件不对：{other:?}"),
        }
    }

    #[test]
    fn 心跳帧静默跳过() {
        // 以前这里报「没有 data 的帧」，UI 层当生成失败 —— 一条心跳就能毁掉整次回答。
        let all = collect(": keepalive\n\n: ping\n\ndata: {\"type\":\"task_failed\"}\n\n");
        assert_eq!(all.len(), 1);
        assert!(all[0].is_ok());
    }

    #[test]
    fn retry_帧静默跳过() {
        assert!(collect("retry: 3000\n\n").is_empty());
    }

    #[test]
    fn 中文被切在两个_chunk_中间不丢字() {
        // 这是真 bug 的回归测试：流式回答里偶发「丢字/花屏」。
        let mut raw = "data: {\"type\":\"message_update\",\"changes\":[{\"type\":\"text_delta\",\"contentIndex\":0,\"delta\":\"你好世界\"}]}\n\n"
            .as_bytes()
            .to_vec();
        let cut = raw
            .windows(3)
            .position(|w| w == "你".as_bytes())
            .expect("应当有中文")
            + 1; // 正好切在多字节字符中间
        let tail = raw.split_off(cut);
        let head = raw;
        let all = collect_chunks(vec![head, tail]);
        assert_eq!(all.len(), 1);
        match all.into_iter().next().unwrap().unwrap().event {
            SseEvent::MessageUpdate { changes, .. } => match &changes[0] {
                Change::TextDelta { delta, .. } => assert_eq!(delta, "你好世界"),
                other => panic!("change 不对：{other:?}"),
            },
            other => panic!("事件不对：{other:?}"),
        }
    }

    #[test]
    fn 多行_data_拼起来() {
        let all = collect("data: {\"type\":\"task_failed\",\ndata: \"message\":\"joined\"}\n\n");
        assert_eq!(all.len(), 1);
        match all.into_iter().next().unwrap().unwrap().event {
            SseEvent::TaskFailed { message, .. } => assert_eq!(message.as_deref(), Some("joined")),
            other => panic!("事件不对：{other:?}"),
        }
    }

    /// #79 判据 4：未知事件**保留 type 与原始 payload**，不许只剩一个 `Other` 单元。
    #[test]
    fn 未知事件保留_type_与原始_payload() {
        let f = frame(
            "data: {\"type\":\"brand_new_event\",\"sessionId\":7,\"seq\":12,\"detail\":{\"a\":1}}\n\n",
        );
        assert_eq!(f.session_id(), Some(7));
        assert_eq!(f.seq(), Some(12));
        match &f.event {
            SseEvent::Other { type_name, payload } => {
                assert_eq!(type_name, "brand_new_event");
                assert_eq!(payload["detail"]["a"], serde_json::json!(1));
                // 信封已经剥掉，payload 里不该再出现它们（否则日志里两处不一致）。
                assert!(payload.get("sessionId").is_none());
                assert!(payload.get("seq").is_none());
            }
            other => panic!("事件不对：{other:?}"),
        }
    }

    /// 未知事件按族判定要不要权威重拉：状态类必须重拉，噪音类不许重拉。
    #[test]
    fn 未知事件的_重拉策略按族判定() {
        for critical in [
            "run_end",
            "turn_start",
            "task_state",
            "submission_settled",
            "inbox_update",
            "compaction_end",
            "signal_arrived",
            "gate_opened",
            "approval_expired",
            "reset_done",
            "handoff_ready",
            "usage_changed",
            "auto_retry_start",
            "deferred_poll",
            "tool_execution_end",
            "nested_tool_end",
            "park",
            "sleeping",
            "wake",
        ] {
            let f = frame(&format!("data: {{\"type\":\"{critical}\"}}\n\n"));
            assert_eq!(
                f.resync_policy(),
                ResyncPolicy::Refetch,
                "{critical} 会改关键状态，必须触发权威重拉"
            );
        }
        for noise in ["typing_indicator", "heartbeat", "cursor_moved", "brand_new_event"] {
            let f = frame(&format!("data: {{\"type\":\"{noise}\"}}\n\n"));
            assert_eq!(
                f.resync_policy(),
                ResyncPolicy::Ignore,
                "{noise} 只是噪音，重拉是浪费"
            );
        }
    }

    #[test]
    fn 未知_change_保留_payload_且不触发重拉() {
        let f = frame(
            "data: {\"type\":\"message_update\",\"changes\":[{\"type\":\"brand_new_change\",\"contentIndex\":2,\"x\":9}]}\n\n",
        );
        match &f.event {
            SseEvent::MessageUpdate { changes, .. } => match &changes[0] {
                Change::Other { type_name, payload } => {
                    assert_eq!(type_name, "brand_new_change");
                    assert_eq!(payload["x"], serde_json::json!(9));
                }
                other => panic!("change 不对：{other:?}"),
            },
            other => panic!("事件不对：{other:?}"),
        }
        assert_eq!(f.resync_policy(), ResyncPolicy::Ignore, "正文增量不该重拉历史");
    }

    #[test]
    fn 尾部残缺帧不会崩() {
        // 不完整的 JSON 仍然要报错（引擎改了字段就该在我们这儿炸），但不能 panic。
        let all = collect("data: {\"type\":\"snap");
        assert_eq!(all.len(), 1);
        assert!(all[0].is_err());
    }

    #[test]
    fn 空帧不算事件() {
        assert!(collect("\n\n\n\n").is_empty());
    }

    /// 首帧 snapshot 里的 entries 带着 `model[].timestamp` —— 桌面端按天分组
    /// 目录就靠它。`generation` 没有也不影响，别让缺字段把整帧丢了。
    #[test]
    fn snapshot_里的历史时间戳() {
        let data = r#"{"type":"snapshot","generation":null,"entries":[
            {"id":9,"kind":"pi.user","model":[{"role":"user","timestamp":1793156783434}]},
            {"id":12,"kind":"pi.system","model":[{"role":"system"}]}
        ]}"#;
        let ev: Frame = serde_json::from_str(data).expect("解析");
        let SseEvent::Snapshot(snapshot) = ev.event else { panic!("不是快照") };
        let entries = snapshot.entries;
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].key(), "9");
        assert_eq!(entries[0].timestamp(), Some(1793156783434));
        assert_eq!(entries[1].timestamp(), None, "没给的就不编");
    }

    /// 老形状（没有 entries / live / tasks …）照样能解，别把旧引擎一棍子打死。
    #[test]
    fn 快照没有_entries_也能解() {
        let ev: Frame = serde_json::from_str(r#"{"type":"snapshot","generation":null}"#)
            .expect("解析");
        let SseEvent::Snapshot(snapshot) = ev.event else { panic!("不是快照") };
        let (entries, live, tasks, submissions, documents, signals, context) = (
            snapshot.entries,
            snapshot.live,
            snapshot.tasks,
            snapshot.submissions,
            snapshot.documents,
            snapshot.signals,
            snapshot.context,
        );
        assert!(entries.is_empty());
        assert!(live.is_none(), "老引擎没有 live：不许编一个空的出来");
        assert!(tasks.is_empty() && submissions.is_empty() && documents.is_empty());
        assert!(signals.is_empty());
        assert!(context.is_none());
    }

    // ── #79 的判据：真夹具逐份解析 ────────────────────────────────────

    /// `crates/nous-engine/tests/fixtures/agent/*.json` 是 `nous-app 0.1.50` 的
    /// 11 条 faux 场景**现抓**的首帧（不是按 Desk 实现反向编的）。每份都必须解析通过。
    fn scenario(name: &str) -> Snapshot {
        let raw = match name {
            "multi-message" => include_str!("../tests/fixtures/agent/multi-message.json"),
            "afterrun" => include_str!("../tests/fixtures/agent/afterrun.json"),
            "retry-poll-limit" => include_str!("../tests/fixtures/agent/retry-poll-limit.json"),
            "park" => include_str!("../tests/fixtures/agent/park.json"),
            "approval" => include_str!("../tests/fixtures/agent/approval.json"),
            "nested" => include_str!("../tests/fixtures/agent/nested.json"),
            "steer-followup" => include_str!("../tests/fixtures/agent/steer-followup.json"),
            "reset-handoff" => include_str!("../tests/fixtures/agent/reset-handoff.json"),
            "compaction" => include_str!("../tests/fixtures/agent/compaction.json"),
            "recovered" => include_str!("../tests/fixtures/agent/recovered.json"),
            "slow-stream" => include_str!("../tests/fixtures/agent/slow-stream.json"),
            other => panic!("没有这份夹具：{other}"),
        };
        let frame: Frame = serde_json::from_str(raw).unwrap_or_else(|e| panic!("{name} 解析失败：{e}"));
        match frame.event {
            SseEvent::Snapshot(snapshot) => *snapshot,
            other => panic!("{name} 的首帧不是 snapshot：{other:?}"),
        }
    }

    #[test]
    fn 十一条_faux_场景的首帧全部解析通过() {
        for name in [
            "multi-message",
            "afterrun",
            "retry-poll-limit",
            "park",
            "approval",
            "nested",
            "steer-followup",
            "reset-handoff",
            "compaction",
            "recovered",
            "slow-stream",
        ] {
            let snapshot = scenario(name);
            // 首帧一定是 snapshot（`scenario()` 已经断言过），这里再钉一次「有东西」：
            // 九件里至少 session 在 —— 一个空 snapshot 不是基线。
            assert!(
                snapshot.session.is_some(),
                "{name} 的首帧缺 session（那就不是基线）"
            );
        }
    }

    /// 多 submission / 多 task / 多 call 的 id 不许互相串（#79 判据 2）。
    #[test]
    fn 多_task_多_call_的_id_不串() {
        let snapshot = scenario("park");
        let (live, tasks) = (snapshot.live, snapshot.tasks);
        let live = live.expect("park 场景有 live");
        // 两个工具槽，两个不同的 callId、两个不同的 taskId。
        assert_eq!(live.tools.len(), 2);
        let calls: Vec<&str> = live.tools.iter().map(|t| t.call_id.as_str()).collect();
        assert_eq!(calls, ["call-sleep", "call-join"]);
        let slots: Vec<Option<i64>> = live.tools.iter().map(|t| t.task_id).collect();
        assert_eq!(slots, [Some(71), Some(72)]);
        // 顶层工具槽的 taskId 必须能在 tasks[] 里找到自己那一条，且不串到别人身上。
        for tool in &live.tools {
            let task = tasks
                .iter()
                .find(|t| Some(t.id) == tool.task_id)
                .unwrap_or_else(|| panic!("{} 的 task 不在 tasks[] 里", tool.call_id));
            assert_eq!(task.kind.as_deref(), Some("pi.tool"));
            assert_ne!(task.id, live.run_id().unwrap_or_default(), "工具任务不许是 run 自己的任务");
        }
        // 等着的那个 key 只挂在 71 上（waiting 的 72 是依赖 71，不挂 signal）。
        let waiting: Vec<(&str, Option<i64>)> = tasks
            .iter()
            .flat_map(|task| {
                task.waiting()
                    .iter()
                    .map(move |signal| (signal.key.as_str(), Some(task.id)))
            })
            .collect();
        assert_eq!(waiting, [("ci-1", Some(71))]);
    }

    /// 嵌套工具的两级身份：`parentCallId` 必须指回父槽的 `callId`，且 `callId` 是
    /// `<父>/<key>` 的前缀形态 —— 不是数组下标。
    #[test]
    fn 嵌套工具用_parentCallId_挂父槽() {
        let snapshot = scenario("nested");
        let live = snapshot.live;
        let live = live.expect("nested 场景有 live");
        assert_eq!(live.tools.len(), 1);
        let parent = &live.tools[0];
        assert_eq!(parent.call_id, "call-1");
        let children: Vec<&NestedTool> = live.nested_of("call-1").collect();
        assert_eq!(children.len(), 2, "两个嵌套槽：{children:?}");
        assert_eq!(children[0].call_id, "call-1/a");
        assert_eq!(children[1].call_id, "call-1/b");
        for child in children {
            assert!(
                child.call_id.starts_with(&format!("{}/", parent.call_id)),
                "{} 的 callId 该以父 callId 开头",
                child.call_id
            );
            assert_eq!(child.parent_task_id, parent.task_id);
        }
        // `summary` 只在结束的那个上有（`isError` / `durationMs`）。
        assert!(live.nested_of("call-1").any(|c| c.summary.is_some()));
    }

    /// Desk-A2（#81）：工具槽的新字段全量可观察 —— 诊断（fail-closed gate 决策 /
    /// `invalid_park` 的码）、details、节流丢掉的字节 / 行、`unoffered`、结果 entry、
    /// 嵌套 summary 的 typed 形状（`isError` / `durationMs` / `usage` / `error`）。
    /// 未知字段照旧进 `extra`（不 `deny_unknown_fields`）。
    #[test]
    fn 工具槽的新字段全量解析() {
        let raw = concat!("data: ", r#"{"type":"snapshot","session":{"id":1},"live":{"tools":[{"callId":"c1","name":"bash","status":"done","taskId":71,"entry":900,"unoffered":false,"droppedBytes":4096,"droppedLines":12,"details":{"why":"x"},"diagnostics":[{"severity":"error","message":"审批扩展不可用","code":"gate_unavailable","future":1}],"engineFuture":"kept"}],"nestedTools":[{"callId":"c1/a","parentCallId":"c1","parentTaskId":71,"taskId":72,"name":"search","status":"done","arguments":{"q":"x"},"summary":{"isError":true,"durationMs":3000,"usage":{"cost":1},"error":"boom","future":2}}]}}"#, "\n\n");
        let snapshot = match frame(raw).event {
            SseEvent::Snapshot(snapshot) => *snapshot,
            other => panic!("首帧不是 snapshot：{other:?}"),
        };
        let live = snapshot.live.expect("有 live");
        assert_eq!(live.tools.len(), 1);
        let slot = &live.tools[0];
        assert_eq!(slot.call_id, "c1");
        assert_eq!(slot.status.as_deref(), Some("done"));
        assert_eq!(slot.entry, Some(900), "结果 entry");
        assert!(!slot.unoffered, "缺席的 false 不是「提供了」");
        assert_eq!(slot.dropped_bytes, Some(4096));
        assert_eq!(slot.dropped_lines, Some(12));
        assert_eq!(slot.details.as_ref().unwrap()["why"], "x");
        let diagnostics = slot.diagnostics.as_ref().expect("诊断");
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].is_error(), "error 级 = 卡片自己的失败");
        assert_eq!(diagnostics[0].code.as_deref(), Some("gate_unavailable"));
        assert_eq!(diagnostics[0].extra["future"], 1, "未知字段进 extra");
        assert_eq!(slot.extra["engineFuture"], "kept", "槽级未知字段照旧透传");

        assert_eq!(live.nested_tools.len(), 1);
        let nested = &live.nested_tools[0];
        let summary = nested.summary.as_ref().expect("嵌套 summary");
        assert!(summary.is_error, "isError");
        assert_eq!(summary.duration_ms, Some(3000), "durationMs 含 park 整段");
        assert_eq!(summary.usage.as_ref().unwrap()["cost"], 1);
        assert_eq!(summary.error.as_deref(), Some("boom"));
        assert_eq!(summary.extra["future"], 2, "summary 未知字段进 extra");
        assert_eq!(
            nested.arguments.as_ref().unwrap()["q"],
            "x",
            "实参（beforeTool 之后）"
        );
    }

    /// 多 submission：`id` 升序 = 队列顺序，`requestId` 各不相同（幂等锚不串）。
    #[test]
    fn 多_submission_的_id_与锚不串() {
        let snapshot = scenario("steer-followup");
        let (submissions, documents, live) =
            (snapshot.submissions, snapshot.documents, snapshot.live);
        assert_eq!(submissions.len(), 2);
        assert_eq!(submissions[0].id, 51);
        assert_eq!(submissions[1].id, 52);
        assert_eq!(submissions[0].status.as_deref(), Some("placed"));
        assert_eq!(submissions[1].status.as_deref(), Some("queued"));
        assert_eq!(submissions[0].request_id.as_deref(), Some("req-steer"));
        assert_eq!(submissions[1].request_id.as_deref(), Some("req-follow"));
        assert_ne!(submissions[0].request_id, submissions[1].request_id);
        // `pi.inbox` 文档里两条的顺序与 submissions 一致（同一份队列，两种投影）。
        let inbox = documents
            .iter()
            .find(|document| document.kind == "pi.inbox")
            .expect("pi.inbox 文档");
        let kinds: Vec<&str> = inbox.value["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| item["kind"].as_str())
            .collect();
        assert_eq!(kinds, ["steer", "followUp"]);
        // run.inputs 指回两条 submission（51 / 52），不是文本。
        assert_eq!(
            live.as_ref().unwrap().run.as_ref().unwrap().inputs,
            vec![serde_json::json!(51), serde_json::json!(52)]
        );
    }

    /// signal / gate：等着的键（`arrived:false`）与已到未消费的键（`arrived:true`）
    /// 同时出现，`deadline` 只在等的那个上有；过期的值不许进快照。
    #[test]
    fn signal_区分等着与已到_过期的不进快照() {
        let snapshot = scenario("approval");
        let (signals, tasks) = (snapshot.signals, snapshot.tasks);
        assert_eq!(signals.len(), 2, "等的 + 已到的：{signals:?}");
        let waiting = signals.iter().find(|s| !s.arrived).expect("等着的那个");
        assert_eq!(waiting.signal, "app.approval");
        assert_eq!(waiting.key, "approve");
        assert_eq!(waiting.task_id, Some(73));
        assert_eq!(waiting.deadline, Some(1700086400000));
        let arrived = signals.iter().find(|s| s.arrived).expect("已到的那个");
        assert_eq!(arrived.version, Some(1));
        assert!(arrived.deadline.is_none(), "值已经到了，不该再带 deadline");
        // 过期的那个（`pi.signal.app.approval/old`）不许出现在 signals 里。
        assert!(
            !signals.iter().any(|s| s.key == "old"),
            "过期值不该进快照：{signals:?}"
        );
        // 任务自己记着它在等什么，并且 tool 槽也标了 sleeping。
        let task = &tasks[0];
        assert_eq!(task.status(), Some("sleeping"));
        assert_eq!(task.waiting()[0].key, "approve");
    }

    /// run / generation phase：retry 与 deferred poll 是两个独立的现场，`turn_limit`
    /// 是 runFailure 的理由（不是 task_failed 的 message）。
    #[test]
    fn retry_与_deferred_poll_与_turn_limit_各就各位() {
        let snapshot = scenario("retry-poll-limit");
        let live = snapshot.live;
        let live = live.expect("live");
        let generation = live.generation.as_ref().expect("generation");
        assert_eq!(generation.attempt, Some(3));
        assert_eq!(
            generation.retry.as_ref().unwrap().error.as_deref(),
            Some("rate limited")
        );
        assert_eq!(generation.retry.as_ref().unwrap().at, Some(1700000005000));
        assert_eq!(
            generation.deferred.as_ref().unwrap().poll_at,
            Some(1700000009000)
        );
        assert_eq!(live.run.as_ref().unwrap().turns, Some(5));
        assert_eq!(
            live.run_failure.as_ref().unwrap().reason.as_deref(),
            Some("turn_limit")
        );
        assert_eq!(live.run_failure.as_ref().unwrap().task_id, live.run_id());
    }

    /// compaction：`compactions[]` 与 `compactionFailure` 是两件事，都要能同时看见。
    #[test]
    fn compaction_进行中与失败分开() {
        let snapshot = scenario("compaction");
        let live = snapshot.live;
        let live = live.expect("live");
        assert_eq!(live.compactions.len(), 1);
        assert_eq!(live.compactions[0].task_id, Some(80));
        assert_eq!(live.compactions[0].trigger.as_deref(), Some("threshold"));
        let failure = live.compaction_failure.as_ref().expect("失败记录");
        assert_eq!(failure.task_id, Some(81));
        assert_eq!(failure.trigger.as_deref(), Some("overflow"));
    }

    /// Desk-A7（#86）：`live.compactions[]` 的完整形状 —— `blocking`（这次压缩
    /// 归哪次生成所有）与 `retry`（下一次摘要尝试前的退避 `{at, error}`）。
    /// 缺的键是 `None`，不许编默认值；未知键原样收着。
    #[test]
    fn compaction_带阻塞归属与退避() {
        let snapshot = scenario("compaction");
        let live = snapshot.live.expect("live");
        let run = live.compactions.first().expect("压缩在跑");
        // 夹具（0.1.50 现抓）只有 taskId / trigger / attempt：缺的就是缺。
        assert_eq!(run.task_id, Some(80));
        assert_eq!(run.trigger.as_deref(), Some("threshold"));
        assert_eq!(run.attempt, Some(1));
        assert_eq!(run.blocking, None, "老夹具没给：不编");
        assert_eq!(run.retry, None, "没有退避就不编");

        // 完整形状：新引擎三触发器 + 阻塞 + 退避一起给。
        let full: Live = serde_json::from_value(serde_json::json!({
            "run": null,
            "compactions": [{
                "taskId": 90,
                "trigger": "overflow",
                "blocking": true,
                "attempt": 2,
                "retry": { "at": 1700000010000i64, "error": "context too long" }
            }],
            "compactionFailure": { "taskId": 91, "trigger": "overflow", "error": "still too long" }
        }))
        .expect("完整形状要能解");
        let run = &full.compactions[0];
        assert_eq!(run.trigger.as_deref(), Some("overflow"));
        assert_eq!(run.blocking, Some(true), "阻塞阈值压缩：生成在等它");
        assert_eq!(run.attempt, Some(2));
        let retry = run.retry.as_ref().expect("退避");
        assert_eq!(retry.at, Some(1700000010000));
        assert_eq!(retry.error.as_deref(), Some("context too long"));
        let failure = full.compaction_failure.as_ref().expect("失败");
        assert_eq!(failure.task_id, Some(91));
        assert_eq!(failure.error.as_deref(), Some("still too long"));

        // 未知键原样收（`extra`），不因多一个键就丢整条。
        let odd: Live = serde_json::from_value(serde_json::json!({
            "compactions": [{ "taskId": 92, "trigger": "manual", "future": 1 }]
        }))
        .expect("未知键不炸");
        assert_eq!(odd.compactions[0].extra["future"], serde_json::json!(1));
    }

    /// context 边界：`pi.compaction` 的 `head` 是第一条保留的 entry（不是摘要自己），
    /// `pi.reset` 的 `head` 是自己。客户端只读 `startEntryId` + `boundary`。
    #[test]
    fn context_边界按_reset_与_compaction_分档() {
        let snapshot = scenario("compaction");
        let context = snapshot.context;
        let context = context.expect("context");
        assert_eq!(context.start_entry_id, Some(10), "压缩的 head 是保留的第一条");
        let boundary = context.boundary.as_ref().unwrap();
        assert_eq!(boundary.kind.as_deref(), Some("pi.compaction"));
        assert_eq!(boundary.entry_id, Some(20));
        assert_eq!(boundary.head, serde_json::json!(10));

        let snapshot = scenario("reset-handoff");
        let context = snapshot.context;
        let context = context.expect("context");
        assert_eq!(context.start_entry_id, Some(12));
        assert_eq!(
            context.boundary.as_ref().unwrap().kind.as_deref(),
            Some("pi.reset")
        );
        assert_eq!(context.boundary.as_ref().unwrap().head, serde_json::json!(12));
    }

    /// afterRun：run 已经答完、会话仍忙 —— `afterRun.tasks` 指到活着的后台任务。
    #[test]
    fn afterrun_的后台任务指得到() {
        let snapshot = scenario("afterrun");
        let (live, tasks) = (snapshot.live, snapshot.tasks);
        let live = live.expect("live");
        let after_run = live.run.as_ref().unwrap().after_run.as_ref().expect("afterRun");
        assert_eq!(after_run.tasks, vec![701]);
        let task = tasks
            .iter()
            .find(|task| task.id == 701)
            .expect("701 在 tasks[] 里");
        assert_eq!(task.kind.as_deref(), Some("pi.afterRun"));
        assert_eq!(task.status(), Some("running"));
    }

    /// `live` 的有无**跟着 `pi.live` 文档走**：文档在就有、不在就没有。
    ///
    /// 这条是真机踩出来的：空会话（从没跑过 run）的 `pi.live` 文档根本不存在，
    /// 引擎给的是**缺席**（不是 `{}`）。所以「声明了 `snapshot.fields` 里有 live
    /// 就必须给」是个假判据 —— 那一版会在空会话上误报。
    #[test]
    fn live_的有无跟着_pi_live_文档走() {
        for name in [
            "multi-message",
            "afterrun",
            "retry-poll-limit",
            "park",
            "approval",
            "nested",
            "steer-followup",
            "reset-handoff",
            "compaction",
            "recovered",
            "slow-stream",
        ] {
            let snapshot = scenario(name);
            let has_doc = snapshot
                .documents
                .iter()
                .any(|document| document.kind == "pi.live");
            assert_eq!(
                snapshot.live.is_some(),
                has_doc,
                "{name}：live={} 但 pi.live 文档={has_doc}",
                snapshot.live.is_some()
            );
        }
    }

    /// 未知附加字段不炸：给每份夹具的每个对象塞一个 `futureField`，解析照样通过。
    #[test]
    fn 未知附加字段不炸() {
        let raw = include_str!("../tests/fixtures/agent/nested.json");
        let mut value: serde_json::Value = serde_json::from_str(raw).unwrap();
        fn sprinkle(value: &mut serde_json::Value) {
            match value {
                serde_json::Value::Object(map) => {
                    // 先撒给现有子节点再插自己那一格 —— 反过来会把自己的新格再撒一遍，
                    // 递归不收敛（栈溢出，不是解析失败）。
                    for (_, child) in map.iter_mut() {
                        sprinkle(child);
                    }
                    map.insert("futureField".into(), serde_json::json!({ "n": 1 }));
                }
                serde_json::Value::Array(items) => {
                    for item in items {
                        sprinkle(item);
                    }
                }
                _ => {}
            }
        }
        sprinkle(&mut value);
        let frame: Frame = serde_json::from_value(value).expect("未知字段不该炸");
        let SseEvent::Snapshot(snapshot) = frame.event else { panic!("不是快照") };
        let live = snapshot.live.expect("live");
        assert_eq!(live.tools[0].call_id, "call-1");
        // 未知字段原样收在 extra 里，不是丢掉。
        assert!(live.extra.contains_key("futureField"));
    }

    /// 合帧跨提交：`seqFrom` 只在跨提交时出现，`seq` 是最后一条。
    #[test]
    fn 合帧跨提交带_seqFrom() {
        let f = frame("data: {\"type\":\"message_update\",\"sessionId\":3,\"seq\":9,\"seqFrom\":7,\"changes\":[]}\n\n");
        assert_eq!(f.seq_span(), Some((7, 9)));
        let single = frame("data: {\"type\":\"message_end\",\"sessionId\":3,\"seq\":9}\n\n");
        assert_eq!(single.seq_span(), Some((9, 9)));
        assert_eq!(single.envelope.seq_from, None, "单提交帧不带 seqFrom");
    }

    /// `seq` 跳号不是错误（一条提交可以产 0 帧）。解析器不许有「必须 +1」的假设。
    #[test]
    fn seq_跳号不算丢帧() {
        let all = collect(
            "data: {\"type\":\"message_start\",\"sessionId\":1,\"seq\":2}\n\n\
             data: {\"type\":\"message_end\",\"sessionId\":1,\"seq\":40}\n\n",
        );
        assert_eq!(all.len(), 2);
        let seqs: Vec<Option<i64>> = all.iter().map(|f| f.as_ref().unwrap().seq()).collect();
        assert_eq!(seqs, [Some(2), Some(40)]);
    }

    /// 老引擎一帧都不带信封：不是错误，只是「没有身份」。
    #[test]
    fn 没有信封的老帧照样能解() {
        let f = frame("data: {\"type\":\"message_end\",\"entry\":{\"kind\":\"pi.assistant\"}}\n\n");
        assert_eq!(f.session_id(), None);
        assert_eq!(f.seq_span(), None);
    }
}
