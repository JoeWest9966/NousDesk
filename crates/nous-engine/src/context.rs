//! 上下文条目级排除的哑形状（Desk-A6R1 / #93，内核 Nous#167）。
//!
//! 两半，都是**只转发、不判断**：
//!
//! - **写**：`POST /v1/sessions/:id/context/exclusions` 的请求 / 回执
//!   （[`ContextExclusionsRequest`] / [`ContextExclusionsReceipt`]）；
//! - **读**：`/v1/entries` 与首帧快照里被排除目标的投影字段
//!   （`contextExcluded` / `contextExcludedBy`，读法在
//!   `types::Entry::context_excluded`）。
//!
//! 为什么这是两个不同的面：引擎的真相是**一串审计 entry**（`pi.context-edit`，latest-wins
//! 的 `omit` / `replace`），投影字段是它算完的结果。客户端**两样都不自己算**：
//! 不拿本地 `excluded` 集合推导，也不从 `edits` 反推（那是引擎的 state）。
//!
//! 首版的一条硬语义：**忙时 409，不排队**。排除改变的是**下一轮**的取材，
//! 轮到一半改它只会让人看不懂这一轮的答案；等这一轮跑完再发。反悔点写在
//! `decisions.md`（若引擎后来把「排队」做成可声明，这张票的做法要跟着改）。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::EngineError;

/// `action` 的封闭两值（wire 就是小写字面量 `exclude` / `restore`）。
///
/// 别的地方不许再写一遍字符串比较：类型在这里收口，序列化就一种写法。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContextAction {
    /// 让模型看不见这些 entry 的 `model`（引擎追加 `omit`）。
    Exclude,
    /// 恢复原始 `model`（引擎追加 `replace`，内容由它从库里读）。
    Restore,
}

/// `POST /v1/sessions/:id/context/exclusions` 的**请求**体。
///
/// 与内核 `ContextExclusionsBody` 逐键对齐（camelCase）：`action` / `entryIds` /
/// `requestId`。发 snake_case 会被静默丢掉，`requestId` 一丢幂等分支根本不进
/// （Desk#61 同款坑，`send_message` 那条注释是同一个来历）。
///
/// `entry_ids` **原样发**：乱序 / 重复都收，去重与升序是引擎的事
/// （规范顺序落在它的 `edits` 与回执里）。客户端排序会让「回执和我发的不一样」
/// 变成一件看起来像 bug 的事 —— 而它本来就是引擎答的。
///
/// `request_id` 是**会话级**幂等锚（与 `POST /messages` 共用同一个名字空间）：
/// 同锚重放回第一次的回执，不新增 entry。所以重试必须带同一个锚。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextExclusionsRequest {
    pub action: ContextAction,
    /// 目标 entry id（客户端不排序、不去重）。
    pub entry_ids: Vec<i64>,
    /// 幂等锚（必填；空串会被引擎 400）。
    pub request_id: String,
}

impl ContextExclusionsRequest {
    pub fn new(action: ContextAction, entry_ids: Vec<i64>, request_id: impl Into<String>) -> Self {
        Self {
            action,
            entry_ids,
            request_id: request_id.into(),
        }
    }
}

/// `POST /v1/sessions/:id/context/exclusions` 的**回执**（与内核 `ContextEditOutcome` 同形）。
///
/// - `entry_id` 是这次追加的 `pi.context-edit` entry；**`0` = 这一批没有任何状态变化**
///   （例如重复 exclude 一个已经排除的目标），于是没有铸 entry，只有幂等锚更新。
///   所以 `0` 不是「第一条 entry」，也不是错误。
/// - `entry_ids` 是**请求**去重后的规范顺序（升序）。真正改变的子集藏在审计 entry 的
///   `edits` 里（`/v1/entries` 的 `items[]` 不带 `edits`，要读原文走 SSE 的
///   `entry_appended` 或看目标的 `contextExcluded` / `contextExcludedBy`）。
/// - 未知字段原样收着（协议哑，引擎加字段不许让 Desk 解析炸）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ContextExclusionsReceipt {
    pub request_id: String,
    /// 引擎的结论（今天只有 `"done"`；不拿它猜「改了几条」）。
    pub status: String,
    /// 追加的 `pi.context-edit` entry id；`0` = 没有状态变化、没铸 entry。
    #[serde(default)]
    pub entry_id: i64,
    /// 请求去重后的规范顺序（升序）。
    #[serde(default)]
    pub entry_ids: Vec<i64>,
    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

