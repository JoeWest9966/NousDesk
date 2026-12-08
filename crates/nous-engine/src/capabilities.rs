//! `GET /v1/capabilities` 的强类型形状。
//!
//! 未知字段一律用 `serde_json::Value` / `#[serde(flatten)] extra` 收着原样透传；
//! **不许** `deny_unknown_fields` —— 引擎加字段这边不该编译不过。
//! 这里的规则只有「引擎说了什么」，不判断功能能不能用（那在 `capability.rs`）。

use std::collections::HashMap;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct Capabilities {
    /// 合同主版本。不匹配由 UI 出横幅，不做降级猜测。
    pub contract: u32,
    pub server: Server,
    pub modules: Vec<Module>,
    pub runtime: Runtime,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

impl Capabilities {
    /// 附件上传（Desk#63 / demo 08-B 的「转附件」）开没开。
    ///
    /// 内核 Nous#123 已在 `/v1/capabilities` 顶层声明：
    ///
    /// ```json
    /// { "resources": { "upload": true } }
    /// ```
    ///
    /// 缺省 `false` —— 老引擎一律按「没有」处理。客户端不许把「没声明」猜成「大概能用」：
    /// 那会让按钮亮着、点下去 404（Desk#17 的老毛病）。只有真装配了存储的内核才回 `true`。
    ///
    /// 只读 `extra`，不在这里新加强类型字段（AGENTS「未知字段用 `serde_json::Value`
    /// 收着原样透传」）：内核以后给 `resources` 加字段不用改这边。
    pub fn resources_upload(&self) -> bool {
        self.extra
            .get("resources")
            .and_then(|r| r.get("upload"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    }

    /// `#107`（多库 Nous#177）：`capabilities.databases` 的四门。
    ///
    /// 内核 `/v1/capabilities` 顶层多一格（加法键，`wire.md`「多库（#177）」）：
    ///
    /// ```json
    /// "databases": {
    ///   "list":   { "enabled": true },
    ///   "create": { "enabled": true },
    ///   "rename": { "enabled": false, "reason": "…" },
    ///   "delete": { "enabled": true }
    /// }
    /// ```
    ///
    /// 老引擎**整个键都没有** → `None` = 能力位缺失。调用方（`capability.rs` 的
    /// `databases_gate`）一律按「不支持」处理，**不许**拿 `/v1/databases*` 的 404 反推。
    /// 这里只解析形状、不判功能能不能用（AGENTS：判定只有 capability.rs 一处）。
    pub fn databases(&self) -> Option<DatabasesCapabilities> {
        let value = self.extra.get("databases")?;
        if !value.is_object() {
            return None;
        }
        serde_json::from_value(value.clone()).ok()
    }

    /// `#156` 的 `agent` 块：**能力粒度**的声明（`wire.md` §「能力粒度：`agent` 块」）。
    ///
    /// 老引擎没有这一块 → `None`，调用方一律按「没有」处理（`AgentCapabilities::absent`）。
    /// 不在这里判断功能能不能用 —— 判定只在 `capability.rs` 的 `Feature → gate` 一处。
    ///
    /// 读法是「缺省即否」：块里没有的键 = 引擎没声明 = 不可用。**不许**把缺省猜成
    /// 「大概能用」—— 那正是「按钮亮着、点下去 404」的老毛病。
    pub fn agent(&self) -> Option<AgentCapabilities> {
        let value = self.extra.get("agent")?;
        AgentCapabilities::from_value(value)
    }

    /// 这一份声明里的合同版本（老引擎放在顶层 `contract`，`#156` 起 `agent.contract`
    /// 也有一份；两者不一致时以**顶层**为准 —— 那是模块门的版本，`agent` 只是它的细分）。
    pub fn agent_contract(&self) -> u32 {
        self.agent()
            .and_then(|agent| agent.contract)
            .unwrap_or(self.contract)
    }
}

/// `#156` 的 `agent` 块。**逐格照 `wire.md` 的声明抄**，多一个键不认识也不炸。
///
/// 三态说明（`wire.md`）：
/// - `true` / `false`：整块可用 / 不可用；
/// - 对象：同一能力里分几件（压缩的 configure / manual / auto；嵌套工具的
///   snapshot / events），**每件单独给值**。客户端不许拿对象当 truthy。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCapabilities {
    /// 引擎自报的 agent 契约版本（`#156` 起是 2）。老引擎没有 → `None`。
    #[serde(default)]
    pub contract: Option<u32>,
    #[serde(default)]
    pub snapshot: Option<SnapshotCapabilities>,
    #[serde(default)]
    pub events: Option<EventCapabilities>,
    #[serde(default)]
    pub features: AgentFeatures,
    #[serde(default)]
    pub when_busy: Option<WhenBusy>,
    #[serde(default)]
    pub extensions: Option<AgentExtensions>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

impl AgentCapabilities {
    /// 从 `capabilities.agent` 的原始 `Value` 解。**解不动就返回 `None`** ——
    /// 一份说不清的声明不许被当成「有」。
    pub fn from_value(value: &serde_json::Value) -> Option<Self> {
        if !value.is_object() {
            return None;
        }
        serde_json::from_value(value.clone()).ok()
    }

    /// 引擎**没有**这一块时的形状：一律不可用。
    pub fn absent() -> Self {
        Self::default()
    }

    /// 首帧快照的切点是不是 `seq`（`#156` §1：快照与后续帧必须能对账）。
    pub fn snapshot_cut_is_seq(&self) -> bool {
        self.snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.cut.as_deref())
            == Some("seq")
    }

    /// 慢消费者策略是不是「关流」（`disconnect`）。`#156` §3 的另一条合法值不存在 ——
    /// 服务端不发 `resync_required`，关流本身就是信号。
    pub fn slow_consumer_disconnects(&self) -> bool {
        self.events
            .as_ref()
            .and_then(|events| events.slow_consumer.as_deref())
            == Some("disconnect")
    }

    /// 引擎声明能不能投递 signal（`POST /v1/tasks/:id/signal`）。
    pub fn signals(&self) -> bool {
        self.features.signals.unwrap_or(false)
    }

    /// Desk-A6R1（#93）：引擎声不声明**上下文条目级排除**
    /// （`POST /v1/sessions/:id/context/exclusions`，`features.contextExclusions`）。
    ///
    /// 缺省即否：`None`（老引擎 / 加法键还没给）与 `false` 同效 —— 入口灰着，
    /// 理由走 `capability.rs` 的统一那句。不许把「没声明」猜成「大概能用」：
    /// 那正是「按钮亮着、点下去 404」的老毛病。
    pub fn context_exclusions(&self) -> bool {
        self.features.context_exclusions.unwrap_or(false)
    }

    pub fn approvals(&self) -> bool {
        self.features.approvals.unwrap_or(false)
    }

    pub fn steer(&self) -> bool {
        self.features.steer.unwrap_or(false)
    }

    pub fn follow_up(&self) -> bool {
        self.features.follow_up.unwrap_or(false)
    }

    pub fn reset(&self) -> bool {
        self.features.reset.unwrap_or(false)
    }

    pub fn handoff(&self) -> bool {
        self.features.handoff.unwrap_or(false)
    }

    /// 压缩的三件（configure / manual / auto）各判各的，**不拿对象当 truthy**。
    pub fn compaction(&self) -> CompactionCapabilities {
        self.features.compaction.clone().unwrap_or_default()
    }

    /// 嵌套工具的两件（snapshot / events）各判各的。
    pub fn nested_tools(&self) -> NestedToolsCapabilities {
        self.features.nested_tools.clone().unwrap_or_default()
    }

    /// 后台任务的三件（observe / signal / abort）。
    pub fn background_tasks(&self) -> BackgroundTasksCapabilities {
        self.features.background_tasks.clone().unwrap_or_default()
    }

    /// Desk-A9：`agent.extensions` 的声明面（协议版本 / 状态文档 / reload / probe /
    /// registryRefresh）。`extensions` 本身是 `Option`：老引擎没有这一块 → 全部按「没有」
    /// 处理（缺省即否），调用方不许把 `None` 猜成「大概能用」。
    pub fn extensions_protocol(&self) -> Option<u32> {
        self.extensions.as_ref().and_then(|e| e.protocol)
    }

    pub fn extensions_state_document(&self) -> Option<String> {
        self.extensions
            .as_ref()
            .and_then(|e| e.state_document.clone())
    }

    pub fn extensions_reload(&self) -> bool {
        self.extensions.as_ref().is_some_and(|e| e.reload)
    }

    pub fn extensions_probe(&self) -> bool {
        self.extensions.as_ref().is_some_and(|e| e.probe)
    }

    pub fn registry_refresh(&self) -> Option<String> {
        self.extensions
            .as_ref()
            .and_then(|e| e.registry_refresh.clone())
    }

    /// 引擎收哪个 `whenBusy` 值（`accepted` 是封闭清单）。
    pub fn accepts_when_busy(&self, value: &str) -> bool {
        self.when_busy
            .as_ref()
            .is_some_and(|when_busy| when_busy.accepted.iter().any(|v| v == value))
    }

    /// 这个值是不是「收下但映射到别的行为」（`followUp` → `queue`）。
    pub fn when_busy_alias(&self, value: &str) -> Option<&str> {
        self.when_busy
            .as_ref()
            .and_then(|when_busy| when_busy.aliases.get(value).map(String::as_str))
    }
}

/// `#107`（多库 Nous#177）：`capabilities.databases` 的整块。
///
/// 列库 / 建库 / 改名 / 删库**各自一格**，与引擎的四个 gate 一一对应（不是一格里再套
/// 子对象）。读法「缺省即否」：块里没有的动作 = 引擎没声明 = 不可用。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct DatabasesCapabilities {
    #[serde(default)]
    pub list: DatabaseGate,
    #[serde(default)]
    pub create: DatabaseGate,
    #[serde(default)]
    pub rename: DatabaseGate,
    #[serde(default)]
    pub delete: DatabaseGate,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `databases.<动作>`：一格 `{ "enabled": bool, "reason": string? }`。
///
/// `enabled:true` 不带 `reason`；`false` 带一句人话。`reason` 原样透传，
/// 客户端只把它翻成一句话（`disabled_text`），**不解析、不猜**。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct DatabaseGate {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `agent.snapshot`：切点与内嵌了哪些数据。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotCapabilities {
    /// 切点字段名（`#156` 起是 `seq`）。
    #[serde(default)]
    pub cut: Option<String>,
    /// 快照内嵌了哪些数据（内嵌 = 客户端不必再发第二个 GET 去对账）。
    #[serde(default)]
    pub fields: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

impl SnapshotCapabilities {
    /// 快照里有没有这一份数据（`live` / `tasks` / `submissions` …）。
    pub fn has(&self, field: &str) -> bool {
        self.fields.iter().any(|f| f == field)
    }
}

/// `agent.events`：身份键、run 身份、`seq` 表示法、慢消费者策略。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventCapabilities {
    /// 能当身份用的键（`sessionId` / `seq` / `taskId` / `callId` …）。
    #[serde(default)]
    pub identity: Vec<String>,
    /// run 的身份字段（`live.run.taskId` —— 没有单独的 `runId`）。
    #[serde(default)]
    pub run_identity: Option<String>,
    #[serde(default)]
    pub seq: Option<SeqCapabilities>,
    /// `disconnect` = 慢消费者关流，客户端重连拿新快照。
    #[serde(default)]
    pub slow_consumer: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

impl EventCapabilities {
    pub fn has_identity(&self, key: &str) -> bool {
        self.identity.iter().any(|k| k == key)
    }
}

/// `agent.events.seq`：合帧时 `seq` 怎么表示。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeqCapabilities {
    /// 最后一条提交的字段名（`seq`）。
    #[serde(default)]
    pub last: Option<String>,
    /// 第一条提交的字段名（`seqFrom`，只在跨提交时出现）。
    #[serde(default)]
    pub first: Option<String>,
    /// `seq` 跳号是不是无损（`#156`：一条提交可以产 0 帧）。
    #[serde(default)]
    pub gaps_are_lossless: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `agent.features`：每个功能一格的原始值。
///
/// 布尔格用 `Option<bool>`：`None` = 引擎没说 = 不可用（和 `false` 同效，但保留
/// 「没声明」与「声明了不行」的区别给诊断用）。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentFeatures {
    #[serde(default)]
    pub signals: Option<bool>,
    #[serde(default)]
    pub approvals: Option<bool>,
    #[serde(default)]
    pub steer: Option<bool>,
    #[serde(default)]
    pub follow_up: Option<bool>,
    #[serde(default)]
    pub reset: Option<bool>,
    #[serde(default)]
    pub handoff: Option<bool>,
    #[serde(default)]
    pub compaction: Option<CompactionCapabilities>,
    #[serde(default)]
    pub nested_tools: Option<NestedToolsCapabilities>,
    #[serde(default)]
    pub background_tasks: Option<BackgroundTasksCapabilities>,
    /// Desk-A6R1（#93）：上下文**条目级排除**（内核 Nous#167）。
    /// 线上键是 `contextExclusions`（结构体上的 `rename_all = "camelCase"`）。
    /// 缺省即否 —— 没声明就是不可用，不猜（老引擎形状）。
    #[serde(default)]
    pub context_exclusions: Option<bool>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `features.compaction`：配置 / 手动 / 自动三件，外加触发表。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionCapabilities {
    #[serde(default)]
    pub configure: bool,
    #[serde(default)]
    pub manual: bool,
    #[serde(default)]
    pub auto: bool,
    /// 已接的触发器（`threshold` / `overflow` / `manual`）。
    #[serde(default)]
    pub triggers: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `features.nestedTools`：快照里有、事件有没有是两件事。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NestedToolsCapabilities {
    #[serde(default)]
    pub snapshot: bool,
    #[serde(default)]
    pub events: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `features.backgroundTasks`：看得见 / 投得进 / 停得掉。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTasksCapabilities {
    #[serde(default)]
    pub observe: bool,
    #[serde(default)]
    pub signal: bool,
    #[serde(default)]
    pub abort: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `agent.whenBusy`：收哪些值、哪些是别名、哪些明确 400。
///
/// 三个清单都是**封闭**的：`steer` / `reject` 在 `unsupported` 里，客户端不许
/// 「大概能发」地发出去再让引擎 400 —— 也不许静默换成排队（`wire.md`：那会把一句
/// 插话变成另一种行为）。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhenBusy {
    #[serde(default)]
    pub accepted: Vec<String>,
    /// 收下但映射到别的行为（`{"followUp": "queue"}`）。
    #[serde(default)]
    pub aliases: HashMap<String, String>,
    /// 明确不支持、必须 400 的值。
    #[serde(default)]
    pub unsupported: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

impl WhenBusy {
    pub fn is_unsupported(&self, value: &str) -> bool {
        self.unsupported.iter().any(|v| v == value)
    }
}

/// `agent.extensions`：扩展运行时的可观察状态。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentExtensions {
    /// 扩展协议版本（`#145` 起是 4）。
    #[serde(default)]
    pub protocol: Option<u32>,
    /// 状态文档的 kind（`pi.ext`）。
    #[serde(default)]
    pub state_document: Option<String>,
    #[serde(default)]
    pub reload: bool,
    #[serde(default)]
    pub probe: bool,
    /// 注册表什么时候刷新（`reload`）。
    #[serde(default)]
    pub registry_refresh: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Server {
    pub name: String,
    pub version: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Module {
    pub name: String,
    pub enabled: bool,
    /// 引擎声明的端点清单。**这里只解析与透传，不拿它做客户端路由自检** ——
    /// 那份比对（拿 `/v1/_routes` 的真快照当夹具）由 Desk #14 接手；
    /// 在此之前别在这里半途加一个「声明了但没有调用」的草率判定。
    #[serde(default)]
    pub endpoints: Vec<String>,
    #[serde(default)]
    pub reason: Option<Reason>,
    /// Nous#88 的可选展示字段。老引擎没有 → `None`，UI 降级到 server.version /「—」，
    /// 不阻塞协议层解析，也不把这些字段当功能判定。
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub layer: Option<String>,
    #[serde(default)]
    pub required: Option<bool>,
    #[serde(rename = "crate", default)]
    pub crate_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// 出品方（规则 10）："nous" / "data" …；老引擎没有这个字段 → None。
    #[serde(default)]
    pub vendor: Option<String>,
    /// Nous#95：模块启停覆写的来源。`manifest` = 发行清单原值，`override` = 运行时覆写。
    /// 老引擎没有这个字段 → `None`，UI 按 capabilities 报的 `enabled` 原样显示。
    #[serde(default)]
    pub enabled_source: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `GET /v1/modules/graph` 的回包：模块级的 crate 依赖图（内核
/// `About_Modules` 插件把它当**只读投影**发出来；内核 #99 之前叫
/// `AboutME_ModuleRelationshipNetwork`）。
///
/// 三条边界，别在这里越过去：
/// 1. **只表达 crate 边**（`plugin.toml [requires]`）。语义依赖（「Extend 要靠 env 给
///    路径」）内核里没有字段，这边也不许「大概补一条」。
/// 2. 边的两端是**模块全名**（与 `Capabilities::modules[].name` 同一套字面量）；
///    `via` 才是被用到的包名。名字 → 中文之类的事在客户端一张表都没有（规则 9）。
/// 3. `unmapped` 是「被依赖、但没有对应模块」的包名清单 —— 图不完整时要说出来，
///    不能静默丢。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModuleGraph {
    /// 生成本图的引擎版本（构建期内嵌的那份清单对应的 release）。
    #[serde(default)]
    pub generated_for: String,
    #[serde(default)]
    pub nodes: Vec<String>,
    #[serde(default)]
    pub edges: Vec<GraphEdge>,
    /// 节点的册页（引擎 0.1.43 起）。**老引擎没有这个键** → 空表，调用方按「没有册页」
    /// 降级成 `—`，不报错、也不拿 `capabilities` 里的东西硬凑。
    #[serde(default)]
    pub node_info: Vec<GraphNodeInfo>,
    #[serde(default)]
    pub unmapped: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 一个节点的册页（`ModuleGraph::node_info` 的一项）。
///
/// 它存在的理由：`/v1/capabilities` 只收录**自带端点**的模块，图里的依赖层库在那里
/// 没有条目。这几格引擎从各自 `plugin.toml` 原样抄出来 —— 缺清单的字段是**空串**，
/// 而空串只有一个含义「清单里确实没写」。所以取用方判空：空串一律当没有（`—`），
/// 不许用引擎版本或别的什么顶上。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GraphNodeInfo {
    pub name: String,
    /// 层（`kernel` / `platform` / `app` / `dev`）。
    #[serde(default)]
    pub layer: String,
    /// 插件自己的版本（规则 8）。可能是空串：清单没写版本。
    #[serde(default)]
    pub version: String,
    /// 提供它的包名（`plugin.toml` 的 `crate`）。字段名转写：`crate` 是 Rust 关键字。
    #[serde(default, rename = "crate")]
    pub crate_name: String,
    /// 出品方（规则 10）。
    #[serde(default)]
    pub vendor: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GraphEdge {
    /// 依赖方（模块全名）。
    pub from: String,
    /// 被依赖方（模块全名）。
    pub to: String,
    /// 这条边来自哪个包名（`plugin.toml [requires]` 的键）。老引擎可能没有 → 空串。
    #[serde(default)]
    pub via: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `reason.code` 四值封闭；未知值不解析成第五个变体 —— 老客户端不该因为服务端加了
/// 一个 code 就崩。未知值按「不可用 + 显示 message」处理，分支只在 `capability.rs` 里。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    NotImplemented,
    DisabledByManifest,
    Frozen,
    NeedsCredentials,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Reason {
    pub code: ReasonCode,
    /// 给人看的文案。**只显示不解析** —— 改文案不许改行为。
    pub message: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Runtime {
    #[serde(default)]
    pub provider: Provider,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Provider {
    /// `false` 时输入**不灰**，只在发送前提示「没配凭证会 503」。
    #[serde(default)]
    pub configured: bool,
    /// `faux` = 演示模式（标题栏角标）。缺字段按 `real` 处理 —— 老引擎不能因此挂角标。
    #[serde(default = "default_provider_kind")]
    pub kind: String,
    #[serde(default)]
    pub message: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

fn default_provider_kind() -> String {
    "real".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_exact_capabilities_shape_and_keeps_unknown_fields() {
        let body = serde_json::json!({
            "contract": 1,
            "server": { "name": "nous", "version": "0.1.0", "build": "abc" },
            "modules": [
                { "name": "sessions", "enabled": true,
                  "endpoints": ["GET /v1/sessions"], "newField": 7 },
                { "name": "presets", "enabled": false,
                  "reason": { "code": "not_implemented", "message": "还没做", "hint": "x" } }
            ],
            "runtime": { "provider": {
                "configured": false, "kind": "faux", "message": "假回复", "newKey": true
            }, "future": 1 },
            "services": [{ "name": "engine", "base": "http://127.0.0.1:1" }]
        });
        let caps: Capabilities = serde_json::from_value(body).unwrap();
        assert_eq!(caps.contract, 1);
        assert_eq!(caps.server.version, "0.1.0");
        assert_eq!(caps.server.extra["build"], "abc");
        assert_eq!(caps.modules[0].endpoints, vec!["GET /v1/sessions"]);
        assert_eq!(caps.modules[0].extra["newField"], 7);
        assert_eq!(caps.modules[1].reason.as_ref().unwrap().code, ReasonCode::NotImplemented);
        assert_eq!(caps.modules[1].reason.as_ref().unwrap().extra["hint"], "x");
        assert_eq!(caps.runtime.provider.kind, "faux");
        assert!(!caps.runtime.provider.configured);
        assert_eq!(caps.runtime.provider.extra["newKey"], true);
        assert_eq!(caps.runtime.extra["future"], 1);
        assert_eq!(caps.extra["services"][0]["name"], "engine");
    }

    /// #18 / Nous#88：`modules[]` 的六个展示字段是可选的。
    /// 老引擎没有这些字段时不许反序列化失败，要能一路走到 UI 的降级显示。
    #[test]
    fn module_optional_display_fields_default_when_absent() {
        let caps: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 1,
            "server": { "name": "nous", "version": "0.1.3" },
            "modules": [
                { "name": "old", "enabled": true, "endpoints": [] },
                { "name": "new", "enabled": true, "endpoints": [],
                  "version": "0.2.0", "kind": "编译期", "layer": "app",
                  "required": true, "crate": "nous-new", "description": "新模块",
                  "vendor": "data" }
            ],
            "runtime": { "provider": { "configured": false } }
        }))
        .unwrap();
        let old = &caps.modules[0];
        assert!(old.version.is_none() && old.kind.is_none() && old.layer.is_none());
        assert!(old.required.is_none() && old.crate_name.is_none() && old.description.is_none());
        assert_eq!(old.vendor, None, "老引擎没有 vendor 字段必须解析成 None");
        let new = &caps.modules[1];
        assert_eq!(new.version.as_deref(), Some("0.2.0"));
        assert_eq!(new.kind.as_deref(), Some("编译期"));
        assert_eq!(new.layer.as_deref(), Some("app"));
        assert_eq!(new.required, Some(true));
        assert_eq!(new.crate_name.as_deref(), Some("nous-new"));
        assert_eq!(new.description.as_deref(), Some("新模块"));
        assert_eq!(new.vendor.as_deref(), Some("data"));
    }

    #[test]
    fn missing_provider_kind_defaults_to_real() {
        let caps: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 1,
            "server": { "name": "nous", "version": "0.1.0" },
            "modules": [],
            "runtime": { "provider": { "configured": false, "message": "没凭证" } }
        }))
        .unwrap();
        assert_eq!(caps.runtime.provider.kind, "real");
    }

    /// Desk#63 / 08-B / #73：附件上传的引擎半边只认 `resources.upload`。
    ///
    /// 老内核没有 `POST /v1/resources`（也就不声明它）—— 所以缺省必须是 `false`：
    /// 判成 `true` 就是“按钮亮着、点下去 404”。等内核落地后，这一条测试反过来钉住的
    /// 就是“声明了才开”。
    #[test]
    fn resources_upload_defaults_to_false_and_follows_the_declaration() {
        let base = serde_json::json!({
            "contract": 1,
            "server": { "name": "nous", "version": "0.1.0" },
            "modules": [],
            "runtime": { "provider": { "configured": false } }
        });
        let caps: Capabilities = serde_json::from_value(base.clone()).unwrap();
        assert!(!caps.resources_upload(), "引擎没声明时必须是 false");

        // 声明成 false / 非布尔 / 半边字段：一律按没有。
        for declared in [
            serde_json::json!({ "resources": { "upload": false } }),
            serde_json::json!({ "resources": { "upload": "true" } }),
            serde_json::json!({ "resources": {} }),
            serde_json::json!({ "resources": null }),
            serde_json::json!({ "upload": true }),
        ] {
            let mut body = base.clone();
            body.as_object_mut()
                .unwrap()
                .extend(declared.as_object().unwrap().clone());
            let caps: Capabilities = serde_json::from_value(body).unwrap();
            assert!(!caps.resources_upload(), "{declared} 不该算“有上传接口”");
        }

        // 真声明了才开。
        let mut body = base;
        body.as_object_mut().unwrap().insert(
            "resources".into(),
            serde_json::json!({ "upload": true, "future": "x" }),
        );
        let caps: Capabilities = serde_json::from_value(body).unwrap();
        assert!(caps.resources_upload());
        assert_eq!(caps.extra["resources"]["future"], "x", "未知字段原样透传");
    }

    /// `#107`（多库 Nous#177）：`capabilities.databases` 四门的形状。
    ///
    /// 三条：
    /// 1. 老引擎**整个键都没有** → `None`（能力位缺失，不是「四门都 false」）；
    /// 2. 有键就逐门解析，`enabled:true` 不带 reason、`false` 带一句人话；
    /// 3. 块里没列的动作 = 缺省即否（不许把「没写」猜成「能用」）。
    #[test]
    fn databases_four_gates_parse_per_key_and_absent_key_is_none() {
        let old: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.45" },
            "modules": [],
            "runtime": { "provider": { "kind": "real" } }
        }))
        .unwrap();
        assert!(old.databases().is_none(), "旧引擎没有 databases 键 = 能力位缺失");

        let new: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.60" },
            "modules": [],
            "runtime": { "provider": { "kind": "real" } },
            "databases": {
                "list": { "enabled": true },
                "create": { "enabled": false, "reason": "只读装配" },
                "rename": { "enabled": true },
                "delete": { "enabled": true, "future": 7 }
            }
        }))
        .unwrap();
        let dbs = new.databases().expect("新引擎必须解析出四门");
        assert!(dbs.list.enabled);
        assert_eq!(dbs.list.reason, None, "开着不带 reason");
        assert!(!dbs.create.enabled);
        assert_eq!(dbs.create.reason.as_deref(), Some("只读装配"));
        assert!(dbs.rename.enabled && dbs.delete.enabled);
        assert_eq!(dbs.delete.extra["future"], 7, "门里的未知字段原样透传");

        // 块里只写了一门：其余三门缺省即否。
        let partial: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.60" },
            "modules": [],
            "runtime": { "provider": { "kind": "real" } },
            "databases": { "list": { "enabled": true } }
        }))
        .unwrap();
        let dbs = partial.databases().unwrap();
        assert!(dbs.list.enabled, "写了的那一门照写");
        for gate in [&dbs.create, &dbs.rename, &dbs.delete] {
            assert!(!gate.enabled && gate.reason.is_none(), "没写的动作 = 不可用，不猜");
        }

        // 键在但不是对象：解不动就 `None`（和 agent 块同一条规矩）。
        let broken: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.60" },
            "modules": [],
            "runtime": { "provider": { "kind": "real" } },
            "databases": true
        }))
        .unwrap();
        assert!(broken.databases().is_none(), "说不清的声明不许当成有");
    }
}
