//! nous-engine — qrd3wh `/v1/*` 的哑客户端。
//!
//! 三层：
//! - [`types`]：引擎回的形状（未知字段透传）。
//! - [`sse`]：SSE 帧解析。
//! - [`link`]：连引擎的状态机（断没断 / 下次重连还有多久）。纯算术，不碰 IO、不读墙钟。
//! - [`client`]：HTTP 转发（qrd3wh：会话/历史/流）。
//! - [`resource`]：三个资源仓（技能 / 提示词 / 扩展）的**文件读写**形状。
//! - [`elements`]：元素库（组 / 包）的读写形状 —— 一份 JSON 一个元素。
//! - [`media`]：包素材（图层）的清单 + 挑图公式 v2。
//! - [`pins`]：置顶的哑客户端（qrd3wh：Sessions 文档里的提交日志是单源）。
//!
//! token 注入只有一处实现（`auth`）：`EngineClient` 和 `PinClient` 共用，
//! 否则「配置里有 token，置顶却 401」这种事会安静地发生一遍（#10）。
//! - [`console`]：数据监控室六屏的展示类型（旧 旧面板客户端已在 #13 删除）。
//!
//! 不认业务规则，不碰 GPUI。UI 层要 16ms 合帧，那归 UI 层。

pub mod agent;
pub mod auth;
pub mod capabilities;
pub mod client;
pub mod conflict;
pub mod console;
pub mod context;
pub mod diff;
pub mod elements;
pub mod ext_doc;
pub mod inbox;
pub mod link;
pub mod media;
pub mod pins;
pub mod resource;
pub mod sse;
pub mod triggers;
pub mod types;
pub mod upstream;
pub mod usage;

/// 路径段编码（RFC 3986 的 unreserved 集合，其余一律 `%XX`）。
///
/// **只有这一份**：`client.rs` / `triggers.rs` / `agent.rs` 三处曾经各写一遍
/// （其中两处还漏了 `~`）—— 同一个字符在不同端点上编出两种地址，是那种要抓包才看得出
/// 来的错。`~` 是 unreserved，编成 `%7E` 虽然合法但没必要。
pub(crate) fn urlencoding(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

pub use capabilities::{
    AgentCapabilities, AgentExtensions, AgentFeatures, BackgroundTasksCapabilities, Capabilities,
    CompactionCapabilities, EventCapabilities, GraphEdge, GraphNodeInfo, Module, ModuleGraph,
    NestedToolsCapabilities, Provider, Reason, ReasonCode, Runtime, SeqCapabilities, Server,
    SnapshotCapabilities, WhenBusy,
};
pub use agent::{SignalClient, SignalError, SignalReceipt, SignalResult, signal_paths, SIGNAL_PATHS};

/// `GET /v1/_routes` 的回包。未知字段原样收在 `extra`；死路径不靠它做功能判定。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct RouteSnapshot {
    pub routes: Vec<RouteEntry>,
    #[serde(default)]
    pub modules: Vec<serde_json::Value>,
    #[serde(flatten)]
    pub extra: std::collections::HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct RouteEntry {
    #[serde(default)]
    pub module: String,
    pub method: String,
    pub path: String,
    #[serde(flatten)]
    pub extra: std::collections::HashMap<String, serde_json::Value>,
}
pub use client::{EngineClient, EngineError};
pub use link::Link;
pub use client::{client_paths, CLIENT_PATHS};
pub use console::{StatsClient, STATS_PATHS};
pub use conflict::{Conflict, conflict_of};
pub use context::{
    refusal_of, ContextAction, ContextExclusionsReceipt, ContextExclusionsRequest, ContextRefusal,
    ContextRefusalKind, ToolGroupGap,
};

/// 协议层实际发出、且引擎 recovery 分支确实有的 stats 路径（给白名单自检拼表）。
pub fn stats_paths() -> &'static [(&'static str, &'static str)] {
    STATS_PATHS
}

pub use elements::{
    Element, ElementFile, ElementKind, ElementList, ElementPush, ElementReceipt, ElementRepo,
    ElementResolved, Elements,
};
pub use types::{ProbeOut, ProbeStep, PROBE_STEPS};
pub use types::{ResetOutcome, ResetRequest};
pub use inbox::{InboxItem, InboxState, QueuedInput, QueuedSubmission, QueuedWrite, INBOX_KIND};
pub use ext_doc::{ExtDoc, ExtState, EXT_KIND};
pub use usage::{UsageDocument, USAGE_KIND, entry_usage, model_key};
pub use pins::{PinClient, PinError, pin_paths};
pub use resource::{
    ellipsis_middle, is_repo_level_file, pending_unit_count, HistoryItem, NewExtension, NewPrompt,
    NewSkill, Repo, RepoHistory, RepoPending, RepoPendingUnit, RepoStatus, ResourceFile,
    ResourceFileEntry, ResourceFiles, ResourceRef, RollbackResult, SaveFile, REPO_LEVEL_NAMES,
};
pub use sse::{
    Boundary, Change, Compaction, CompactionFailure, ContextBoundary, ContextUsage, Deferred,
    DocumentValue,
    Envelope, Frame, Generation, Live, LiveGeneration, NestedTool, ResyncPolicy, Retry, Run,
    RunFailure, SseError, SseEvent, Signal, Snapshot, SubmissionEntry, Task, TaskState,
    ToolSlot, Yield,
};
pub use triggers::TriggerClient;
pub use upstream::{
    AdoptResult, CheckCache, Compared, ComparedFile, Preview, PreviewHome, Source, SourceVersion,
    Sources, States, SkillState, Tree, TreeItem, UpstreamClient, UpstreamError, UpstreamFile, UpstreamOverview,
    UpstreamStatus, upstream_paths, UPSTREAM_PATHS, REPO as UPSTREAM_REPO,
};

#[cfg(test)]
mod urlencoding_tests {
    use super::urlencoding;

    /// unreserved 原样过，其余一律 `%XX`；`~` 是 unreserved（以前两处实现漏了它，
    /// 同一个名字在两个端点上编出两种地址）。
    #[test]
    fn unreserved_passes_through_and_the_rest_is_escaped() {
        assert_eq!(urlencoding("abcXYZ019-_.~"), "abcXYZ019-_.~");
        assert_eq!(urlencoding("a b"), "a%20b");
        assert_eq!(urlencoding("会话"), "%E4%BC%9A%E8%AF%9D");
        assert_eq!(urlencoding("a/b"), "a%2Fb", "路径段里的 / 必须编掉，不然穿越了");
        assert_eq!(urlencoding("a?b#c"), "a%3Fb%23c");
        assert_eq!(urlencoding(""), "");
    }
}