/// 工具调用组只选了一半时的一条缺口（内核 `ToolGroupGap` 逐键同名）。
///
/// `callId` 是 provider 的调用 id；`selectedEntryId` 是这一批选了的那一半；
/// `missingEntryId` 是同组必须一起选、但这一批缺的那一半。
/// **别去解析 `error` 字符串里的 id** —— 那个数组就是给机器读的。
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ToolGroupGap {
    pub call_id: String,
    pub selected_entry_id: i64,
    pub missing_entry_id: i64,
    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

/// 这一次写**为什么**被拒（状态码 → 三个可操作的结论）。
///
/// 客户端的分支只认这三个（+ `Other`）：它们对应三种该做的事 ——
/// 改请求 / 换会话 / 等这一轮跑完。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextRefusalKind {
    /// 400：body 不合法、目标不在活动窗口、工具组不闭合（看 `gaps`）。
    /// 重发同一个请求没有意义，得改请求。
    Invalid,
    /// 404：会话不存在（被删 / id 写错）。别当成功。
    MissingSession,
    /// 409：**会话正忙**，首版不排队。等这一轮跑完再发（`requestId` 可复用）。
    Busy,
    /// 别的状态码（401 / 5xx / …）：原样往上走，不在这里翻译。
    Other,
}

/// 400 / 404 / 409 的拆包结果（`{error}` 原文 + 机器可读的 `gaps` + 未知字段）。
///
/// 和 `conflict.rs` 的 `Conflict` 同一个形状：**只拆包，不判断**。非 400 / 404 / 409
/// 一律 `None` —— 401（token 错）/ 5xx（引擎坏了）不许被说成「你请求写错了」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextRefusal {
    pub status: u16,
    /// 引擎 `{error}` 原文，不许翻译 / 改写（UI 逐字显示）。
    pub message: String,
    /// 400 里工具组不闭合的缺口表；别的状态码是空数组（不编缺口）。
    pub gaps: Vec<ToolGroupGap>,
    /// body 里没被上面吃掉的其它键（未知字段不丢）。
    pub extra: serde_json::Map<String, Value>,
}

impl ContextRefusal {
    pub fn kind(&self) -> ContextRefusalKind {
        match self.status {
            400 => ContextRefusalKind::Invalid,
            404 => ContextRefusalKind::MissingSession,
            409 => ContextRefusalKind::Busy,
            _ => ContextRefusalKind::Other,
        }
    }

    /// 这一条拒绝能不能靠**原样重发**过去：只有 `Busy` 能（等这一轮跑完），
    /// 其余重发只会拿到同样的答案。别把它和 `EngineError::retryable()` 搞混 ——
    /// 后者说的是「网络/5xx 值得退避重试」，这里是「同一个字节流，晚点再来」。
    pub fn wait_for_idle(&self) -> bool {
        self.kind() == ContextRefusalKind::Busy
    }
}

/// 把 `EngineError::Engine { .. }` 拆成 [`ContextRefusal`]（400 / 404 / 409 才算）。
pub fn refusal_of(err: &EngineError) -> Option<ContextRefusal> {
    let EngineError::Engine { status, body, .. } = err else {
        return None;
    };
    if !matches!(status, 400 | 404 | 409) {
        return None;
    }
    let value = body
        .as_deref()
        .and_then(|b| serde_json::from_str::<Value>(b).ok());
    let message = value
        .as_ref()
        .and_then(|v| v.get("error").and_then(Value::as_str))
        .map(str::to_owned)
        .or_else(|| body.clone())
        .unwrap_or_default();
    let gaps = value
        .as_ref()
        .and_then(|v| v.get("gaps"))
        .and_then(|g| serde_json::from_value::<Vec<ToolGroupGap>>(g.clone()).ok())
        .unwrap_or_default();
    let extra = value
        .as_ref()
        .and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .filter(|(k, _)| !matches!(k.as_str(), "error" | "gaps"))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default();
    Some(ContextRefusal {
        status: *status,
        message,
        gaps,
        extra,
    })
}
