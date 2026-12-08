//! 能力面判定：唯一一处决定「某个用户功能能不能用」。
//!
//! 真相只有 `GET /v1/capabilities` 这一份：模块声明关着 / 没实现 / 冻结，
//! 入口就灰掉。这里不碰 HTTP、不碰 GPUI —— 纯函数 + 一张路径映射表。

use nous_engine::Capabilities;
use nous_engine::types::{Device, ExtItem};
use nous_engine::{Module, Reason, ReasonCode};

/// 用户能看见的功能面。名字按 Nous #47 的清单名（注意是 `Ext`，不是 `Extensions`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    Sessions,
    Presets,
    Archive,
    Combos,
    Triggers,
    Skills,
    Prompts,
    Selection,
    Device,
    Stats,
    Ext,
    /// 元素库（组 / 包）：一份 JSON 一个元素（旧面板 `k3skws` 块）。
    Elements,
    /// `#79`：agent 面的能力（声明在 `/v1/capabilities` 的 `agent.features`；
    /// 九项 + Desk-A6R1 #93 的 `ContextExclusions` = 十项）。
    ///
    /// 它们**不在** [`Feature::ALL`] 里，和 [`Feature::Attachments`] 同一个道理：
    /// `ALL` 是「引擎模块 → 桌面页」的对照表（插件页按它判「已登记 / 未登记」），
    /// 而这些能力没有自己的引擎模块 —— 声明在 `agent` 块里，宿主模块都是 `Sessions`。
    /// 硬塞进 `ALL` 会让插件页凭空多十行、`module_feature("Sessions")` 也开始抢一个
    /// 不存在的模块名。
    ///
    /// 判定仍走 [`agent_gate`] 一处：**只读引擎声明，不靠 404 猜**。
    Signals,
    Approvals,
    Steer,
    FollowUp,
    Reset,
    Handoff,
    Compaction,
    NestedTools,
    BackgroundTasks,
    /// Desk-A6R1（#93）：上下文**条目级排除**（让模型看不见 / 重新看见若干 entry）。
    ///
    /// 声明在 `agent.features.contextExclusions`（内核 Nous#167），走的是**能力级**门：
    /// 「Sessions 装着」不等于「引擎有这条端点」—— 部署引擎（0.1.50）两样都还没有，
    /// 所以这条今天一律灰着（`dead_paths.rs` 记着等票 Nous#167）。
    ///
    /// **不在 [`Feature::ALL`] 里**（和另外九项同一个道理）：它没有自己的引擎模块。
    ContextExclusions,
    /// `#107`（多库 Nous#177）：库清单的**四个动作**，与引擎 `capabilities.databases`
    /// 的四个 gate **一一对应**（不是一个 `Databases` 再分裂 —— 那样 UI 拿不到
    /// 「能改名但不能删」这种差别）。
    ///
    /// 四门共用**一个**引擎模块 `Data_Databases`（`Feature::DATABASES`），所以
    /// 它们**不在** [`Feature::ALL`] 里：`ALL` 是「模块 ↔ 面」的一对一表，
    /// 四个变体写进去会让 `module_feature()` 只认得出第一门，另外三门的 `gate()`
    /// 永远 `Unknown`。判定走 [`databases_gate`] 一处（模块门 + 能力位门两半）。
    DatabasesList,
    DatabasesCreate,
    DatabasesRename,
    DatabasesDelete,
    /// 长粘贴的「转附件」（Desk#63）。
    ///
    /// **不在 [`Feature::ALL`] 里**：`ALL` 是「引擎模块 → 桌面页」的那张对照表
    /// （插件页按它判「已登记 / 未登记」），而附件没有自己的引擎模块 —— 硬塞进去会让
    /// 插件页凭空多一行、`module_feature()` 也开始觊觎一个不存在的模块名。
    /// 它的门是**两半**（引擎声明 `resources.upload` + 客户端已接），见
    /// [`attachments_enabled`]；理由只从 `Desktop::disabled_reason` 一处出去。
    Attachments,
}

impl Feature {
    /// 这个功能的代表路径：UI 入口守卫走 [`gate_for_path`]，
    /// 于是 41 条路径映射表不是死代码，而是每次灰入口都过一遍。
    pub(crate) fn probe_path(self) -> (&'static str, &'static str) {
        match self {
            Self::Sessions => ("GET", "v1/sessions"),
            Self::Presets => ("GET", "v1/presets/{section}"),
            Self::Archive => ("GET", "v1/archive"),
            Self::Combos => ("GET", "v1/combos/{section}"),
            Self::Triggers => ("GET", "v1/trigger-projects"),
            Self::Skills => ("GET", "v1/skills"),
            Self::Prompts => ("GET", "v1/prompts"),
            Self::Selection => ("GET", "v1/selection"),
            Self::Device => ("GET", "v1/device"),
            Self::Stats => ("GET", "v1/stats/usage"),
            Self::Ext => ("GET", "v1/extensions"),
            Self::Elements => ("GET", "v1/elements"),
            // Desk#73 已落活：这条探针进 `ENGINE_ROUTES`，真正的功能门仍是
            // `attachments_enabled()` 的两半（引擎声明 ∧ 客户端已接）。
            Self::Attachments => ("POST", "v1/resources"),
            // `#79`：agent 面的能力。探针取**这条能力真正会打的端点**（不是模块名）：
            // signal 投递 / 发消息 / 读流 / 写会话配置。它们同时在 `CLIENT_PATHS` 里，
            // 所以「客户端认得但引擎没有」这条漂移检查也覆盖得到。
            Self::Signals => ("POST", "v1/tasks/{id}/signal"),
            // 审批门的投递也走 signal（`wire.md`：`app.approval` 那类键），
            // 所以探针同一条 —— 只是门不同（`agent.features.approvals`）。
            Self::Approvals => ("POST", "v1/tasks/{id}/signal"),
            // steer / followUp 都是「忙的时候发一句」，端点就是发消息那一条。
            Self::Steer => ("POST", "v1/sessions/{id}/messages"),
            Self::FollowUp => ("POST", "v1/sessions/{id}/messages"),
            // reset / handoff 现在**没有** `/v1` 入口（`agent.features.reset = false`）。
            // 探针指向会承载它的那条写端点（发消息），门仍只看声明 —— 声明翻 `true`
            // 之后这条探针就是真会打的地址。
            Self::Reset => ("POST", "v1/sessions/{id}/messages"),
            Self::Handoff => ("POST", "v1/sessions/{id}/messages"),
            // 压缩：配置面在 `POST /v1/sessions/{id}/config`（`compaction.configure`），
            // 手动 / 自动各有自己的子键。
            Self::Compaction => ("POST", "v1/sessions/{id}/config"),
            // 嵌套工具与后台任务都是「读得到」的能力：快照 + 流都在 events 这条上。
            Self::NestedTools => ("GET", "v1/sessions/{id}/events"),
            Self::BackgroundTasks => ("GET", "v1/sessions/{id}/events"),
            // Desk-A6R1（#93）：这条能力有自己的写端点（不是借 messages 的）。
            // 引擎接线前它在 `dead_paths.rs` 的等票台账里，探针照旧指向它 ——
            // 归属与可用性是两件事：`feature_for_path` 认得这条路径，门仍只看声明。
            Self::ContextExclusions => ("POST", "v1/sessions/{id}/context/exclusions"),
            // `#107`：库清单的四条**真端点**（不是占位）；各自一门，与引擎 gate 一一对应。
            // 端点写在 `dead_paths.rs` 的台账里（`DATABASES_*`），探针从那儿取 ——
            // 路径字面量只留一处，`ENGINE_ROUTES` 与这里的探针不会是两份真相。
            Self::DatabasesList => crate::dead_paths::DATABASES_LIST,
            Self::DatabasesCreate => crate::dead_paths::DATABASES_CREATE,
            Self::DatabasesRename => crate::dead_paths::DATABASES_RENAME,
            Self::DatabasesDelete => crate::dead_paths::DATABASES_DELETE,
        }
    }

    /// 这一页的中文名。settings 页的链路行（① Feature::X → ② probe …）仍在生产里读它。
    /// （历史上资源页「类别词表」也用过它当标题，那页删了，但 settings 页还在用。）
    pub fn label(self) -> &'static str {
        match self {
            Self::Sessions => "会话",
            Self::Presets => "预设",
            Self::Archive => "归档",
            Self::Combos => "组合",
            Self::Triggers => "触发器",
            Self::Skills => "技能",
            Self::Prompts => "提示词",
            Self::Selection => "选择",
            Self::Device => "设备",
            Self::Stats => "数据监控",
            Self::Ext => "扩展",
            Self::Elements => "元素库",
            Self::Attachments => "附件",
            Self::Signals => "信号",
            Self::Approvals => "审批",
            Self::Steer => "插话",
            Self::FollowUp => "追问排队",
            Self::Reset => "重置上下文",
            Self::Handoff => "交接",
            Self::Compaction => "上下文压缩",
            Self::NestedTools => "嵌套工具",
            Self::BackgroundTasks => "后台任务",
            Self::ContextExclusions => "上下文排除",
            Self::DatabasesList => "列库",
            Self::DatabasesCreate => "建库",
            Self::DatabasesRename => "改名",
            Self::DatabasesDelete => "删库",
        }
    }

    /// 这个功能面在引擎清单里**曾经 / 也可能**叫的名字。
    ///
    /// 只给改名窗口期用：桌面端与引擎是两条发布线，升级先后不该让入口整块灰掉。
    /// 不往里塞「同义词」—— 引擎报的名字只有一份真相，这里记的是历史名。
    pub fn module_aliases(self) -> &'static [&'static str] {
        match self {
            // 引擎改名窗口期：`skills` → `Skill`（端点 `/v1/skills*` 不变）；
            // 老内核还报 `skills` 时不能把技能页灰掉。
            Self::Skills => &["skills"],
            // 引擎 0.1.35 之前（`Nous_Extend` 之前）报的是 `ext`。
            // 注意**别**把同 vendor 的 `Extend-Probe` / `Extend-SDK` 加进来：那两件是
            // 依赖层的库（`capability = extend-probe` / `extend-sdk`），不声明一条
            // `/v1/extensions*`。把库认成「扩展」会让 gate 拿着 Extend 的状态去替它
            // 回答「能不能用」—— 一句凭空的可用性。
            Self::Ext => &["ext"],
            // 引擎 0.1.40 之前（`Trigger_Core` 之前）报的是 `triggers`；
            // 更早的 Desk 只登记过短名 `core`，一并留着当历史名。
            Self::Triggers => &["triggers", "core"],
            // 引擎 2026-11-27 把元素库模块全名 `elements` → `Element_Core`（规则 12）。
            // 老内核仍报 `elements`，不能把元素库整页灰掉。
            Self::Elements => &["elements"],
            _ => &[],
        }
    }

    /// Desk 登记的**短名**（小写）。引擎 #99（2026-12-04）把四个模块的首字母大写
    /// （`Sessions` / `Presets` / `Combos` / `Prompts`），`flatten()` 只降小写、滤标点，
    /// 两边归一后是同一个词 —— 所以这里**不用跟着改**，登记名仍是短名。
    pub fn module_name(self) -> &'static str {
        match self {
            Self::Sessions => "sessions",
            Self::Presets => "presets",
            Self::Archive => "archive",
            Self::Combos => "combos",
            // 2026-11-27 引擎全名（`crates/Trigger/Core`）。以前登记的是短名 `core`。
            Self::Triggers => "Trigger_Core",
            Self::Skills => "skill",
            Self::Prompts => "prompts",
            Self::Selection => "selection",
            Self::Device => "device",
            Self::Stats => "data-manager",
            Self::Ext => "extend",
            // 2026-11-27 引擎全名（`crates/Element/Core`）。以前登记的是 `elements`。
            // 同一个插件家族里 `Models`（`crates/Element/Models`，`/v1/models/elements`）
            // 不是这一页 —— 它是编目，不是元素库本体。
            Self::Elements => "Element_Core",
            // 附件没有独立模块：内核 #123 把端点注册在 `Sessions` 行。
            // 这里写宿主模块名，只为注释/诊断对齐清单；`module_feature()` 只扫
            // `Feature::ALL`（附件不在里面），所以不会把 `Sessions` 抢掉。
            Self::Attachments => "Sessions",
            // `#79`：这些项的声明住在 `capabilities.agent` 里，宿主模块都是 `Sessions`。
            // 现在共十项（#79 的九项 + Desk-A6R1 #93 的上下文排除）。
            // 写它只为注释/诊断对齐清单（`module_feature()` 只扫 `Feature::ALL`，
            // 它们不在里面，所以不会把 `Sessions` 抢掉）。
            Self::Signals
            | Self::Approvals
            | Self::Steer
            | Self::FollowUp
            | Self::Reset
            | Self::Handoff
            | Self::Compaction
            | Self::NestedTools
            | Self::BackgroundTasks
            | Self::ContextExclusions => "Sessions",
            // `#107`：四门共用引擎模块 `Data_Databases`（Nous#174 定的 `MODULE`）。
            // 四门同一个名字是**对的** —— 它们是同一张清单的四个动作，不是四个模块。
            // 只有 [`Feature::DatabasesList`] 是「这一模块的代表」（见 `module_feature`）。
            Self::DatabasesList
            | Self::DatabasesCreate
            | Self::DatabasesRename
            | Self::DatabasesDelete => "Data_Databases",
        }
    }

    /// `#79` + `#93`：声明在 `capabilities.agent.features` 里的十项。
    ///
    /// **与 [`Feature::ALL`] 分开**：`ALL` 是页面级（模块门），这是能力级（`agent` 块）。
    /// 新增一项时必须同时进这里 —— 否则 `agent_gate` 的 match 会先红（穷尽性检查）。
    pub const AGENT: &'static [Feature] = &[
        Self::Signals, Self::Approvals, Self::Steer, Self::FollowUp,
        Self::Reset, Self::Handoff, Self::Compaction, Self::NestedTools,
        Self::BackgroundTasks, Self::ContextExclusions,
    ];

    /// 这一项是不是 agent 面（`agent.features` 声明的那十项）。
    pub fn is_agent(self) -> bool {
        Self::AGENT.contains(&self)
    }

    /// `#107`：库清单的**四个动作**（列 / 建 / 改名 / 删）。顺序 = 引擎 `databases`
    /// 的键序 = 将来库入口 UI（#104）的行序 —— 别再在 UI 里硬编码四行。
    ///
    /// 它们**不在** [`Feature::ALL`] 里：四门共用一个引擎模块（理由见各变体的注释）。
    /// 新增一门时必须同时进这里 —— 否则 `databases_gate` 的 match 会先红。
    pub const DATABASES: &'static [Feature] = &[
        Self::DatabasesList,
        Self::DatabasesCreate,
        Self::DatabasesRename,
        Self::DatabasesDelete,
    ];

    /// 这一项是不是库清单的四门之一（`capabilities.databases`）。
    pub fn is_databases(self) -> bool {
        Self::DATABASES.contains(&self)
    }

    /// 按「引擎模块 ↔ 桌面面」**一对一**的那张表（`module_feature` 只扫它）。
    ///
    /// 例外 [`Feature::Attachments`]（没有模块）与 [`Feature::DATABASES`] 四门
    /// （**四个动作共用一个** `Data_Databases` 模块）：都不是一模块一面，所以不在表内。
    pub const ALL: &'static [Feature] = &[
        Self::Sessions, Self::Presets, Self::Archive,
        Self::Combos, Self::Triggers, Self::Skills, Self::Prompts,
        Self::Selection, Self::Device, Self::Stats, Self::Ext, Self::Elements,
    ];
}

/// 判定结果。`Unknown` = 清单里没有这个功能 → **不可用**，不做降级猜测。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate<'a> {
    Enabled,
    Disabled { code: ReasonCode, reason: &'a Reason },
    /// `#107`：能力位（`capabilities.databases.<动作>.reason`）的理由是**裸字符串**，
    /// 不在模块 `reason` 里 —— 借用不到 `&Reason`，所以单独带一份原文。
    /// 消费口与 [`Gate::Disabled`] 完全一样（`disabled_text(code, &message)`）。
    DisabledText { code: ReasonCode, message: String },
    Unknown,
}

/// 灰入口的理由：`capabilities.reason.message` **原文**逐字显示，按 code 只加前缀。
/// `Desk#13` 判据 3 钉死这条：自写文案顶掉服务端原文 = 说谎；真机 `curl /v1/capabilities`
/// 对不上号就没法排查。文案只显示、不解析 —— 改文案不许改行为。
pub fn disabled_text(code: ReasonCode, message: &str) -> String {
    let hint = match code {
        ReasonCode::NotImplemented => "（服务端未提供）",
        ReasonCode::DisabledByManifest => "（发行版未启用）",
        ReasonCode::Frozen => "（已冻结）",
        ReasonCode::NeedsCredentials => "（去设置里配置凭证）",
        ReasonCode::Unknown => "（服务端未声明）",
    };
    format!("{message}{hint}")
}

/// 把 `:id` 形态的路由模板归一成 `{id}` 形态，两处映射表共用一份。
/// 只认 `:name` 这一种写法；已经是 `{name}` 的原样返回。
pub fn normalize_path(path: &str) -> String {
    path.trim_start_matches('/')
        .split('/')
        .map(|seg| {
            if seg.starts_with(':') && seg.len() > 1 {
                format!("{{{}}}", &seg[1..])
            } else {
                seg.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// 「关于 → 插件」列表行标题：**只有英文模块名**。不查 Feature、不翻译 —— 引擎报什么名字就显示什么，
/// 新插件自动出现，客户端不用改。中文名只活在各模块自己的 README 里；`Feature::label()`
/// 是 Desk 自己的页面名，不是插件名，两者不能混用。
pub fn plugin_title(module_name: &str) -> &str {
    module_name
}

/// 插件行 / 详情页第二行的供应商文案（方案 C 胶囊里的字）。原样透传引擎给的 `vendor`，
/// 不查 Feature、不翻译；老引擎没有 vendor（None）或空串时给「—」，行高不跳。
pub fn vendor_label(vendor: Option<&str>) -> &str {
    match vendor {
        Some(vendor) if !vendor.is_empty() => vendor,
        _ => "—",
    }
}

/// 插件行 / 详情页里「启用 / 未启用」那句文案。口径只有这一份：`Module::enabled`
/// 是引擎自报的运行时状态，客户端不另算、不加开关、不轮询；UI 只把它当作
/// `状态` 后面的那个值贴上去。
pub fn module_state_label(enabled: bool) -> &'static str {
    if enabled {
        "启用"
    } else {
        "未启用"
    }
}

/// 模块名比对用的一把尺：只留字母数字、降小写。`Nous_Device` / `nous_device` /
/// `nous-device` 归一后是同一个词；中文、空格、标点一律不算数（模块名本来就不许有）。
fn flatten(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Desk 登记的**页面级**功能面（一模块一面）。`module_feature` 先扫这一份；
/// 新增页面必须同时进来，否则插件页会把它标成「未登记」，能力门也会一律 `Unknown`。
///
/// `#107`：库清单四门（[`Feature::DATABASES`]）不在这里 —— 它们共用一个引擎模块，
/// 由 `module_feature` 的第二轮单独解析（只解出第一门当模块代表）。
pub const REGISTERED: &[Feature] = Feature::ALL;

/// 引擎报的模块名与客户端登记的 `Feature` 的**全名**是不是同一个（含别名）。
/// 归一化只看字母数字（`Element_Core` / `element-core` / `elementcore` 同一把尺）。
fn full_matches(reported: &str, feature: Feature) -> bool {
    let reported_full = flatten(reported);
    std::iter::once(feature.module_name())
        .chain(feature.module_aliases().iter().copied())
        .any(|name| reported_full == flatten(name))
}

/// 只比**尾段**（`_` 之后那段）：规则 12 之后引擎报全名（`Nous_Device`），
/// 而 Desk 登记的是短名（`device`）—— 供应商前缀可省。
fn tail_matches(reported: &str, feature: Feature) -> bool {
    let Some(tail) = reported.rsplit('_').next().map(flatten) else {
        return false;
    };
    std::iter::once(feature.module_name())
        .chain(feature.module_aliases().iter().copied())
        .any(|name| tail == flatten(name))
}

/// 引擎报的模块名与客户端登记的 `Feature` 是不是同一个。
///
/// 答案是**全局唯一**的：一个引擎模块名只可能属于一个 Feature，而且与谁在清单里
/// 先出现无关 —— 所以这里直接问 [`module_feature`]，不自己再比一次。
pub fn module_matches(reported: &str, feature: Feature) -> bool {
    module_feature(reported) == Some(feature)
}

/// 从引擎模块名找客户端登记的 `Feature`。`env` 这类引擎侧模块
/// 没有 Desk 入口 → `None`，插件页照实列出并标「未登记」。
///
/// 两轮：**先全名、再尾段**。顺序不能反 —— `Element_Core` 的尾段也是 `core`，
/// 先按尾段扫会把元素库认成触发器（2026-11-27 改名当天就是这样：元素库那颗图标
/// 判成 `Unknown`，点了没反应）。尾段只在**唯一**时认可：两个功能都抢一段就认不出，
/// 宁可未登记也不猜。
pub fn module_feature(name: &str) -> Option<Feature> {
    if let Some(feature) = REGISTERED.iter().copied().find(|f| full_matches(name, *f)) {
        return Some(feature);
    }
    // `#107`：库清单四个动作共用一个引擎模块 `Data_Databases`。它们不在 `REGISTERED`
    // （`ALL` 是一模块一面的表），所以这里单独再扫一遍 —— 返回**第一门**
    // （[`Feature::DatabasesList`]）当这个模块的代表：`module_of` 只需找得到模块，
    // 逐门的差别由 [`databases_gate`] 从能力位读。
    if let Some(feature) = Feature::DATABASES.iter().copied().find(|f| full_matches(name, *f)) {
        return Some(feature);
    }
    let mut hits = REGISTERED.iter().copied().filter(|f| tail_matches(name, *f));
    let first = hits.next()?;
    hits.next().is_none().then_some(first)
}

/// `Module::endpoints` 里一条形如 `"GET /v1/sessions"` 的字符串拆成 (method, path)。
/// 只做纯字符串切分：多空格归一，缺 method / 缺 path / 粘连都按「拆不出」返回 `None`
/// （界面原样显示这条端点，不猜）。
pub fn split_endpoint(endpoint: &str) -> Option<(&str, &str)> {
    let mut parts = endpoint.split_whitespace();
    let method = parts.next()?;
    let path = parts.next()?;
    if parts.next().is_some() || !path.starts_with('/') {
        return None;
    }
    Some((method, path))
}

/// 端点级灰理由的**唯一纯函数通道**：模块门 + endpoints 声明，
/// 理由只取 `capabilities.reason.message` 原文（模块没给 reason 时按统一文案）。
/// UI 只消费这一句，不许在 resources/triggers/app 里自编理由或再判一次。
pub fn endpoint_disabled_reason(caps: &Capabilities, method: &str, path: &str) -> Option<String> {
    let feature = feature_for_path(method, path);
    match gate_for_path(caps, method, path) {
        Gate::Enabled if endpoint_enabled(caps, method, path) => None,
        Gate::Disabled { code, reason } => Some(disabled_text(code, &reason.message)),
        // `#107`：库清单四门的能力位理由不在模块 `reason` 里（裸字符串）。
        Gate::DisabledText { code, message } => Some(disabled_text(code, &message)),
        Gate::Enabled => Some(disabled_text(
            ReasonCode::NotImplemented,
            "服务端没有声明这个端点（旧版本不支持）",
        )),
        // `#107`：旧引擎没有 `databases` 位时，库清单四门要说「引擎版本不支持多库」
        // （逐字），不是含糊的「服务端未声明」—— 能力位缺失是**确定**的结论。
        Gate::Unknown => match feature {
            Some(feature) if feature.is_databases() => databases_disabled_reason(Some(caps), feature),
            _ => Some(disabled_text(ReasonCode::Unknown, "服务端未声明这个功能")),
        },
    }
}

/// 清单里属于**这一个**功能面的模块。
///
/// 不能用 `module_matches()` 直接 `find`：那是逐模块的局部判断，`Element_Core` 与
/// `Trigger_Core` 的尾段都叫 `core`，谁先出现就归谁（真发生过：元素库与触发器互相
/// 偷对方的 enabled / reason）。这里改成问「这个模块解析到哪个 Feature」，
/// 与插件页、`module_feature()` 同一把尺。
pub fn module_of(caps: &Capabilities, feature: Feature) -> Option<&Module> {
    caps.modules
        .iter()
        .find(|m| module_feature(&m.name) == Some(feature))
}

/// 唯一的模块门判定：**只看模块声明**（`modules[].enabled` / `reason`）。
///
/// 这是 [`gate`] 的前一半：能力位（`capabilities.agent` / `capabilities.databases`）
/// 是后一半，由 `agent_gate` / [`databases_gate`] 叠在上面。UI 里不许再写第二处
/// `if module_enabled(...)`，也不许绕开 `gate()` / `gate_feature()` 直接调这一层。
pub fn module_gate<'a>(caps: &'a Capabilities, feature: Feature) -> Gate<'a> {
    match module_of(caps, feature) {
        Some(Module { enabled: true, .. }) => Gate::Enabled,
        Some(Module {
            enabled: false,
            reason: Some(reason),
            ..
        }) => Gate::Disabled {
            code: reason.code,
            reason,
        },
        Some(Module {
            enabled: false,
            reason: None,
            ..
        }) => Gate::Unknown,
        None => Gate::Unknown,
    }
}

/// 唯一的判定处。UI 里不许再写第二处 `if module_enabled(...)`。
///
/// 页面级 = 模块门（[`module_gate`]）；库清单四门 = 模块门 + 能力位门
/// （[`databases_gate`]，`#107`）。agent 面走 `gate_feature` 的 agent 分派。
pub fn gate<'a>(caps: &'a Capabilities, feature: Feature) -> Gate<'a> {
    if feature.is_databases() {
        databases_gate(caps, feature)
    } else {
        module_gate(caps, feature)
    }
}

/// `#79`：agent 面十项（含 #93 的 `ContextExclusions`）的判定。
/// **只读 `capabilities.agent`，不靠 404 猜。**
///
/// 三条规矩（`#79` 判据 3 + AGENTS「能力判定只有一处」）：
///
/// 1. **没有 `agent` 块 = 全部不可用**（老引擎）。不许把「没声明」猜成「大概能用」——
///    那正是「按钮亮着、点下去 404」的老毛病。
/// 2. **理由是引擎给的**：`agent` 块没声明某一项时，理由从**宿主模块**（`Sessions`）的
///    `reason.message` 取；模块开着但能力没声明 → 统一那句「服务端未声明这个功能」。
///    客户端**不编**「这个功能还没做」之类的话 —— 那是替引擎回答它没回答的问题。
/// 3. **灰态同时拦点击与键盘 Action**：判定函数只有这一份，UI 两处都调它
///    （`feature_enabled` 与 `disabled_reason` 是同一个结论的两种消费方式）。
pub fn agent_gate(caps: &Capabilities, feature: Feature) -> Gate<'_> {
    debug_assert!(feature.is_agent(), "{feature:?} 不是 agent 面，别走这条门");
    // 模块门先过：`Sessions` 关着的时候，agent 能力一项都不该亮（它的端点全在 Sessions 行）。
    let module = gate(caps, Feature::Sessions);
    if !matches!(module, Gate::Enabled) {
        return module;
    }
    let Some(agent) = caps.agent() else {
        // 老引擎：没有 `agent` 块。理由走「服务端未声明」那条统一通道。
        return Gate::Unknown;
    };
    let declared = match feature {
        Feature::Signals => agent.features.signals,
        Feature::Approvals => agent.features.approvals,
        Feature::Steer => agent.features.steer,
        Feature::FollowUp => agent.features.follow_up,
        Feature::Reset => agent.features.reset,
        Feature::Handoff => agent.features.handoff,
        // 压缩是对象：**至少有一件可用**才算这一项可用（configure / manual / auto）。
        // 拿对象当 truthy 会把 `{configure:false, manual:false, auto:false}` 判成能用。
        Feature::Compaction => {
            let compaction = agent.compaction();
            Some(compaction.configure || compaction.manual || compaction.auto)
        }
        // 嵌套工具：快照里有就算「看得见」（事件那一半单独判，UI 要分开显示）。
        Feature::NestedTools => Some(agent.nested_tools().snapshot),
        // 后台任务：看得见 / 投得进 / 停得掉，三件里有一件能用就算这一项可用。
        Feature::BackgroundTasks => {
            let tasks = agent.background_tasks();
            Some(tasks.observe || tasks.signal || tasks.abort)
        }
        // Desk-A6R1（#93）：上下文条目级排除。**必须在这里出现** ——
        // 下面的 `other =>` catch-all 让「漏了这一格」编译期看不出来，
        // 只会在运行期静默判 `Unknown`（入口永远灰、查不出为什么）。
        // 判据：`context_exclusions_gate_follows_the_declaration`。
        Feature::ContextExclusions => agent.features.context_exclusions,
        other => {
            debug_assert!(false, "{other:?} 不是 agent 面");
            None
        }
    };
    match declared {
        Some(true) => Gate::Enabled,
        // 声明了 `false`：引擎说「现在不行」。理由仍取模块的（模块开着 → `Unknown` 那句）。
        Some(false) | None => Gate::Unknown,
    }
}

/// `#107`（多库 Nous#177）：库清单四门的判定，**两半**。
///
/// 1. **模块门**：引擎有没有 `Data_Databases`、当下开没开 —— 端点全挂在这个模块行上，
///    模块不在 / 关着时谈「能不能建库」是句空话。这一半与 agent 面同一套（`module_gate`）。
/// 2. **能力位门**：`capabilities.databases.<lie/create/rename/delete>`（`{"enabled": bool,
///    "reason": string?}`）。模块开着不等于这个动作能做 —— list 能而 delete 不能是常态。
///
/// 四条铁律（`#107` 票面 + AGENTS「能力判定只有一处」）：
/// - **不从 404 猜**：旧引擎没有 `databases` 键 = 能力位缺失 → `Gate::Unknown`，
///   四门全灰，理由逐字「引擎版本不支持多库」（`DATABASES_UNSUPPORTED`）；
/// - 逐门读自己的 `enabled` / `reason`（不拿 list 的结论顶替 delete 的）；
/// - 缺省即否：块里没写的动作 = 不可用，不猜；
/// - 灰了 = 不挂点击 + 键盘 Action 也拦：UI 两处都调 `feature_enabled` / `disabled_reason`
///   （它们是同一个结论的两种消费方式）。
pub fn databases_gate(caps: &Capabilities, feature: Feature) -> Gate<'_> {
    debug_assert!(feature.is_databases(), "{feature:?} 不是库清单的四门之一");
    // 模块门先过。四门共用一个模块名，代表项固定取 `DatabasesList`
    // （`module_feature` 对 `Data_Databases` 只解得出这一门）。
    let module = module_gate(caps, Feature::DatabasesList);
    if !matches!(module, Gate::Enabled) {
        return module;
    }
    let Some(databases) = caps.databases() else {
        // 旧引擎：整个 `databases` 键都没有 → 能力位缺失。
        return Gate::Unknown;
    };
    let gate = match feature {
        Feature::DatabasesList => &databases.list,
        Feature::DatabasesCreate => &databases.create,
        Feature::DatabasesRename => &databases.rename,
        Feature::DatabasesDelete => &databases.delete,
        other => {
            // 穷尽之外的变体只可能是拼错：编译期看不出来，但别静默当成开着。
            debug_assert!(false, "{other:?} 不是库清单的四门之一");
            return Gate::Unknown;
        }
    };
    match (gate.enabled, gate.reason.as_deref()) {
        (true, _) => Gate::Enabled,
        // 引擎关着这门并给了一句原因：原文透传，按 `not_implemented` 加前缀。
        (false, Some(message)) => Gate::DisabledText {
            code: ReasonCode::NotImplemented,
            message: message.to_string(),
        },
        // 关着却没说为何 → 不编话，走统一通道。
        (false, None) => Gate::Unknown,
    }
}

/// `#107`：库清单四门**能不能用**（鼠标点击挂不挂 / 键盘 Action 走不走）。
///
/// 纯函数版：`Desktop::feature_enabled` 也是同一个结论，这个给没有 `Desktop` 的
/// 调用方（诊断 / 测试）用。判定仍在 [`databases_gate`] 一处。
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "纯函数版判定：生产 UI 走 Desktop::feature_enabled")
)]
pub fn databases_enabled(caps: &Capabilities, feature: Feature) -> bool {
    matches!(databases_gate(caps, feature), Gate::Enabled)
}

/// `#107`：旧引擎（`capabilities.databases` 整个键都没有）时四门的理由，**逐字**这一句。
///
/// 为什么客户端能自己说这句话：引擎根本没声明这个功能面 — 这不是「猜它的状态」，
/// 而是「它没有回答」的确定结论。拿 `/v1/databases` 的 404 反推才是猜（禁止）。
pub const DATABASES_UNSUPPORTED: &str = "引擎版本不支持多库";

/// `#107`：库清单四门**灰掉的理由**（一个出口）。
///
/// 三档各说各的（跟「转附件」同一个口径）：
/// - 还没连上（`caps` 没拉回来）—— 不替引擎回答「有没有」；
/// - 没有 `databases` 键 —— 逐字 `DATABASES_UNSUPPORTED`；
/// - 有键但这一门关着 — 引擎 `reason` 原文（`disabled_text` 只按 code 加前缀）。
pub fn databases_disabled_reason(
    caps: Option<&Capabilities>,
    feature: Feature,
) -> Option<String> {
    debug_assert!(feature.is_databases(), "{feature:?} 不是库清单的四门之一");
    let Some(caps) = caps else {
        return Some("多库：还没连上引擎（能力表还没拉回来）".to_string());
    };
    match databases_gate(caps, feature) {
        Gate::Enabled => None,
        Gate::Disabled { code, reason } => Some(disabled_text(code, &reason.message)),
        Gate::DisabledText { code, message } => Some(disabled_text(code, &message)),
        // 分两档：能力位缺失（旧引擎，确定的不支持）vs 其他「引擎没说话」。
        Gate::Unknown if caps.databases().is_none() => Some(DATABASES_UNSUPPORTED.to_string()),
        Gate::Unknown => Some(disabled_text(ReasonCode::Unknown, "服务端未声明这个功能")),
    }
}

/// `#107` → `#104`：库入口的**一行**（灰态 API 的消费形状）。
///
/// UI 只需要这两件东西：`available`（挂不挂点击 / 键盘 Action 早不早退）和
/// `reason`（那行灰字）。两个值由 [`databases_disabled_reason`] 一次算出 ——
/// `available == reason.is_none()` 由构造保证，UI 不可能「亮着却给理由」。
#[cfg_attr(not(test), expect(dead_code, reason = "消费口等 #104 挂库入口 UI；本票只实现形状"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseEntry {
    pub feature: Feature,
    pub label: &'static str,
    pub available: bool,
    pub reason: Option<String>,
}

/// `#107` → `#104`：库清单的**四行**（列 / 建 / 改名 / 删），顺序 = 引擎键序 = UI 行序。
///
/// 这是「一处消费模式」的实现：库入口（#104）落地时只遍历这一份，逐行用
/// `available` 决定挂不挂点击、用 `reason` 画那行灰字；**不要**在 UI 里再写四行 if、
/// 也不要从 `/v1/databases*` 的 404 反推能不能用。
///
/// 判定仍然只在 [`databases_gate`] 一处 —— 这里只把它的结论翻成 UI 要的形状。
#[cfg_attr(not(test), expect(dead_code, reason = "消费口等 #104 挂库入口 UI；本票只实现形状"))]
pub fn database_entries(caps: Option<&Capabilities>) -> Vec<DatabaseEntry> {
    Feature::DATABASES
        .iter()
        .map(|feature| {
            // 结论和理由都从这一条通道取（旧引擎 / 未连上 / 某门关着三档各说各的）。
            let reason = databases_disabled_reason(caps, *feature);
            DatabaseEntry {
                feature: *feature,
                label: feature.label(),
                available: reason.is_none(),
                reason,
            }
        })
        .collect()
}

/// `#82`：agent 面某一项**灰掉的理由**（人话，逐字来自引擎）。
///
/// 和 [`endpoint_disabled_reason`] 同一个形状：判定仍然只在 [`agent_gate`] 一处，
/// 这里只把 `Gate` 翻成一句话（`Disabled` 走引擎 `reason.message` 原文，
/// `Unknown` 走统一那句「服务端未声明这个功能」）。**UI 不许自己再拼理由。**
/// 反过来（`Gate::Enabled`）回 `None`：能用就没有理由。
pub fn agent_gate_reason(caps: &Capabilities, feature: Feature) -> Option<String> {
    match agent_gate(caps, feature) {
        Gate::Enabled => None,
        Gate::Disabled { code, reason } => Some(disabled_text(code, &reason.message)),
        Gate::DisabledText { code, message } => Some(disabled_text(code, &message)),
        Gate::Unknown => Some(disabled_text(
            ReasonCode::Unknown,
            "服务端未声明这个功能",
        )),
    }
}

/// Desk-A5（#84）：**显式停止后台任务**单独判 —— `backgroundTasks.abort` 这一件。
///
/// 普通 Stop 是会话级 abort（范围由引擎回答，Desk 不遍历父子任务自己算级联）；
/// 显式后台停止是**另一个有明确对象的动作**，必须引擎单独声明才存在。
/// 三件（observe / signal / abort）是分开的值：observe / signal 亮着**不代表**
/// abort 亮着（`Feature::BackgroundTasks` 的整项门是「有一件能用」，拿它当
/// truthy 会把「看得见但停不掉」说成能停）。
///
/// 今天部署引擎 `abort: false` —— 查询存在是为了引擎翻成 true 时 Desk 不需要
/// 再动判定层；UI 入口 = 范围摘要行 / 台账里那组「后台常驻」灰行 + 判据
/// （demo/desk-a5-stop 方案 11 定案后消费）。
pub fn background_tasks_abort_enabled(caps: &Capabilities) -> bool {
    caps.agent()
        .is_some_and(|agent| agent.background_tasks().abort)
}

/// Desk-A7（#86）：手动压缩入口单独判 `compaction.manual`。
///
/// 三件（configure / manual / auto）是分开的值：配置层可用**不代表**跑得动一次
/// 手动压缩（今天部署引擎就是这个形状：`configure: true, manual: false` ——
/// 端点归插件模块，Nous main 还没挂路由）。手动入口灰着等引擎声明，不靠
/// 「配置能写」猜「压缩能发起」。
pub fn compaction_manual_enabled(caps: &Capabilities) -> bool {
    // 模块门先过（AGENTS：Sessions 关着时 agent 面一件都不亮）。
    if !matches!(gate(caps, Feature::Sessions), Gate::Enabled) {
        return false;
    }
    caps.agent().is_some_and(|agent| agent.compaction().manual)
}

/// Desk-A7（#86）：手动压缩入口为什么灰 —— 判定在
/// [`compaction_manual_enabled`]，**文案也只在这里**（AGENTS：理由另一处给）。
///
/// 三种来源分清楚：
/// - `Sessions` 关着 / 没有 `agent` 块 / `compaction` 三件全没声明 → 走统一通道；
/// - 引擎声明了 configure / auto 但没声明 manual → 点名 `manual`（今天部署引擎就
///   是这个形状：`configure: true, manual: false`，端点归插件模块）。
pub fn compaction_manual_reason(caps: &Capabilities) -> Option<String> {
    if compaction_manual_enabled(caps) {
        return None;
    }
    match agent_gate(caps, Feature::Compaction) {
        Gate::Enabled => Some(disabled_text(
            ReasonCode::NotImplemented,
            "引擎未声明手动压缩（features.compaction.manual = false）；端点归插件模块",
        )),
        _ => agent_gate_reason(caps, Feature::Compaction),
    }
}

/// Desk-A7（#86）：会话级压缩设置为什么写不进去（能力门 == 端点声明）。
///
/// 全局设置没有端点这件事**不在这里**：那是「本来就没有」的事实，浮层照
/// demo 写一行「全局设置无端点 · 只改会话值」，不需要一个灰理由。
pub fn compaction_configure_reason(caps: &Capabilities) -> Option<String> {
    if compaction_configure_enabled(caps) {
        return None;
    }
    agent_gate_reason(caps, Feature::Compaction)
}

/// Desk-A7（#86）：压缩**设置页**单独判 `compaction.configure`。
///
/// 会话那一半（`POST /v1/sessions/:id/config` 的 `compaction` 键）今天已通；
/// **全局那一半没有端点**（真引擎 `/v1/_routes` 复核过，只有 `:id/config` 一条），
/// 全局区块按「无全局设置端点」灰掉，不假装已保存。
pub fn compaction_configure_enabled(caps: &Capabilities) -> bool {
    if !matches!(gate(caps, Feature::Sessions), Gate::Enabled) {
        return false;
    }
    caps.agent().is_some_and(|agent| agent.compaction().configure)
}

/// Desk-A7（#86）：自动压缩（阈值 / 后台 / 溢出三触发器）单独判 `compaction.auto`。
///
/// Desk 只**观察**引擎触发的压缩（快照 `live.compactions`），从不自己算阈值、
/// 也不替引擎发起；这一件决定「观察得到」这件事说不说得出口。
pub fn compaction_auto_enabled(caps: &Capabilities) -> bool {
    if !matches!(gate(caps, Feature::Sessions), Gate::Enabled) {
        return false;
    }
    caps.agent().is_some_and(|agent| agent.compaction().auto)
}

/// **判定分派的唯一一处**：agent 面走 [`agent_gate`]（读 `capabilities.agent`），
/// 其余走 [`gate`]（模块门；库清单四门再叠能力位门，见 [`databases_gate`]）。
///
/// 为什么必须有这一处：`gate_for_path` / `dead_path_disabled_reason` / `endpoint_enabled`
/// 都是按**路径**判的，而 `v1/tasks/{id}/signal` 归 `Feature::Signals` —— 那条能力的
/// 声明不在模块 `enabled` 里。少了这次分派，`gate(caps, Signals)` 会去模块表里找一个
/// 名叫 `Signals` 的模块（没有）→ 永远 `Gate::Unknown`，于是「引擎明明声明了 signals，
/// 入口还是灰的」。（评审 2026-12-03 抓到的：分派写在 `Desktop::feature_gate` 里，
/// 按路径那条却没有。）
///
/// `#107`：库清单四门的库维度路径（`/v1/databases` 本体、`…/{db}`）归到这里后，
/// `gate()` 自己再分派到 [`databases_gate`]（两半门），所以按路径判的入口与
/// 直接向 `Feature` 判的入口拿到同一个结论。
pub fn gate_feature(caps: &Capabilities, feature: Feature) -> Gate<'_> {
    if feature.is_agent() {
        agent_gate(caps, feature)
    } else {
        gate(caps, feature)
    }
}

/// 把客户端发出的每条 `/v1/*` 路径映射到用户功能面。
///
/// Desk#14：路径**不再手写第二份**。`dead_paths.rs` 的 `ENGINE_ROUTES` +
/// `DEAD_PATHS` 是唯一的路径真相；这里只按前缀把每条路径归到一个 Feature。
/// 映射不到的路径 = `None` → `Gate::Unknown` = 不可用（不许「先发了看 404」）。
/// 两套模板写法都认：client.rs 用 `:id`，服务端 capabilities 用 `{id}`。
/// #17 的端点级灰理由与 #18 的 `Feature::label` 仍走原来的能力通道。
pub fn feature_for_path(method: &str, path: &str) -> Option<Feature> {
    let path = normalize_path(path);
    let segments: Vec<&str> = path.split('/').collect();
    // `#107` / Nous#177：库维度（scoped）路径先摘掉中间那两段，再按**原路径**归属。
    //
    // `v1/databases/<db>/sessions` 与 `v1/sessions` 是同一个功能面（Sessions）——
    // 它不是「库清单」那条面；把整段前缀当成 `Databases*` 会让库名的每个请求
    // 都去问「能不能建库」。`<db>` 可以是拼好的 id，也可以就是 `{db}` 模板。
    if segments.first() == Some(&"v1")
        && segments.get(1) == Some(&"databases")
        && segments.len() > 3
    {
        // `segments[0]`（`v1`）+ `segments[3..]`（原路径）。这样拼接的字符串
        // 不新造字面量（路径字面量只留在 `dead_paths.rs` 的台账里）。
        let unscoped = format!("{}/{}", segments[0], segments[3..].join("/"));
        return feature_for_path(method, &unscoped);
    }
    let path = path.as_str();
    // 先查唯一真相表：活路由与死路径账本都在其中登记过。
    //
    // 两边都按**模板**比（`same_route`）：调用方有时拿的是模板（`/v1/triggers/{code}/fires`），
    // 有时拿的是已经拼好的具体路径（`/v1/triggers/repo-watch/fires`，日志里、
    // 出错回放里就是这个形），两者都得归到同一个功能面 —— 否则同一件事两个答案。
    let known = crate::dead_paths::ENGINE_ROUTES
        .iter()
        .any(|(m, p)| *m == method && same_route(&normalize_path(p), path))
        || crate::dead_paths::DEAD_PATHS
            .iter()
            .any(|e| e.method == method && same_route(&normalize_path(e.path), path));
    if !known {
        return None;
    }
    // 仓级动作（`/v1/repos/{repo}/{op}`：归档 / 恢复 / 真删 / 变体）按**仓**归到
    // 对应的功能面。以前这里一律 `None`（Nous#75 等票期：写了就 404，宁可灰着）；
    // 现在这些端点在引擎里都在，再一律置灰就是把入口焊死。仓名不认识仍然 `None`。
    if let Some(rest) = path.strip_prefix("v1/repos/") {
        let repo = rest.split('/').next().unwrap_or("");
        return match repo {
            "skills" => Some(Feature::Skills),
            "prompts" => Some(Feature::Prompts),
            "extend" => Some(Feature::Ext),
            "presets" => Some(Feature::Presets),
            "elements" => Some(Feature::Elements),
            _ => None,
        };
    }
    // 功能归属：前缀判定。顺序从特殊到一般，archive 不落进 sessions。
    if path == "v1/archive" || path.starts_with("v1/archive/") {
        return Some(Feature::Archive);
    }
    if path.strip_prefix(concat!("v1/presets", "/")).is_some() {
        return Some(Feature::Presets);
    }
    // Desk#69：组合清单是触发器「引用」层的**反向数据源**（`GET /v1/combos/{section}` 按
    // `trigger` 投影出来）。这条路径归**触发器**功能面，不归 Combos：Combos 模块没声明 /
    // 关着的时候，触发器页的引用层不许因此整块灰掉 —— 它只是触发器页的一条只读投影
    // （拉不到就降级「引用信息引擎没给」，见 `trigger_refs.rs`）。
    //
    // Combos 页自己的门仍按**模块**判定（`feature_enabled` → `gate`），与这条路径归属无关。
    if path.starts_with("v1/combos") {
        return Some(Feature::Triggers);
    }
    if path.starts_with("v1/stats/") {
        return Some(Feature::Stats);
    }
    if path == "v1/skills" || path.starts_with("v1/skills/") {
        return Some(Feature::Skills);
    }
    if path == "v1/prompts" || path.starts_with("v1/prompts/") {
        return Some(Feature::Prompts);
    }
    if path == "v1/extensions" || path.starts_with("v1/extensions/") {
        return Some(Feature::Ext);
    }
    if path == "v1/elements" || path.starts_with("v1/elements/") {
        return Some(Feature::Elements);
    }
    if path.starts_with("v1/triggers") || path.starts_with("v1/trigger-projects") {
        return Some(Feature::Triggers);
    }
    // Desk#73：这条映射随 `ENGINE_ROUTES` 一起落活，优先于下面那句「其余归会话面」。
    if path == "v1/resources" || path.starts_with("v1/resources/") {
        return Some(Feature::Attachments);
    }
    // `#79`：signal 投递（审批 / park 唤醒）归**能力级**的 `Signals` 门，不归 `Sessions`
    // 模块门 —— 「Sessions 装着」不等于「signal 投得进」（`wire.md` §5 的原话）。
    if path == "v1/tasks" || path.starts_with("v1/tasks/") {
        return Some(Feature::Signals);
    }
    // Desk-A6R1（#93）：上下文条目级排除同样归**能力级**门
    // （`agent.features.contextExclusions`），不是 Sessions 模块门。这条必须放在下面
    // 那句「其余归会话面」之前 —— 否则按路径判的入口会拿 Sessions 的 enabled 替它回答，
    // 引擎声明翻 true 也点不亮。
    if path.starts_with("v1/sessions/") && path.ends_with("/context/exclusions") {
        return Some(Feature::ContextExclusions);
    }
    if path == "v1/selection" {
        return Some(Feature::Selection);
    }
    // 插件 README（`/v1/plugins/{name}/readme`）是设置页「关于」用的只读面：
    // 归到 Device 这一面，不单独开一个 Feature —— 它没有自己的入口，也不该多一道门。
    if path.starts_with("v1/plugins/") {
        return Some(Feature::Device);
    }
    if path == "v1/device"
        || path == "v1/models"
        || path == "v1/machines"
        || path == "v1/default"
        || path == "v1/fs/dirs"
        || path == "v1/capabilities"
        || path == "v1/_routes"
    {
        return Some(Feature::Device);
    }
    // `#107`：库清单**本体**（2 段 = `v1/databases`：列 / 建）与**单库面**
    // （3 段 = `v1/databases/<db>`：改名 / 删库）。这里必须按**方法**归属 ——
    // 同一条路径上 GET 与 POST 是两个能力（四门一一对应引擎 gate）。
    // 必须放在下面那句「其余归会话面」之前：不加这个分支，`v1/databases` 会被
    // 静默归到 `Sessions`（更长的 scoped 路径已在函数最上面摘掉 `<db>` 递归掉了）。
    if segments.first() == Some(&"v1") && segments.get(1) == Some(&"databases") {
        return match (segments.len(), method) {
            (2, "GET") => Some(Feature::DatabasesList),
            (2, "POST") => Some(Feature::DatabasesCreate),
            (3, "PATCH") => Some(Feature::DatabasesRename),
            (3, "DELETE") => Some(Feature::DatabasesDelete),
            _ => None,
        };
    }
    // 其余（sessions / unread / read / origins / search / sessions/*）归会话面。
    Some(Feature::Sessions)
}

/// Desk#14：把运行时 `GET /v1/_routes` 的回包与客户端活路径表比一比。
/// 返回 `(引擎条数, 漂移说明)`；回包为空 = 探针没抓到，不算「引擎零路由」，
/// 不阻塞 UI。死路径账本里的路径不要求引擎一定有（它们本来就是灰/等票）。
pub fn route_drift(
    client_paths: &[&str],
    engine_routes: &[(&str, &str)],
) -> (usize, Vec<String>) {
    if engine_routes.is_empty() {
        return (0, Vec::new());
    }
    // 引擎报的是路由**模板**（`/v1/repos/:repo/archive`），客户端打的是具体地址
    // （`/v1/repos/extend/archive`）。只比字符串相等，所有带路径参数的端点都会被报成
    // 「引擎没有」—— 一条每天都在喊的假警报，喊久了真漂移就没人看了。
    let engine: Vec<(&str, String)> = engine_routes
        .iter()
        .map(|(m, p)| (*m, normalize_path(p)))
        .collect();
    let known_dead: std::collections::BTreeSet<String> = crate::dead_paths::DEAD_PATHS
        .iter()
        .map(|e| format!("{} {}", e.method, normalize_path(e.path)))
        .collect();
    let missing: Vec<String> = client_paths
        .iter()
        .map(|p| p.to_string())
        .filter(|p| {
            let mut parts = p.splitn(2, ' ');
            let method = parts.next().unwrap_or_default();
            let path = parts.next().unwrap_or_default();
            let wanted = normalize_path(path);
            let key = format!("{method} {wanted}");
            let declared = engine
                .iter()
                .any(|(m, template)| *m == method && same_route(template, &wanted));
            !declared && !known_dead.contains(&key)
        })
        .collect();
    let engine_count = engine.len();
    let drift = if missing.is_empty() {
        Vec::new()
    } else {
        vec![format!("客户端认得但引擎没有：{}", missing.join(", "))]
    };
    (engine_count, drift)
}

impl crate::app::Desktop {
    /// UI 取判定的**唯一入口**。没有能力表时一律 `Unknown`（= 不可用）。
    ///
    /// `#79`：agent 面十项走 [`agent_gate`]（读 `capabilities.agent`），页面级走
    /// [`gate`]（读模块 `enabled`）。`#107`：库清单四门在 `gate()` 里再分派到
    /// [`databases_gate`]（模块门 + `capabilities.databases` 能力位门）。
    /// 三条分支都在这一处，UI 里不许再写第四处。
    pub(crate) fn feature_gate(&self, feature: Feature) -> Option<Gate<'_>> {
        self.caps.as_ref().map(|caps| gate_feature(caps, feature))
    }

    /// 给渲染层的一句话：可用 → `None`；不可用 → 按 `code` 分支的人话。
    /// UI 只拿这一句去灰入口 / 出 tooltip，不许自己再判 `code`。
    pub(crate) fn disabled_reason(&self, feature: Feature) -> Option<String> {
        // 「转附件」不是模块门（引擎侧那半是 `resources.upload`，客户端侧那半是一个
        // 常量）。结论和理由**仍然只从这一处出去**：不许再开第二个 UI 消费口
        // （AGENTS：「能力判定只有一处」）。
        if matches!(feature, Feature::Attachments) {
            return attachments_disabled_reason(self.caps.as_ref());
        }
        // `#107`：库清单四门的理由要分「能力位缺失 / 这一门关着」两档，
        // 所以走自己的那句话函数（判定仍是 `databases_gate` 一处）。
        if feature.is_databases() {
            return databases_disabled_reason(self.caps.as_ref(), feature);
        }
        match self.feature_gate(feature) {
            Some(Gate::Enabled) => None,
            Some(Gate::Disabled { code, reason }) => Some(disabled_text(code, &reason.message)),
            Some(Gate::DisabledText { code, message }) => Some(disabled_text(code, &message)),
            Some(Gate::Unknown) | None => Some(disabled_text(
                ReasonCode::Unknown,
                "服务端未声明这个功能",
            )),
        }
    }

    /// 端点级灰理由：`gate_for_path` 只认模块，端点没在 capabilities 声明时也要给
    /// 同一条 `disabled_text` 通道的人话。UI 只消费这一句，不许自己 match gate / 编理由。
    /// （Desk#17：`device` 模块 enabled 但老引擎没有 `PUT /v1/default`。）
    pub(crate) fn endpoint_disabled_reason(&self, method: &str, path: &str) -> Option<String> {
        let Some(caps) = self.caps.as_ref() else {
            return Some(disabled_text(ReasonCode::Unknown, "服务端未声明这个功能"));
        };
        endpoint_disabled_reason(caps, method, path)
    }

    /// 需要凭证的入口除了灰掉，还要给一个能跳到设置的按钮。
    pub(crate) fn disabled_code(&self, feature: Feature) -> Option<ReasonCode> {
        match self.feature_gate(feature) {
            Some(Gate::Disabled { code, .. }) => Some(code),
            _ => None,
        }
    }

    pub(crate) fn feature_enabled(&self, feature: Feature) -> bool {
        // **按模块判**，不绕 `feature_for_path`：路径归属是「这条请求算谁的功能面」
        // （Desk#69 把 `v1/combos` 归给触发器，因为它是引用层的反向数据源），而入口能不能用
        // 是「这个模块在不在、开着没」。两件事不能互相顶替 —— 否则组合页会跟着触发器模块亮 / 灰。
        //
        // `#79`：agent 面走 `agent_gate`（`capabilities.agent`），页面级走模块门。
        // `#107`：库清单四门走 `databases_gate`（模块门 + 能力位门）。
        // 三条都从 `feature_gate` 出去 —— 键盘 Action 与鼠标点击拿的是同一个结论。
        matches!(self.feature_gate(feature), Some(Gate::Enabled))
    }

    /// 演示角标只认一个判定（[`is_demo_mode`]），device 在场时以它为准。
    pub(crate) fn demo_mode(&self) -> bool {
        is_demo_mode(self.caps.as_ref(), self.device.as_ref())
    }

    /// 合同主版本不匹配时出横幅，不猜。
    pub(crate) fn contract_mismatch(&self) -> bool {
        self.caps
            .as_ref()
            .is_some_and(|c| contract_mismatch(c, CLIENT_CONTRACT))
    }

    /// 引擎自报的合同主版本（横幅上要显示的那个数）。没连上 → `None`。
    pub(crate) fn engine_contract(&self) -> Option<u32> {
        self.caps.as_ref().map(|c| c.contract)
    }
}

/// 灰路径的理由通道：路径归属的模块 `reason.message` **原文**，取自 capabilities。
/// 不再在 `app.rs` 里 match path —— 路径 → Feature → gate 全在这一处。
pub fn dead_path_disabled_reason(caps: Option<&Capabilities>, path: &str) -> Option<String> {
    let caps = caps?;
    // 路径可能以 POST/PUT 登记（如 restore/config），门控只看归属模块，方法无关。
    let feature = ["GET", "POST", "PUT", "PATCH", "DELETE"]
        .into_iter()
        .find_map(|m| feature_for_path(m, path))?;
    // `#107`：库清单四门的理由要分「能力位缺失 / 这一门关着」两档，
    // 走它自己那句话函数（判定仍是 `databases_gate` 一处）。
    if feature.is_databases() {
        return databases_disabled_reason(Some(caps), feature);
    }
    match gate_feature(caps, feature) {
        Gate::Enabled => None,
        Gate::Disabled { code, reason } => Some(disabled_text(code, &reason.message)),
        Gate::DisabledText { code, message } => Some(disabled_text(code, &message)),
        Gate::Unknown => Some(disabled_text(ReasonCode::Unknown, "服务端未声明这个功能")),
    }
}

/// 本客户端认的合同主版本。**只有这一处**：横幅上的「客户端 contract N」也从这里取，
/// 别在 UI 里再写一个 —— 涨版本时改一处，另一处忘改就是自欺的横幅。
///
/// `#79`：`1 → 2`。`#156` 把 `contract` 升到 2（`whenBusy` 加了 `followUp` 别名、
/// `agent` 是加法块、快照多了 `live`/`tasks`/`submissions`/`documents`/`signals`/`context`）。
/// 旧引擎报 1 时界面出「版本不匹配」横幅 —— 那是**对的**：新 Desk 读的这几件老引擎给不了，
/// 假装兼容就是让状态机拿空基线跑。反过来的方向（旧 Desk × 新引擎）见 `wire.md` 的矩阵。
pub const CLIENT_CONTRACT: u32 = 2;

/// 「转附件」这一条门**要两半**（Desk#63 · demo 08-B）：
///
/// 1. 引擎在 `/v1/capabilities` 里声明 `resources.upload = true`（读法在
///    `nous_engine::Capabilities::resources_upload`，缺省 `false`）；
/// 2. **客户端自己接上了** [`CLIENT_ATTACHMENTS_READY`]。
///
/// 只判第 1 条的后果是：引擎一声明，按钮就亮成「转附件（推荐）」，点下去却只把字
/// 还回输入框 —— 标签许诺上传、行为不上传（评审 2026-12-05 P0-4）。
///
/// Desk#73 起客户端这半已接、内核也已声明 `resources.upload` —— 引擎一声明就亮，
/// 按下去走真上传。引擎没声明（老内核）或还没连上仍然是「按不动 + 一行理由」。
///
/// 输入是 `Option`：没连上引擎（`caps` 还没拉回来）也是「不可用」，
/// 和 `Desktop::disabled_reason` 同一个语义。
pub fn attachments_enabled(caps: Option<&Capabilities>) -> bool {
    CLIENT_ATTACHMENTS_READY && caps.is_some_and(|c| c.resources_upload())
}

/// 客户端这一半接上了没有（Desk#73）：`POST /v1/resources` 已在
/// `client.rs` / `CLIENT_PATHS` / `wire.md` / `dead_paths.rs` 落活，
/// `Desktop::paste_choice` 的 `Choice::Attach` 分支已换成真上传。
/// 这个常量是「两半门」的客户端半边：翻它之前必须先接上传（见 `decisions.md`
/// 2026-12-04 的反悔点），否则按钮许诺上传、行为却是还回文本。
pub const CLIENT_ATTACHMENTS_READY: bool = true;

/// 「转附件」按不动时那一行人话。能用 → `None`（跟 `disabled_reason` 一样，
/// UI 只消费这一句，不许自己再拼理由）。
///
/// **三档，各说各的**（评审 2026-12-05 P0-3：未连上 ≠ 引擎没有）：
///
/// | 情形 | 这一行怎么写 |
/// | --- | --- |
/// | `caps` 还没拉回来 | 「还没连上引擎」—— 不替引擎回答「有没有」 |
/// | 引擎没声明 `/v1/resources` | 「引擎没有 POST /v1/resources」，走 [`disabled_text`] 的同一套通道 |
///
/// 引擎声明了就可用（客户端这半 Desk#73 已接），不给理由。混成一句会让人修错地方。
pub fn attachments_disabled_reason(caps: Option<&Capabilities>) -> Option<String> {
    // 两半都成立 → 能按，不给理由（`attachments_enabled` 是它唯一的判据）。
    if attachments_enabled(caps) {
        return None;
    }
    let Some(caps) = caps else {
        // 未连上：**不许**说成「引擎还没有附件接口」—— 那是在替引擎答一句没证据的话。
        return Some("转附件：还没连上引擎（能力表还没拉回来）".to_string());
    };
    if !caps.resources_upload() {
        return Some(disabled_text(
            ReasonCode::NotImplemented,
            "转附件：引擎没有 POST /v1/resources",
        ));
    }
    // 引擎声明了 + 客户端已接：可用，`attachments_enabled` 上面已经返回 None。
    // 到这里只剩「引擎没声明」和「没连上」两档，都由上面的分支覆盖。
    None
}

/// 客户端与引擎的主版本不匹配时出横幅，不做降级猜测。
pub fn contract_mismatch(caps: &Capabilities, client_major: u32) -> bool {
    caps.contract != client_major
}

/// 纯函数版角标判定：**一处真相，两种来源**。
///
/// `device.faux` 是引擎直报的「这一份数据是不是假的」（#15 判据 3）：在场时压过
/// `caps.runtime.provider.kind` —— 后者说的是「provider 用没用假实现」，两者冲突时
/// 界面上的 DEMO 角标该跟着数据走。device 拿不到（旧引擎 / 连接失败）才用 caps 兜底。
pub fn is_demo_mode(caps: Option<&Capabilities>, device: Option<&Device>) -> bool {
    if let Some(faux) = device.and_then(|d| d.faux) {
        return faux;
    }
    caps.is_some_and(|c| c.runtime.provider.kind == "faux")
}

/// 比模块门更细的一层：**模块 enabled 还不够，端点必须也在 capabilities 里声明**。
/// 老引擎 0.1.3 的 device 模块是 enabled 的，但没有 `PUT /v1/default` —— 只看模块
/// 会把写按钮亮起来，点下去 404（Desk#17）。
pub fn endpoint_enabled(caps: &Capabilities, method: &str, path: &str) -> bool {
    if !matches!(gate_for_path(caps, method, path), Gate::Enabled) {
        return false;
    }
    endpoint_declared(caps, method, path)
}

/// 只看「端点有没有在 capabilities 里声明」，**不含模块门**。
/// 给 09 能力链路的第②步用 —— 那一步要单独显示「probe 端点在不在」，
/// 不能被第③步的 gate 结论连带染红。判定仍只有这一份。
pub fn endpoint_declared(caps: &Capabilities, method: &str, path: &str) -> bool {
    let wanted = normalize_path(path);
    caps.modules.iter().any(|m| {
        m.endpoints.iter().any(|e| {
            let mut parts = e.split_whitespace();
            parts.next() == Some(method)
                && parts.next().is_some_and(|declared| same_route(&normalize_path(declared), &wanted))
        })
    })
}

/// 声明的路由模板和实际要打的路径是不是同一条。
///
/// 引擎声明的是 `/v1/repos/:repo/archive`（一条路由 + 路径参数），客户端打的是
/// `/v1/repos/extend/archive`。只按字符串相等比，所有带路径参数的端点都会被判成
/// 「服务端没声明」—— 灰掉的理由还是「旧版本不支持」，查起来最费劲。
///
/// 规则：段数相同，且模板里 `{x}` 那一段接受任意非空值；其余逐段字面相等。
fn same_route(declared: &str, wanted: &str) -> bool {
    let declared: Vec<&str> = declared.split('/').collect();
    let wanted: Vec<&str> = wanted.split('/').collect();
    if declared.len() != wanted.len() {
        return false;
    }
    declared.iter().zip(wanted.iter()).all(|(d, w)| {
        (d.starts_with('{') && d.ends_with('}') && d.len() > 2 && !w.is_empty()) || d == w
    })
}

/// `#145`（Desk-A9）：内核**声明**的扩展协议版本（`agent.extensions.protocol`）。
///
/// `None` = 引擎没声明 —— **不许猜**（和 `agent` 那批能力同一规矩：没声明 ≠ 大概能用）。
/// `Some(3)` = 内核还在 PROTOCOL 3；`Some(4)` = 已升到 4。
pub fn extension_protocol(caps: &Capabilities) -> Option<u32> {
    caps.agent()?.extensions_protocol()
}

/// 一条扩展清单声明的协议版本（`ExtItem.extra["protocol"]`，未知字段本来就收在
/// `extra` 里 —— 不为此改引擎类型）。`None` = 这条没声明。
pub(crate) fn extension_protocol_of_item(item: &ExtItem) -> Option<u32> {
    item.extra
        .get("protocol")
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
}

/// 内核支不支持这一条扩展的协议版本（Desk-A9 判据 1）。
///
/// 三态，**不许把 `None` 猜成任何一边**：
///
/// - `Some(true)`：版本一致（或两边都没声明 —— 无法判时不判，界面不挂「需重编」）。
/// - `Some(false)`：内核只支持 4、这条是 3 —— **需重编**，不能假装 hooks 可用。
/// - `None`：有一边没声明（内核没报 `agent.extensions.protocol`，或这条清单没写
///   `protocol`）—— 不猜。
pub fn extension_protocol_compatible(
    caps: &Capabilities,
    item: &ExtItem,
) -> Option<bool> {
    match (extension_protocol(caps), extension_protocol_of_item(item)) {
        // PROTOCOL 4 是**不兼容升级**（#145：已装扩展需重编）—— 内核只支持自己那一版，
        // 不向下兼容。相等才算同代；内核 4 + 条目 3 = 需重编。
        (Some(kernel), Some(item)) => Some(kernel == item),
        // 两边都声明了才能判「不兼容」。少一边就不判。
        _ => None,
    }
}

/// 判据 1 那句人话的**唯一出口**：需重编时给一行，说清是哪一边差在哪。
/// 不用它判兼容性（那走 [`extension_protocol_compatible`]）—— 文案只显示、不判。
pub fn extension_rebuild_reason(caps: &Capabilities, item: &ExtItem) -> Option<String> {
    match extension_protocol_compatible(caps, item) {
        Some(false) => Some(format!(
            "协议不兼容：这条扩展声明 PROTOCOL {}，内核只支持 {} —— 需重编后重装",
            extension_protocol_of_item(item)?,
            extension_protocol(caps)?
        )),
        _ => None,
    }
}

/// `agent.extensions.registryRefresh`：注册表什么时候刷新（引擎声明 `"reload"`）。
/// `None` = 没声明 Desk 不据此猜刷新时机（装 / 卸 / reload 之后照常重探 caps
/// —— 那是一次 GET，不依赖这份声明）。
///
/// `#[expect(dead_code)]`：声明面照收（诊断 / wire.md 口径），消费口在探针与
/// 装 / 装卸的诊断日志；Desk-A9 不拿它做判定（重探不依赖声明）。
#[cfg_attr(not(test), expect(dead_code, reason = "声明面照收：消费口在诊断日志，A9 不据它判定"))]
pub fn extension_registry_refresh(caps: &Capabilities) -> Option<String> {
    caps.agent()?.registry_refresh()
}

/// `agent.extensions.reload` / `probe` 声明了没有（装 / 卸后要不要喊 reload、
/// 探针端点在不在 —— 声明是**加法键**，缺省即否）。同
/// [`extension_registry_refresh`]：声明面照收，不拿缺省当判定。
#[cfg_attr(not(test), expect(dead_code, reason = "声明面照收：消费口在诊断日志，A9 不据它判定"))]
pub fn extensions_reload_declared(caps: &Capabilities) -> bool {
    caps.agent().is_some_and(|agent| agent.extensions_reload())
}

#[cfg_attr(not(test), expect(dead_code, reason = "声明面照收：消费口在诊断日志，A9 不据它判定"))]
pub fn extensions_probe_declared(caps: &Capabilities) -> bool {
    caps.agent().is_some_and(|agent| agent.extensions_probe())
}

/// 调用前唯一守卫：查这张表 → 查 capability。
pub fn gate_for_path<'a>(caps: &'a Capabilities, method: &str, path: &str) -> Gate<'a> {
    match feature_for_path(method, path) {
        Some(feature) => gate_feature(caps, feature),
        None => Gate::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps() -> Capabilities {
        serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.0" },
            "modules": [
                { "name": "sessions", "enabled": true, "endpoints": [] },
                { "name": "presets", "enabled": false,
                  "reason": { "code": "not_implemented", "message": "documents 模块落地前不提供（#48）" } },
                { "name": "archive", "enabled": false,
                  "reason": { "code": "frozen", "message": "已冻结" } },
                { "name": "combos", "enabled": false,
                  "reason": { "code": "disabled_by_manifest", "message": "发行版没装" } },
                { "name": "triggers", "enabled": false,
                  "reason": { "code": "needs_credentials", "message": "要先配凭证" } },
                { "name": "Nous_Extend", "enabled": false,
                  "reason": { "code": "frozen", "message": "扩展运行时已冻结" } },
            ],
            "runtime": { "provider": { "configured": false, "kind": "real", "message": "没凭证" } }
        }))
        .unwrap()
    }

    /// 插件列表行不许再出现中文别名 —— 引擎报什么名字就显示什么。
    /// 如果有人把 `Feature::label()` 的中文贴回插件标题，这条测试会红。
    #[test]
    fn plugin_title_is_the_verbatim_module_name() {
        assert_eq!(plugin_title("data-manager"), "data-manager");
        assert_eq!(plugin_title("element-models"), "element-models");
        assert_eq!(plugin_title("brand-new-plugin"), "brand-new-plugin");
        assert_ne!(plugin_title("data-manager"), Feature::Stats.label(), "插件标题不能是中文别名");
    }

    /// 规则 12 之后引擎报全名（`Nous_Device`），Desk 登记的是短名（`device`）：
    /// 两个方向都要认，否则改名当天 Desk 就把「设备」判成「未登记」而灰掉整页。
    #[test]
    fn module_matches_accepts_both_short_and_magento_full_name() {
        // 老引擎：短名原样对上。
        assert!(module_matches("device", Feature::Device));
        assert!(module_matches("data-manager", Feature::Stats));
        // 新引擎：`Vendor_Module` 全名，按尾段对上。
        assert!(module_matches("Nous_Device", Feature::Device));
        assert!(module_matches("Nous_Sessions", Feature::Sessions));
        // 归一化只看字母数字：大小写与下划线不敏感。
        assert!(module_matches("Data_Manager", Feature::Stats));
        // 技能模块改名 `skills` → `Skill`：新全名与旧名都要认（旧名走别名，不是 flatten 的复数归一）。
        assert!(module_matches("Skill", Feature::Skills));
        assert!(module_matches("Nous_Skill", Feature::Skills));
        assert!(module_matches("skills", Feature::Skills), "改名窗口期：老内核报 skills 也不许灰掉");
        // flatten 只降小写、滤标点，不做词干/复数归一：别名表之外的形变一律不认。
        assert!(!module_matches("skillz", Feature::Skills));
        // 但**包名形态**（`nous-device`）不是模块名，不认 —— 引擎报的是 `Nous_Device`，
        // 认了就等于把包名当身份，规则 12 的三样东西又糊回一起了。
        assert!(!module_matches("nous-device", Feature::Device));
        // 不许多认：元素库本体是 `Element_Core`，`Models`（编目，`/v1/models/elements`）不是它。
        assert!(!module_matches("Models", Feature::Elements));
        assert!(!module_matches("Element_Models", Feature::Elements));
        assert!(!module_matches("Nous_Device", Feature::Elements));
        assert!(!module_matches("env", Feature::Device));
    }

    /// 供应商是第二行的胶囊文案：有值原样显示；没有（老引擎 / 空串）一律「—」，
    /// 不许拿 "nous" 或「未知」顶替。
    #[test]
    fn vendor_label_is_verbatim_or_dash() {
        assert_eq!(vendor_label(Some("data")), "data");
        assert_eq!(vendor_label(Some("nous")), "nous");
        // 内核 #97 重划后的真实值：`Pi`（出身标签，不是「无端点」）、`Library`、`Trigger`。
        // 胶囊原样显示，不降小写、不翻译 —— 它们是厂商名，不是 Desk 的枚举。
        // 内核 #99 之后多两档：`Settings`（About 面板）与 `Template`（预设 / 组合域）；
        // `AboutME` 供应商已删除，但老引擎还报，胶囊照样原样显示。
        for vendor in [
            "Pi",
            "Library",
            "Trigger",
            "Nous",
            "Element",
            "Data",
            "Settings",
            "Template",
            "AboutME",
        ] {
            assert_eq!(vendor_label(Some(vendor)), vendor);
        }
        assert_eq!(vendor_label(Some("")), "—");
        assert_eq!(vendor_label(None), "—");
    }

    /// #19 插件页的状态只有这一份文案：列表行与详情都消费它，UI 里不许再写
    /// `if module.enabled { "启用" } else { "未启用" }`。
    #[test]
    fn module_state_label_is_enabled_or_not() {
        assert_eq!(module_state_label(true), "启用");
        assert_eq!(module_state_label(false), "未启用");
    }

    /// #19 插件页把 `·` 分隔的字段改成了显式 `标签 值`。这四根分隔点被人在源码里
    /// 加回来（`v0.1.3 · 启用`、`端点 · 34`、`已登记 · capability.rs`、`状态 · 启用`）
    /// 就该红：口径是「字段名 + 空格 + 值」，不是拿点糊成一句。
    #[test]
    fn plugin_page_has_no_dot_separated_labels() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("settings.rs");
        let src = std::fs::read_to_string(&path).unwrap();
        for needle in ["· 合同", "端点 · ", "已登记 · ", "状态 · "] {
            assert!(
                !src.contains(needle),
                "settings.rs 里还有 `{needle}`，插件页的字段要写成 `标签 值`"
            );
        }
    }

    /// 这些中文是 Desk 自己的页面名（导航 / 左列），不是插件名 —— 插件列表与详情
    /// 只显示引擎报的英文模块名，不再使用它们。12 个 Feature 一个都不许漏，
    /// 新增变体时这里会先红（match 全覆盖 + 单测逐条钉字）。
    #[test]
    fn every_feature_has_a_chinese_label() {
        let all = [
            (Feature::Sessions, "会话"),
            (Feature::Presets, "预设"),
            (Feature::Archive, "归档"),
            (Feature::Combos, "组合"),
            (Feature::Triggers, "触发器"),
            (Feature::Skills, "技能"),
            (Feature::Prompts, "提示词"),
            (Feature::Selection, "选择"),
            (Feature::Device, "设备"),
            (Feature::Ext, "扩展"),
            (Feature::Stats, "数据监控"),
            (Feature::Elements, "元素库"),
            (Feature::Attachments, "附件"),
            (Feature::Signals, "信号"),
            (Feature::Approvals, "审批"),
            (Feature::Steer, "插话"),
            (Feature::FollowUp, "追问排队"),
            (Feature::Reset, "重置上下文"),
            (Feature::Handoff, "交接"),
            (Feature::Compaction, "上下文压缩"),
            (Feature::NestedTools, "嵌套工具"),
            (Feature::BackgroundTasks, "后台任务"),
            (Feature::ContextExclusions, "上下文排除"),
        ];
        assert_eq!(
            all.len(),
            Feature::ALL.len() + Feature::AGENT.len() + 1,
            "Feature::ALL（页面级）+ Feature::AGENT（能力级）+ Attachments 与这里的清单不一致"
        );
        assert_eq!(
            all.len(),
            23,
            "12 个页面级 + 10 个 agent 能力级（#79 九项 + #93 上下文排除）+ 附件（Desk#73）"
        );
        // engine 恢复分支多出的 `env` 没有 Desk 入口，不在 Feature 里；
        // 插件页照实列出所有模块，未登记的显式标注。
        for (feature, label) in all {
            assert_eq!(feature.label(), label, "{feature:?} 的中文标签不对");
        }
    }

    /// #18 + #12 插件页：每个登记模块都能从 Feature 找到；恢复分支多出的 `env`
    /// 是「未登记」的真实样本，UI 必须照实列出而不是过滤掉。
    /// 引擎 0.1.35 起 `ext` 改名 `Nous_Extend`（内核规则 12「逐个改成全名」）。
    ///
    /// 桌面端与引擎是两条发布线：客户端先升级时线上还是老引擎（报 `ext`），
    /// 引擎先升级时客户端还是老客户端。两种错配都**不许**把「扩展」整块灰掉 ——
    /// 门是能力判定，不是命名口味。
    #[test]
    fn renaming_the_engine_module_does_not_grey_the_feature_out() {
        // 0.1.35 起 `ext` → `Nous_Extend`；#97 起换 Library 供应商、名字回到 `Extend`。
        for reported in ["Nous_Extend", "Extend", "ext"] {
            assert!(
                module_matches(reported, Feature::Ext),
                "引擎报 {reported} 时「扩展」要认得出来"
            );
            assert_eq!(module_feature(reported), Some(Feature::Ext));
        }
        // 改名窗口期不扩散：别的功能面没有别名，`extend` 也不能被认成技能之类。
        assert!(!module_matches("Nous_Extend", Feature::Skills));
        assert!(!module_matches("extend", Feature::Elements));
        // 同 vendor 的两个库（#97 起带连字符）不是「扩展」这一页：它们不声明任何
        // `/v1/extensions*` 端点，没有 Desk 入口 → 未登记（`Index` 按依赖层列出）。
        for lib in ["Extend-Probe", "Extend-SDK", "ext-probe", "ext-sdk"] {
            assert_eq!(module_feature(lib), None, "{lib} 是库，不该映射到任何 Feature");
            assert!(!module_matches(lib, Feature::Ext));
        }
    }

    /// 内核 #97（`Nous` 仓 `b6c3afe`）的真名表：16 个端点模块（= `GET /v1/capabilities`
    /// 的 `modules[]`）+ 16 个依赖层的库（不进 `capabilities`，只在 `GET /v1/modules/graph`
    /// 的 `nodes` 里；图共 31 个节点，有一个端点模块没有独立节点）。
    ///
    /// **#99 之后这套名字只代表老引擎**（0.1.43 及更早）：改名窗口期 Desk 还得认，
    /// 所以留在表里。新引擎的名字见 `kernel99_module_table_maps_exactly_as_designed`。
    ///
    /// 这条测试的用法：内核再改名时，**先**在这里看到哪一行对不上，而不是真机上某颗图标
    /// 静默灰掉。端点模块必须落到唯一一个 Feature；库必须落在 `None`（`Index::build`
    /// 靠 `capabilities` 里有没有来决定段位，不靠 `module_feature`）。
    #[test]
    fn kernel97_module_table_maps_exactly_as_designed() {
        // 16 个端点模块 → Feature。`env` / `repo` / `presets-admin` / `Models` /
        // `AboutME_ModuleRelationshipNetwork` 是引擎侧模块，Desk 没有对应入口 → None。
        for (name, expected) in [
            ("sessions", Some(Feature::Sessions)),
            ("presets", Some(Feature::Presets)),
            ("Skill", Some(Feature::Skills)),
            ("Data_Archive", Some(Feature::Archive)),
            ("combos", Some(Feature::Combos)),
            ("Trigger_Core", Some(Feature::Triggers)),
            ("Data_DataManager", Some(Feature::Stats)),
            ("Device", Some(Feature::Device)),
            ("Nous_Prompts", Some(Feature::Prompts)),
            ("Extend", Some(Feature::Ext)),
            ("Element_Core", Some(Feature::Elements)),
            // 以下五个没有 Desk 入口，插件页照实列出并标「未登记」。
            ("env", None),
            ("repo", None),
            ("presets-admin", None),
            ("Models", None),
            ("AboutME_ModuleRelationshipNetwork", None),
        ] {
            assert_eq!(module_feature(name), expected, "内核 #97 的 `{name}` 映射变了");
        }

        // 16 个库（#97 改名后的新名）→ None。它们只提供 crate，不声明端点、
        // 没有 Desk 入口；`flatten()` 剥连字符之后也**不许**撞上任何短名。
        for lib in [
            "ai",
            "ai-types",
            "chord",
            "durable",
            "env-ssh",
            "Fixture",
            "Routes",
            "Runtime",
            "Server",
            "Store",
            "Telemetry",
            "Tools",
            "Wire",
            "Dispatcher",
            "Extend-Probe",
            "Extend-SDK",
        ] {
            assert_eq!(module_feature(lib), None, "库 `{lib}` 没有 Desk 入口，不该被认成功能面");
        }
    }

    /// 内核 #99（`Nous` 仓 `800fd37`）之后的真名表：16 个端点模块里 7 个改名，
    /// vendor 重划成 `Settings` / `Template` / `Library`。
    ///
    /// 三条要钉死的（票面逐条列的）：
    /// 1. `Sessions` / `Presets` / `Combos` / `Prompts` **首字母大写**：`flatten()` 归一后
    ///    与 Desk 登记的小写短名仍是同一个词 —— 命中不受影响。
    /// 2. `Presets-Admin` 带连字符，flatten 剥掉标点后是 `presetsadmin`：**不许**撞上
    ///    `Presets`（否则预设页会拿管理模块的 enabled / reason 回答自己的可用性）。
    /// 3. `About_Modules`（旧 `AboutME_ModuleRelationshipNetwork`）在 Desk 没有入口 → `None`。
    #[test]
    fn kernel99_module_table_maps_exactly_as_designed() {
        for (name, expected) in [
            // 改名的七个（旧名 → 新名照票面；只换大小写 / 连字符的也算改名）。
            ("Sessions", Some(Feature::Sessions)),
            ("Repo", None),
            ("Presets", Some(Feature::Presets)),
            ("Presets-Admin", None),
            ("Combos", Some(Feature::Combos)),
            ("Prompts", Some(Feature::Prompts)),
            ("About_Modules", None),
            // 名字没动的九个（只换了 vendor）。
            ("Skill", Some(Feature::Skills)),
            ("Data_Archive", Some(Feature::Archive)),
            ("Trigger_Core", Some(Feature::Triggers)),
            ("Data_DataManager", Some(Feature::Stats)),
            ("Device", Some(Feature::Device)),
            ("Extend", Some(Feature::Ext)),
            ("Models", None),
            ("Element_Core", Some(Feature::Elements)),
            ("env", None),
        ] {
            assert_eq!(module_feature(name), expected, "内核 #99 的 `{name}` 映射变了");
        }

        // 改名窗口期：引擎先升级 / 客户端先升级都不许把入口灰掉 —— 七个老名字照旧认。
        for (old, expected) in [
            ("sessions", Some(Feature::Sessions)),
            ("repo", None),
            ("presets", Some(Feature::Presets)),
            ("presets-admin", None),
            ("combos", Some(Feature::Combos)),
            ("Nous_Prompts", Some(Feature::Prompts)),
            ("AboutME_ModuleRelationshipNetwork", None),
        ] {
            assert_eq!(module_feature(old), expected, "老引擎的 `{old}` 不该因为 #99 改名而变");
        }
    }

    /// 引擎把 `triggers` 改名 `Trigger_Core`（换供应商 Trigger，规则 12）之后，
    /// 「触发器」这一块不许因为名字对不上就整块灰掉 —— 门是能力判定，不是命名口味。
    #[test]
    fn trigger_core_module_rename_keeps_the_feature_visible() {
        for reported in ["Trigger_Core", "triggers", "core"] {
            assert!(
                module_matches(reported, Feature::Triggers),
                "引擎报 {reported} 时「触发器」要认得出来"
            );
            assert_eq!(module_feature(reported), Some(Feature::Triggers));
        }
        // 别名只给触发器：`core` 不能顺带认成别的功能面。
        assert!(!module_matches("Trigger_Core", Feature::Skills));
        assert!(!module_matches("core", Feature::Sessions));
    }

    /// 引擎把元素库全名 `elements` 改成 `Element_Core`（2026-11-27，规则 12）之后，
    /// 「元素库」不许整页灰掉 —— 也不许把同家族的 `Models` 认成元素库本体。
    #[test]
    fn element_core_module_rename_keeps_the_feature_visible() {
        for reported in ["Element_Core", "elements"] {
            assert!(
                module_matches(reported, Feature::Elements),
                "引擎报 {reported} 时「元素库」要认得出来"
            );
            assert_eq!(module_feature(reported), Some(Feature::Elements));
        }
        // 编目插件 `Models` 不是元素库本体：它没有 Desk 入口 → 未登记（照实列出）。
        assert_eq!(module_feature("Models"), None);
        assert!(!module_matches("Models", Feature::Elements));
        assert!(!module_matches("element-models", Feature::Elements));
        // `flatten` 滤掉标点，所以包名形态（`element-core`）与全名同一个词 —— 这是
        // 立尺子时就知道的极限，不在这里假装能分开（引擎从不报包名）。
        assert!(module_matches("element-core", Feature::Elements));
    }

    /// `Element_Core` 与 `Trigger_Core` 的尾段都是 `core`：两个模块同时在清单里时，
    /// 谁也不能偷对方的 enabled / reason —— 判定必须看模块自己的名字，不看清单顺序。
    #[test]
    fn element_core_and_trigger_core_do_not_steal_each_others_gate() {
        let caps: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.40" },
            "modules": [
                // 故意的逆序：先元素库、后触发器（清单顺序不该决定归属）。
                { "name": "Element_Core", "enabled": false,
                  "reason": { "code": "disabled_by_manifest", "message": "发行版没装元素库" },
                  "endpoints": ["GET /v1/elements"] },
                { "name": "Trigger_Core", "enabled": true, "endpoints": ["GET /v1/triggers"] },
            ],
            "runtime": { "provider": { "kind": "real" } }
        }))
        .unwrap();
        assert_eq!(module_of(&caps, Feature::Triggers).map(|m| m.name.as_str()), Some("Trigger_Core"));
        assert_eq!(module_of(&caps, Feature::Elements).map(|m| m.name.as_str()), Some("Element_Core"));
        assert_eq!(gate(&caps, Feature::Triggers), Gate::Enabled);
        match gate(&caps, Feature::Elements) {
            Gate::Disabled { code, reason } => {
                assert_eq!(code, ReasonCode::DisabledByManifest);
                assert!(reason.message.contains("元素库"), "理由要取自己的：{reason:?}");
            }
            other => panic!("元素库该走自己的 disabled，不该偷触发器的：{other:?}"),
        }
        // 端点声明同理：元素库端点能认，触发器端点不跟着亮。
        assert!(!endpoint_enabled(&caps, "GET", "/v1/elements"), "元素库模块关着就是关着");
        assert!(endpoint_enabled(&caps, "GET", "/v1/triggers"));
        assert!(!endpoint_enabled(&caps, "GET", "/v1/elements/push"));
    }

    /// 引擎 0.1.43（2026-11-27 改名后）的真实清单形状：元素库在 `Element_Core`，
    /// 同家族的编目插件叫 `Models`。rail 那颗图标、`switch_tab` 的第二道闸、
    /// 元素库的写端点都要跟着亮起来 —— 这就是「元素页打不开」那个现场的重现。
    #[test]
    fn elements_page_opens_against_the_current_engine_manifest() {
        let caps: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.43" },
            "modules": [
                { "name": "sessions", "enabled": true, "endpoints": ["GET /v1/sessions"] },
                // 规则 12 之后的真实名字，顺序照引擎清单（模型在前、元素库在后）。
                { "name": "Models", "enabled": true, "endpoints": ["GET /v1/models/elements"] },
                { "name": "Element_Core", "enabled": true, "endpoints": [
                    "GET /v1/elements", "GET /v1/elements/:kind",
                    "GET /v1/elements/:kind/:id", "PUT /v1/elements/:kind/:id",
                    "POST /v1/elements/:kind", "DELETE /v1/elements/:kind/:id",
                    "POST /v1/elements/:kind/:id/lock", "POST /v1/elements/push"
                ] },
                { "name": "Trigger_Core", "enabled": true, "endpoints": ["GET /v1/triggers"] },
            ],
            "runtime": { "provider": { "kind": "real" } }
        }))
        .unwrap();

        // 1. rail 那颗图标：`feature_enabled` = 点得动。
        assert_eq!(gate(&caps, Feature::Elements), Gate::Enabled, "元素库入口不许再灰着");
        assert_eq!(gate_for_path(&caps, "GET", "v1/elements"), Gate::Enabled);
        // 2. 写面：锁 / 保存 / 补推 都得在 `endpoints` 里被认出来（否则按钮灰、理由乱）。
        for (method, path) in [
            ("GET", "v1/elements"),
            ("GET", "v1/elements/{kind}/{id}"),
            ("PUT", "v1/elements/{kind}/{id}"),
            ("POST", "v1/elements/{kind}"),
            ("DELETE", "v1/elements/{kind}/{id}"),
            ("POST", "v1/elements/{kind}/{id}/lock"),
            ("POST", "v1/elements/push"),
        ] {
            assert_eq!(feature_for_path(method, path), Some(Feature::Elements), "{method} {path} 归属跑偏");
        }
        for (method, path) in [
            ("GET", "v1/elements"),
            ("GET", "v1/elements/{kind}"),
            ("PUT", "v1/elements/{kind}/{id}"),
            ("POST", "v1/elements/{kind}/{id}/lock"),
            ("POST", "v1/elements/push"),
        ] {
            assert_eq!(
                endpoint_disabled_reason(&caps, method, path),
                None,
                "{method} {path} 引擎已声明，不该给灰理由"
            );
        }
        // 3. 同家族的 `Models` 不为元素库做主：它未登记，也不能把别的功能面带亮。
        assert_eq!(module_feature("Models"), None);
        assert_ne!(gate(&caps, Feature::Elements), Gate::Unknown);
        assert_eq!(gate(&caps, Feature::Triggers), Gate::Enabled);
    }

    #[test]
    fn registered_feature_names_cover_all_desktop_modules() {
        let names: Vec<_> = REGISTERED.iter().map(|f| f.module_name()).collect();
        assert_eq!(REGISTERED.len(), Feature::ALL.len(), "REGISTERED 少登记了一个 Feature");
        assert_eq!(names.len(), 12);
        assert_eq!(names.iter().filter(|n| **n == "env").count(), 0, "env 没有 Desk 入口");
        // 当前的引擎全名（`docs/plugins.md` 规则 12）：改名的功能面要么登记全名，
        // 要么把旧名放进 `module_aliases()`；两边都没有，入口就是灰的。
        for (name, feature) in [
            ("Trigger_Core", Feature::Triggers),
            ("Element_Core", Feature::Elements),
            ("Skill", Feature::Skills),
            ("Device", Feature::Device),
            ("Data_DataManager", Feature::Stats),
            ("Data_Archive", Feature::Archive),
            ("Prompts", Feature::Prompts),
            ("Extend", Feature::Ext),
            // #99 改名的四个：首字母大写，flatten 归一后仍是登记的小写短名。
            ("Sessions", Feature::Sessions),
            ("Presets", Feature::Presets),
            ("Combos", Feature::Combos),
        ] {
            assert_eq!(module_feature(name), Some(feature), "{name} 没登记到 {feature:?}");
        }
    }

    /// #18：端点清单只做字符串拆分，不猜语义。多空格 / 路径带空格都归一。
    #[test]
    fn split_endpoint_separates_method_and_path() {
        assert_eq!(split_endpoint("GET /v1/sessions"), Some(("GET", "/v1/sessions")));
        assert_eq!(split_endpoint("POST   /v1/sessions"), Some(("POST", "/v1/sessions")));
        assert_eq!(split_endpoint("PUT /v1/default"), Some(("PUT", "/v1/default")));
        assert_eq!(split_endpoint("GET/v1/sessions"), None);
        assert_eq!(split_endpoint("/v1/sessions"), None);
        assert_eq!(split_endpoint(""), None);
    }

    /// 判据 2 的前缀判断不许在源码里留下裸的 presets 前缀字面量。
    #[test]
    fn presets_prefix_guards_do_not_pollute_contract_scan() {
        for file in ["capability.rs", "dead_paths.rs"] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file);
            let src = std::fs::read_to_string(&path).unwrap();
            for line in src.lines() {
                let raw = ["v1/", "presets"].concat();
                let raw_slash = format!("{raw}/");
                if line.contains(&format!("starts_with(\"{raw}"))
                    || line.contains(&format!("strip_prefix(\"{raw_slash}"))
                {
                    panic!("{file} has raw presets prefix guard: {}", line.trim());
                }
            }
        }
    }

    /// Desk#69：组合清单是触发器「引用」层的反向数据源，那条路径归**触发器**功能面。
    ///
    /// 为什么不能归 Combos：Combos 模块在 capabilities 里没声明 / 关着时，
    /// 引用层（触发器页的一部分）会跟着整块灰掉 —— 它只是一次只读投影，
    /// 拉不到就降级成「引用信息引擎没给」。而 Combos 页自己的门仍是模块判定。
    #[test]
    fn combos_paths_belong_to_the_triggers_feature() {
        assert_eq!(
            feature_for_path("GET", "/v1/combos/{section}"),
            Some(Feature::Triggers)
        );
        assert_eq!(
            feature_for_path("PATCH", "/v1/combos/Ultimate-Template/team-review"),
            Some(Feature::Triggers),
            "拼好的具体路径也得归触发器（日志 / 错误回放里是这个形）"
        );
        // 预设面没有被顺手带走。
        assert_eq!(feature_for_path("GET", "/v1/presets/Ultimate-Template"), Some(Feature::Presets));
    }

    /// 路径归触发器，但**模块门**仍各算各的：这与 `feature_enabled` 改成按模块判是同一条。
    #[test]
    fn combos_module_gate_is_independent_of_the_path_ownership() {
        let caps = caps();
        assert!(
            matches!(gate(&caps, Feature::Combos), Gate::Disabled { .. }),
            "组合模块关着就该灰 —— 跟 `v1/combos` 归谁无关"
        );
        // 引用层走的是触发器模块：触发器开着 → 引用层不灰（combos 拉不到就降级）。
        let enabled: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.0" },
            "modules": [{ "name": "Trigger_Core", "enabled": true, "endpoints": [] }],
            "runtime": { "provider": { "configured": false, "kind": "real", "message": "没凭证" } }
        }))
        .unwrap();
        assert_eq!(gate(&enabled, Feature::Triggers), Gate::Enabled);
        assert_eq!(gate(&enabled, Feature::Combos), Gate::Unknown, "模块没声明 → Unknown，不降级猜");
        assert_eq!(
            gate_for_path(&enabled, "GET", "/v1/combos/{section}"),
            Gate::Enabled,
            "引用层拿这条路径问「能不能拉」，答案该是触发器模块说的"
        );
    }

    /// 仓级端点按**仓**归功能面，不再一律「没登记 = 不可用」。
    ///
    /// 旧口径（Nous#75 等票期）是 prefixed None；现在这些端点在引擎里都在：
    /// `/v1/repos/skills/archive` 归技能、`/v1/repos/extend/archive` 归扩展
    /// （私库名是 `extend`，不是 `extensions`）。仓名不认识仍然 None。
    #[test]
    fn repo_paths_map_to_the_owning_feature() {
        assert_eq!(feature_for_path("POST", "/v1/repos/presets/commit"), Some(Feature::Presets));
        assert_eq!(feature_for_path("POST", "/v1/repos/skills/archive"), Some(Feature::Skills));
        assert_eq!(feature_for_path("POST", "/v1/repos/prompts/archive"), Some(Feature::Prompts));
        assert_eq!(feature_for_path("GET", "/v1/repos/extend/archive"), Some(Feature::Ext));
        assert_eq!(feature_for_path("GET", "/v1/repos/extensions/archive"), None, "extensions 不是仓名");
        assert_eq!(feature_for_path("GET", "/v1/repos/nope/archive"), None);
    }

    /// Desk#43：探针端点归扩展这一面，不多开一个 Feature（`Extend-Probe` 是库不是模块）。
    /// 判定走同一条前缀，不另写映射分支。
    #[test]
    fn probe_path_maps_to_ext_feature() {
        assert_eq!(
            feature_for_path("POST", "/v1/extensions/probe"),
            Some(Feature::Ext),
            "探针的 gate 必须跟扩展清单同一面，不许按库名单开"
        );
    }

    /// 引擎声明的是路由模板（`/v1/repos/:repo/archive`），客户端打的是具体仓名。
    /// 只按字符串相等比，所有带路径参数的端点都会被判成「服务端没声明」。
    #[test]
    fn endpoint_match_understands_path_parameters() {
        let caps: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.10" },
            "modules": [
                { "name": "Nous_Extend", "enabled": true, "endpoints": ["GET /v1/repos/:repo/archive"] },
            ],
            "runtime": { "provider": { "kind": "faux" } }
        })).unwrap();
        assert!(endpoint_enabled(&caps, "GET", "/v1/repos/extend/archive"));
        assert!(!endpoint_enabled(&caps, "POST", "/v1/repos/extend/archive"), "方法也要对上");
        assert!(!endpoint_enabled(&caps, "GET", "/v1/repos/extend/variants"), "歧义的段不接受");
    }

    #[test]
    fn gate_is_the_single_decision_point() {
        let c = caps();
        assert_eq!(Feature::Stats.probe_path(), ("GET", "v1/stats/usage"));
        assert!(feature_for_path("GET", "/v1/stats/usage").is_some_and(|f| f == Feature::Stats));
        assert_eq!(gate(&c, Feature::Sessions), Gate::Enabled);
        assert!(matches!(gate(&c, Feature::Presets), Gate::Disabled { code: ReasonCode::NotImplemented, .. }));
        assert_eq!(gate(&c, Feature::Skills), Gate::Unknown, "清单没有 = 不可用");
        assert_eq!(gate_for_path(&c, "GET", "/v1/presets/model"), gate(&c, Feature::Presets));
        assert_eq!(gate_for_path(&c, "GET", "/v1/no-such-path"), Gate::Unknown);
    }

    /// 判据 3：灰入口的文案必须带 `capabilities.reason.message` 原文，
    /// 不许用自写文案顶掉它（`Desk#13`）。
    #[test]
    fn gray_reason_shows_server_message_verbatim() {
        use nous_engine::ReasonCode as C;
        for (code, msg) in [
            (C::NotImplemented, "archive 模块尚未落地"),
            (C::DisabledByManifest, "发行版关了"),
            (C::Frozen, "扩展运行时已冻结"),
            (C::NeedsCredentials, "要先配凭证"),
            (C::Unknown, "服务端未声明这个功能"),
        ] {
            let shown = disabled_text(code, msg);
            assert!(shown.contains(msg), "{code:?} 的灰理由丢了服务端原文：{shown}");
        }
    }

    /// Desk#17：默认模型写在 device 模块（`PUT /v1/default`），
    /// 灰态与理由必须走这条唯一通道；编目空是另一条本地理由（不是能力灰）。
    #[test]
    fn default_model_put_is_gated_by_device_module() {
        let c = caps();
        // caps() 里 device 模块没声明 → Unknown（不可用）；声明后走它自己的 reason。
        assert_eq!(gate_for_path(&c, "PUT", "/v1/default"), Gate::Unknown);

        let c2: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.3" },
            "modules": [{ "name": "device", "enabled": false,
                "reason": { "code": "not_implemented", "message": "模型编目还没接" } }],
            "runtime": { "provider": { "kind": "real" } }
        })).unwrap();
        assert_eq!(gate_for_path(&c2, "PUT", "/v1/default"), gate(&c2, Feature::Device));
        let shown = match gate_for_path(&c2, "PUT", "/v1/default") {
            Gate::Disabled { code, reason } => disabled_text(code, &reason.message),
            other => panic!("应该灰掉：{other:?}"),
        };
        assert!(shown.contains("模型编目还没接"));
    }

    /// Desk#13 返工：`app.rs` 的路径 → 门控 match 已收敛到 `capability.rs`；
    /// 灰理由逐字来自 capabilities.reason.message，不许自编。
    #[test]
    fn dead_path_reason_is_server_message_verbatim() {
        let c: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.3" },
            "modules": [
                { "name": "archive", "enabled": false,
                  "reason": { "code": "not_implemented", "message": "archive 模块尚未落地" } },
                { "name": "sessions", "enabled": false,
                  "reason": { "code": "frozen", "message": "会话写通道已关闭" } },
                { "name": "device", "enabled": false,
                  "reason": { "code": "needs_credentials", "message": "先配机器凭证" } },
            ],
            "runtime": { "provider": { "kind": "faux" } }
        })).unwrap();
        for (path, msg) in [
            ("v1/archive", "archive 模块尚未落地"),
            ("v1/archive/{id}/restore", "archive 模块尚未落地"),
            ("v1/sessions/{id}/archive", "会话写通道已关闭"),
            ("v1/sessions/{id}/purge", "会话写通道已关闭"),
        ] {
            let shown = dead_path_disabled_reason(Some(&c), path)
                .unwrap_or_else(|| panic!("{path} 没有灰理由"));
            assert!(shown.contains(msg), "{path} 的灰理由丢了原文：{shown}");
            assert!(!shown.contains("写操作已下线"), "自编理由混入：{shown}");
        }
    }

    /// Desk#13 返工：能力型端点等票期间保持灰，理由必须走 capability.rs 单点通道；
    /// 真引擎 caps 里写模块 enabled 但没声明写端点时，也必须给出统一灰理由（不自编）。
    #[test]
    fn waiting_capability_endpoints_get_gray_reason_from_caps_only() {
        // 目标引擎 faux caps 的形状：skills/prompts enabled 但只声明 GET list；
        // ext disabled 且给了 reason。triggers 工程面已落活，不再进这张表。
        let caps: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.3" },
            "modules": [
                { "name": "Skill", "enabled": true, "endpoints": ["GET /v1/skills"] },
                { "name": "prompts", "enabled": true, "endpoints": ["GET /v1/prompts"] },
                { "name": "Nous_Extend", "enabled": false,
                  "reason": { "code": "frozen", "message": "扩展运行时已冻结" } },
                { "name": "Trigger_Core", "enabled": true,
                  "endpoints": ["GET /v1/triggers", "POST /v1/triggers/{code}/fire"] },
            ],
            "runtime": { "provider": { "kind": "faux" } }
        })).unwrap();
        let paths = [
            ("POST", "/v1/skills/create"), ("PUT", "/v1/skills/file"),
            ("GET", "/v1/skills/files"), ("GET", "/v1/skills/file"),
            ("POST", "/v1/skills/publish"),
            ("POST", "/v1/prompts/create"), ("PUT", "/v1/prompts/file"),
            ("GET", "/v1/prompts/files"), ("GET", "/v1/prompts/file"),
            ("POST", "/v1/prompts/publish"),
            ("POST", "/v1/extensions/create"), ("PUT", "/v1/extensions/file"),
            ("GET", "/v1/extensions/files"), ("GET", "/v1/extensions/file"),
            ("POST", "/v1/extensions/publish"),
        ];
        for (method, path) in paths {
            let reason = endpoint_disabled_reason(&caps, method, path)
                .unwrap_or_else(|| panic!("{method} {path} 等票期间没有灰理由"));
            assert!(!reason.contains("写操作已下线"), "自编理由混进灰通道：{reason}");
            assert!(
                reason.contains("扩展运行时已冻结")
                    || reason.contains("服务端没有声明这个端点"),
                "灰理由没来自 capabilities：{reason}"
            );
        }
    }

    /// Desk#17：老引擎 0.1.3 的 device 模块是 enabled 的，却没声明 PUT /v1/default。
    /// 只看模块会误判「能写」；必须也看 `endpoints` 里有没有这条路径。
    #[test]
    fn endpoint_gate_checks_module_and_endpoint_declaration() {
        let old: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.3" },
            "modules": [{ "name": "device", "enabled": true,
                "endpoints": ["GET /v1/models", "GET /v1/device"] }],
            "runtime": { "provider": { "kind": "real" } }
        })).unwrap();
        assert!(!endpoint_enabled(&old, "PUT", "/v1/default"), "老引擎没声明这条写端点");

        let new: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.3" },
            "modules": [{ "name": "device", "enabled": true,
                "endpoints": ["GET /v1/models", "PUT /v1/default"] }],
            "runtime": { "provider": { "kind": "real" } }
        })).unwrap();
        assert!(endpoint_enabled(&new, "PUT", "/v1/default"));
    }

    #[test]
    fn disabled_text_keeps_message_and_adds_code_hint() {
        assert_eq!(disabled_text(ReasonCode::NotImplemented, "服务端没做"), "服务端没做（服务端未提供）");
        assert_eq!(disabled_text(ReasonCode::DisabledByManifest, "随便"), "随便（发行版未启用）");
        assert_eq!(disabled_text(ReasonCode::Frozen, "随便"), "随便（已冻结）");
        assert!(disabled_text(ReasonCode::NeedsCredentials, "要 token").contains("设置"));
    }

    #[test]
    fn demo_badge_only_for_faux() {
        let mut c = caps();
        let real = nous_engine::types::Device {
            self_: None, origin: None, node: None, started_at: None, model: None,
            faux: None, data: None, catalog: None, available: vec![],
            extra: Default::default(),
        };
        assert!(!is_demo_mode(Some(&c), None), "real / 缺省不挂角标");
        assert!(!is_demo_mode(Some(&c), Some(&real)), "device 没说 faux 就不挂");

        c.runtime.provider.kind = "faux".into();
        assert!(is_demo_mode(Some(&c), None), "caps 说 faux，没有 device 时兜底");

        // 两个真相源冲突：device 优先（#15 判据 3）。
        let real_device = nous_engine::types::Device { faux: Some(false), ..real.clone() };
        assert!(!is_demo_mode(Some(&c), Some(&real_device)), "device.faux=false 压过 caps");
        let demo_device = nous_engine::types::Device { faux: Some(true), ..real };
        assert!(is_demo_mode(Some(&caps()), Some(&demo_device)), "device.faux=true 压过 caps real");
    }

    #[test]
    fn contract_major_mismatch_is_not_guessed() {
        let c = caps();
        // `#79`：客户端认的合同主版本是 2（`#156` 的 agent 块 + 快照九件）。
        assert_eq!(CLIENT_CONTRACT, 2, "客户端合同版本只在 `CLIENT_CONTRACT` 一处");
        assert!(!contract_mismatch(&c, 2));
        assert!(contract_mismatch(&c, 1), "旧引擎报 1 必须出横幅，不猜、不降级");
        assert!(contract_mismatch(&c, 3));
    }

    /// Desk#11 判据 3：presets 路径都归到 `Feature::Presets`，一条不多一条不少。
    /// 这张表是契约的影子：有人偷偷加路径，先红在这里。
    #[test]
    fn presets_gate_table_is_exactly_the_contract_routes() {
        const CONTRACT: &[(&str, &str)] = &[
            ("GET", "/v1/presets/{section}"),
            ("GET", "/v1/presets/{section}/{name}"),
            ("PUT", "/v1/presets/{section}/{name}"),
            ("DELETE", "/v1/presets/{section}/{name}"),
            ("PATCH", "/v1/presets/{section}/{name}"),
            ("POST", "/v1/presets/{section}/{name}/copy"),
            ("PUT", "/v1/presets/{section}/order"),
            ("GET", "/v1/presets/{section}/categories"),
            ("POST", "/v1/presets/{section}/categories"),
            ("POST", "/v1/presets/{section}/create"),
            ("POST", "/v1/presets/{section}/validate"),
            ("GET", "/v1/presets/{section}/{name}/revisions"),
            ("GET", "/v1/presets/{section}/{name}/revisions/{n}"),
            ("POST", "/v1/presets/{section}/{name}/rollback"),
            ("GET", "/v1/presets/model"),
        ];
        assert_eq!(CONTRACT.len(), 15);
        let c = caps();
        for &(method, path) in CONTRACT {
            assert_eq!(
                feature_for_path(method, path),
                Some(Feature::Presets),
                "{method} {path} 没归到 Presets",
            );
            assert_eq!(gate_for_path(&c, method, path), gate(&c, Feature::Presets));
        }
    }

    /// Desk#11 判据 2：客户端实际拼出的 presets 路径模板必须恰好是契约这几条。
    #[test]
    fn client_paths_have_exactly_the_presets_routes() {
        let got: Vec<_> = nous_engine::client_paths()
            .iter()
            .filter(|(_, p)| p.starts_with(concat!("v1/", "presets")))
            .map(|(m, p)| format!("{m} {p}"))
            .collect();
        let want: Vec<String> = [
            ("GET", "v1/presets/{section}"),
            ("GET", "v1/presets/{section}/{name}"),
            ("PUT", "v1/presets/{section}/{name}"),
            ("DELETE", "v1/presets/{section}/{name}"),
            ("PATCH", "v1/presets/{section}/{name}"),
            ("POST", "v1/presets/{section}/{name}/copy"),
            ("PUT", "v1/presets/{section}/order"),
            ("GET", "v1/presets/{section}/categories"),
            ("POST", "v1/presets/{section}/categories"),
            ("POST", "v1/presets/{section}/create"),
            ("POST", "v1/presets/{section}/validate"),
            ("GET", "v1/presets/{section}/{name}/revisions"),
            ("GET", "v1/presets/{section}/{name}/revisions/{n}"),
            ("POST", "v1/presets/{section}/{name}/rollback"),
            ("GET", "v1/presets/model"),
        ]
        .into_iter()
        .map(|(m, p)| format!("{m} {p}"))
        .collect();
        assert_eq!(got, want, "presets 路径表漂移：多一条少一条都算红");
    }

    /// Desk#14：运行时 `_routes` 对齐是纯集合比较；探针失败（空回包）不算漂移。
    #[test]
    fn route_drift_reports_missing_and_extra() {
        let client = ["GET /v1/sessions", "POST /v1/sessions/:id/pin"];
        let engine = [("GET", "/v1/sessions"), ("GET", "/v1/origins")];
        let (count, drift) = route_drift(&client, &engine);
        assert_eq!(count, 2);
        assert_eq!(drift.len(), 1, "客户端两条，引擎缺一条：{drift:?}");
        assert!(drift[0].contains("/v1/sessions/:id/pin"));

        let (count, drift) = route_drift(&["GET /v1/sessions"], &[]);
        assert_eq!(count, 0);
        assert!(drift.is_empty(), "探针失败 = 没抓到，不当成「引擎零路由」");
    }

    /// 引擎的路径参数模板要能匹配客户端的具体地址，否则每次连上都报一串假漂移。
    #[test]
    fn route_drift_understands_path_parameters() {
        let (count, drift) = route_drift(
            &["POST /v1/repos/extend/archive", "GET /v1/repos/extend/variants"],
            &[
                ("POST", "/v1/repos/:repo/archive"),
                ("GET", "/v1/repos/:repo/variants"),
            ],
        );
        assert_eq!(count, 2);
        assert!(drift.is_empty(), "带路径参数的路由不该报漂移：{drift:?}");

        let (_, drift) = route_drift(
            &["POST /v1/repos/extend/purge"],
            &[("POST", "/v1/repos/:repo/archive")],
        );
        assert_eq!(drift.len(), 1, "真没有的端点还得报");
    }

    /// Desk#37：发布历史 / 回滚这两条新路径归 `Feature::Triggers`。
    ///
    /// 前缀判定本来就盖住了它们（`v1/trigger-projects`），这条是**防漂移**：将来有人
    /// 把前缀改窄、或者在 `dead_paths` 里挪了行，回滚按钮会变成「未声明这个功能」
    /// 而灰掉 —— 那时这一条先红。
    #[test]
    fn history_and_rollback_paths_belong_to_triggers() {
        let c = caps();
        for (method, path) in [
            ("GET", "/v1/trigger-projects/history"),
            ("POST", "/v1/trigger-projects/rollback"),
            // Desk#65：流水账本走的是定义面老路径（`/v1/triggers/{code}/fires`），
            // 前缀是 `v1/triggers` 而不是 `v1/trigger-projects` —— 两个前缀都得盖住。
            ("GET", "/v1/triggers/repo-watch/fires"),
        ] {
            assert_eq!(
                feature_for_path(method, path),
                Some(Feature::Triggers),
                "{method} {path} 归属跑偏"
            );
            // 灰/不灰跟 Triggers 这整个功能面一致：模块没开就一起灰。
            assert_eq!(gate_for_path(&c, method, path), gate(&c, Feature::Triggers));
        }
    }

    /// Desk#40：试跑 `POST /v1/trigger-projects/test` 也归 `Feature::Triggers`。
    ///
    /// 前缀判定本来就盖住了它（`v1/trigger-projects`），这条是**防漂移**：将来有人
    /// 把前缀改窄、或者在 `dead_paths` 里挪了行，「试跑」入口会变成「未声明这个功能」
    /// 而灰掉 —— 那时这一条先红。
    #[test]
    fn trigger_test_path_belongs_to_triggers() {
        let c = caps();
        let (method, path) = ("POST", "/v1/trigger-projects/test");
        assert_eq!(
            feature_for_path(method, path),
            Some(Feature::Triggers),
            "{method} {path} 归属跑偏"
        );
        // 灰/不灰跟 Triggers 这整个功能面一致：模块没开就一起灰。
        assert_eq!(gate_for_path(&c, method, path), gate(&c, Feature::Triggers));
    }

    /// Desk#14：`feature_for_path` 的路径表必须从 `dead_paths.rs` 的活路由 +
    /// 死路径账本派生，不再维护第二份真相。
    #[test]
    fn path_table_is_derived_from_dead_paths_catalog() {
        for &(method, path) in crate::dead_paths::ENGINE_ROUTES {
            assert!(
                feature_for_path(method, path).is_some(),
                "活路由 {method} {path} 没进 capability 派生表"
            );
        }
        for entry in crate::dead_paths::DEAD_PATHS {
            // 私库 git 写（`presets/commit` 那两条）仍是 Nous#75 的等票端点，
            // 但**路径归属**现在按仓算（见 `repo_paths_map_to_the_owning_feature`）：
            // 归属 ≠ 可用，可不可用由 capabilities 的模块门控决定。
            if entry.path.starts_with("v1/repos/") {
                assert!(feature_for_path(entry.method, entry.path).is_some());
                continue;
            }
            assert!(
                feature_for_path(entry.method, entry.path).is_some(),
                "死路径账本里的 {method} {path} 没进 capability 派生表",
                method = entry.method,
                path = entry.path
            );
        }
        assert!(
            feature_for_path("GET", "/v1/extensions").is_some(),
            "extensions 虽不在夹具，仍要在能力表里灰掉，不能 Unknown"
        );
    }

    /// 判据 5：41 条调用路径一条都不许漏。这里列的是 client.rs 实际打出的路径模板。
    #[test]
    fn all_41_client_paths_are_mapped_to_a_feature() {
        const PATHS: &[(&str, &str)] = &[
            ("GET", "/v1/device"), ("GET", "/v1/models"), ("PUT", "/v1/default"), ("GET", "/v1/skills"),
            ("GET", "/v1/prompts"), ("GET", "/v1/extensions"), ("GET", "/v1/machines"),
            ("GET", "/v1/fs/dirs"), ("GET", "/v1/sessions"),
            ("GET", "/v1/sessions/:id/entries"), ("GET", "/v1/unread"),
            ("POST", "/v1/read/:id"), ("POST", "/v1/sessions/:id/fork"),
            ("POST", "/v1/sessions/:id/messages"), ("POST", "/v1/sessions/:id/abort"),
            ("POST", "/v1/sessions/:id/rename"), ("POST", "/v1/sessions/:id/archive"),
            ("GET", "/v1/archive"), ("POST", "/v1/archive/:id/restore"),
            ("POST", "/v1/sessions/:id/purge"), ("POST", "/v1/sessions"),
            ("POST", "/v1/sessions/:id/config"),
            ("GET", "/v1/presets/{section}"), ("GET", "/v1/presets/{section}/{name}"),
            ("PUT", "/v1/presets/{section}/{name}"), ("DELETE", "/v1/presets/{section}/{name}"),
            ("PATCH", "/v1/presets/{section}/{name}"), ("POST", "/v1/presets/{section}/{name}/copy"),
            ("PUT", "/v1/presets/{section}/order"), ("GET", "/v1/presets/{section}/categories"),
            ("GET", "/v1/presets/{section}/{name}/revisions"), ("GET", "/v1/presets/{section}/{name}/revisions/{n}"),
            ("POST", "/v1/presets/{section}/{name}/rollback"), ("GET", "/v1/presets/model"),
            ("GET", "/v1/combos/{section}"),
            ("PATCH", "/v1/combos/{section}/{name}"), ("GET", "/v1/triggers"),
            ("GET", "/v1/selection"), ("POST", "/v1/selection"),
            ("GET", "/v1/sessions/:id/events"),
            // 资源仓：resource_root 只给 skills / prompts / extensions 三种字面量。
            ("POST", "/v1/skills/create"), ("PUT", "/v1/skills/file"),
            ("POST", "/v1/skills/{op}"), ("POST", "/v1/skills/publish"),
            ("GET", "/v1/skills/files"), ("GET", "/v1/skills/file"),
            ("POST", "/v1/prompts/create"), ("PUT", "/v1/prompts/file"),
            ("POST", "/v1/prompts/{op}"), ("POST", "/v1/prompts/publish"),
            ("GET", "/v1/prompts/files"), ("GET", "/v1/prompts/file"),
            ("POST", "/v1/extensions/create"), ("PUT", "/v1/extensions/file"),
            ("POST", "/v1/extensions/{op}"), ("POST", "/v1/extensions/publish"),
            ("GET", "/v1/extensions/files"), ("GET", "/v1/extensions/file"),
        ];
        assert!(PATHS.len() >= 41, "清单本身不能缩水");
        for (method, path) in PATHS {
            assert!(feature_for_path(method, path).is_some(), "{method} {path} 没映射");
        }
    }

    /// Desk#63 / 08-B：「转附件」的门要两半 —— 引擎声明 + 客户端已接。
    ///
    /// Desk#73 起客户端这半已接（`CLIENT_ATTACHMENTS_READY = true`）：没连上 / 引擎没声明
    /// 仍然按不动、一行理由；引擎一声明就亮，背后是真上传。
    #[test]
    fn attachments_gate_needs_both_the_engine_and_the_client() {
        let declared: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "9.9.9" },
            "modules": [],
            "runtime": { "provider": { "configured": true } },
            "resources": { "upload": true }
        }))
        .unwrap();

        // ① 还没连上：不可用，且理由**不许**替引擎回答「有没有附件接口」。
        assert!(!attachments_enabled(None));
        assert_eq!(
            attachments_disabled_reason(None).as_deref(),
            Some("转附件：还没连上引擎（能力表还没拉回来）")
        );

        // ② 连上了、引擎没声明（老引擎）：走 `disabled_text` 的同一套通道。
        let plain = caps();
        assert!(!attachments_enabled(Some(&plain)));
        assert_eq!(
            attachments_disabled_reason(Some(&plain)).as_deref(),
            Some("转附件：引擎没有 POST /v1/resources（服务端未提供）")
        );

        // ③ 引擎声明了 + 客户端已接（Desk#73）：两半都成立才开，且开了不给理由。
        assert!(attachments_enabled(Some(&declared)));
        assert_eq!(attachments_disabled_reason(Some(&declared)), None);
    }

    /// 附件这一条**没有引擎模块**，所以不许混进 `Feature::ALL`（插件页按它判
    /// 「已登记 / 未登记」）；但 `Feature` 该给的标签 / 探针路径一样不缺。
    #[test]
    fn attachments_is_a_feature_without_an_engine_module() {
        assert!(
            !Feature::ALL.contains(&Feature::Attachments),
            "附件没有引擎模块：进 ALL 会让插件页凭空多一行"
        );
        assert_eq!(module_feature("resources"), None, "内核没有 resources 模块");
        assert_eq!(Feature::Attachments.label(), "附件");
        assert_eq!(Feature::Attachments.module_name(), "Sessions");
        assert_eq!(
            module_feature("Sessions"),
            Some(Feature::Sessions),
            "D7：附件跟 Sessions 后不许把 Sessions 抢走"
        );
        assert_eq!(module_feature("resources"), None);
        assert_eq!(
            Feature::Attachments.probe_path(),
            ("POST", "v1/resources"),
            "探针路径就是内核那条还没落的端点"
        );
        assert_eq!(
            feature_for_path("POST", "/v1/resources"),
            Some(Feature::Attachments),
            "将来把它登记进 ENGINE_ROUTES 时，路径归属得先在这儿"
        );
        // 模块门这条对它是 `Unknown`（不可用）——不猜。
        assert_eq!(gate(&caps(), Feature::Attachments), Gate::Unknown);
    }

    /// 结构断言（AGENTS「能力判定只有一处」）：附件那条门的 UI 消费口只有
    /// `disabled_reason()` 一个；`Desktop::attach_disabled_reason` 那条第二出口已删。
    #[test]
    fn the_attachment_gate_has_exactly_one_ui_entry_point() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("app.rs");
        let src = std::fs::read_to_string(&path).unwrap();
        assert!(
            src.contains("self.disabled_reason(crate::capability::Feature::Attachments)"),
            "app.rs 该消费 `disabled_reason(Feature::Attachments)`"
        );
        assert!(
            !src.contains("attach_disabled_reason"),
            "第二个人口还在：理由与判定都该走 `disabled_reason()`"
        );
    }

    // ── #79：agent 面的能力门 ─────────────────────────────────────────

    /// 带 `agent` 块的 capabilities。`features` 可以整块替换成别的样子。
    fn caps_with_agent(features: serde_json::Value) -> Capabilities {
        serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.50" },
            "modules": [{ "name": "Sessions", "enabled": true, "endpoints": [] }],
            "runtime": { "provider": { "configured": true, "kind": "real" } },
            "agent": {
                "contract": 2,
                "snapshot": { "cut": "seq", "fields": ["session", "live", "tasks"] },
                "events": {
                    "identity": ["sessionId", "seq", "taskId", "callId"],
                    "runIdentity": "live.run.taskId",
                    "seq": { "last": "seq", "first": "seqFrom", "gapsAreLossless": true },
                    "slowConsumer": "disconnect"
                },
                "features": features,
                "whenBusy": {
                    "accepted": ["queue", "interrupt", "followUp"],
                    "aliases": { "followUp": "queue" },
                    "unsupported": ["steer", "reject"]
                }
            }
        }))
        .unwrap()
    }

    /// 没有 `agent` 块的 capabilities（老引擎形状：一律不可用，不猜）。
    fn caps_without_agent() -> Capabilities {
        serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.50" },
            "modules": [{ "name": "Sessions", "enabled": true, "endpoints": [] }],
            "runtime": { "provider": { "configured": true, "kind": "real" } },
        }))
        .unwrap()
    }

    /// 引擎报的那份 `agent` 块（`#156` 的 0.1.50 现抓值）。逐格判：声明 `true` 的亮，
    /// 声明 `false` 的灰 —— **一个都不许靠「模块开着」蒙过去**。
    #[test]
    fn agent_gate_follows_the_declaration_not_the_module() {
        let caps = caps_with_agent(serde_json::json!({
            "signals": true,
            "approvals": false,
            "steer": false,
            "followUp": true,
            "reset": false,
            "handoff": false,
            "compaction": { "configure": true, "manual": false, "auto": false, "triggers": [] },
            "nestedTools": { "snapshot": true, "events": false },
            "backgroundTasks": { "observe": true, "signal": true, "abort": false }
        }));
        for (feature, expected) in [
            (Feature::Signals, true),
            (Feature::Approvals, false),
            (Feature::Steer, false),
            (Feature::FollowUp, true),
            (Feature::Reset, false),
            (Feature::Handoff, false),
            (Feature::Compaction, true), // configure=true 就算这一项可用
            (Feature::NestedTools, true), // snapshot=true
            (Feature::BackgroundTasks, true), // observe/signal
        ] {
            let gate = agent_gate(&caps, feature);
            assert_eq!(
                matches!(gate, Gate::Enabled),
                expected,
                "{feature:?} 该{}（声明是这份，模块开着不算数）",
                if expected { "亮" } else { "灰" }
            );
        }
    }

    /// Desk-A5（#84）：显式后台停止单独判 `backgroundTasks.abort` —— observe /
    /// signal 亮着**不代表**能停（三件是分开的值，整项门不许当 truthy）；
    /// 没有 `agent` 块（老引擎）一律 false，不猜。
    #[test]
    fn background_tasks_abort_is_its_own_switch() {
        let caps = caps_with_agent(serde_json::json!({
            "backgroundTasks": { "observe": true, "signal": true, "abort": false }
        }));
        assert!(!background_tasks_abort_enabled(&caps), "看得见 / 投得进 ≠ 停得掉");
        assert!(matches!(
            agent_gate(&caps, Feature::BackgroundTasks),
            Gate::Enabled
        ), "整项门照旧（有一件能用）");

        let caps = caps_with_agent(serde_json::json!({
            "backgroundTasks": { "observe": true, "signal": true, "abort": true }
        }));
        assert!(background_tasks_abort_enabled(&caps), "abort 单独亮了");

        let caps = caps_with_agent(serde_json::json!({}));
        assert!(!background_tasks_abort_enabled(&caps), "没声明 = 不行，不猜");
        // 老引擎（没有 agent 块）：`agent()` 是 None → 一律 false。
        assert!(!background_tasks_abort_enabled(&caps_without_agent()));
    }

    /// 压缩对象**不许当 truthy**：三件全 false 就是不可用。
    #[test]
    fn compaction_object_is_not_truthy() {
        let caps = caps_with_agent(serde_json::json!({
            "compaction": { "configure": false, "manual": false, "auto": false, "triggers": [] }
        }));
        assert_eq!(agent_gate(&caps, Feature::Compaction), Gate::Unknown);
        // 手动那一件单独翻成 true 就够（不必 configure）。
        let caps = caps_with_agent(serde_json::json!({
            "compaction": { "configure": false, "manual": true, "auto": false, "triggers": ["manual"] }
        }));
        assert_eq!(agent_gate(&caps, Feature::Compaction), Gate::Enabled);
    }

    /// Desk-A7（#86）：压缩三件**各读各的**（decisions 2026-12-03 预告的「每一件的
    /// 细分值 UI 单独读」）。入口灰不灰按声明：
    /// - 手动入口看 `manual`（今天部署引擎 false → 灰）；
    /// - 设置页看 `configure`（true → 会话设置那一半能写）；
    /// - 自动看 `auto`（阈值 / 后台 / 溢出由引擎触发，Desk 只观察）。
    /// 整项门（任意一件）不变，分件门不许互相冒充。
    #[test]
    fn compaction_pieces_are_read_separately() {
        // 今天部署的形状：configure=true，manual/auto=false。
        let caps = caps_with_agent(serde_json::json!({
            "compaction": { "configure": true, "manual": false, "auto": false, "triggers": [] }
        }));
        assert!(compaction_configure_enabled(&caps), "设置页那一半能写");
        assert!(!compaction_manual_enabled(&caps), "手动入口灰（引擎没声明）");
        assert!(!compaction_auto_enabled(&caps), "自动没声明");
        assert!(matches!(agent_gate(&caps, Feature::Compaction), Gate::Enabled));

        // manual 单独翻 true：入口亮，设置页照旧（configure 还是 false）。
        let caps = caps_with_agent(serde_json::json!({
            "compaction": { "configure": false, "manual": true, "auto": false, "triggers": ["manual"] }
        }));
        assert!(compaction_manual_enabled(&caps));
        assert!(!compaction_configure_enabled(&caps), "manual 亮不代表设置页能写");

        // 三件全亮。
        let caps = caps_with_agent(serde_json::json!({
            "compaction": { "configure": true, "manual": true, "auto": true, "triggers": ["threshold", "overflow", "manual"] }
        }));
        assert!(compaction_configure_enabled(&caps));
        assert!(compaction_manual_enabled(&caps));
        assert!(compaction_auto_enabled(&caps));

        // 没声明 / 老引擎：一律 false，不猜。
        assert!(!compaction_manual_enabled(&caps_with_agent(serde_json::json!({}))));
        assert!(!compaction_configure_enabled(&caps_with_agent(serde_json::json!({}))));
        assert!(!compaction_auto_enabled(&caps_with_agent(serde_json::json!({}))));
        assert!(!compaction_manual_enabled(&caps_without_agent()));
        assert!(!compaction_configure_enabled(&caps_without_agent()));
        assert!(!compaction_auto_enabled(&caps_without_agent()));

        // `Sessions` 模块关着：agent 块在也没用（端点全在 Sessions 行）。
        let mut caps = caps_with_agent(serde_json::json!({
            "compaction": { "configure": true, "manual": true, "auto": true, "triggers": [] }
        }));
        caps.modules = vec![serde_json::from_value(serde_json::json!({
            "name": "Sessions", "enabled": false, "endpoints": [],
            "reason": { "code": "off", "message": "模块关了" }
        })).unwrap()];
        assert!(!compaction_manual_enabled(&caps), "模块关着 = 一件都不亮");
        assert!(!compaction_configure_enabled(&caps));
        assert!(!compaction_auto_enabled(&caps));
    }

    /// 嵌套工具的 `events` 与 `snapshot` 是两件事：只有 snapshot 时「看得见」成立，
    /// 事件那一半仍不可用（`nested_tools().events == false`）。
    #[test]
    fn nested_tools_split_snapshot_and_events() {
        let caps = caps_with_agent(serde_json::json!({
            "nestedTools": { "snapshot": true, "events": false }
        }));
        assert_eq!(agent_gate(&caps, Feature::NestedTools), Gate::Enabled);
        let agent = caps.agent().expect("agent 块");
        assert!(agent.nested_tools().snapshot);
        assert!(!agent.nested_tools().events, "事件那一半还没接，不许说能用");
    }

    /// 老引擎没有 `agent` 块：**十项全部不可用**（不许猜成「大概能用」）。
    #[test]
    fn missing_agent_block_disables_everything() {
        let caps: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 1,
            "server": { "name": "nous", "version": "0.1.21" },
            "modules": [{ "name": "Sessions", "enabled": true, "endpoints": [] }],
            "runtime": { "provider": { "configured": true } }
        }))
        .unwrap();
        assert!(caps.agent().is_none(), "老引擎没有这一块");
        for feature in Feature::AGENT {
            assert_eq!(
                agent_gate(&caps, *feature),
                Gate::Unknown,
                "{feature:?} 在没有 agent 块时必须不可用"
            );
        }
    }

    /// `Sessions` 模块关着时，agent 能力一项都不该亮 —— 它的端点全在 Sessions 行。
    #[test]
    fn sessions_module_off_greys_every_agent_feature() {
        let caps: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.50" },
            "modules": [{
                "name": "Sessions", "enabled": false,
                "reason": { "code": "frozen", "message": "会话模块已冻结" }
            }],
            "runtime": { "provider": { "configured": true } },
            "agent": { "features": { "signals": true, "followUp": true } }
        }))
        .unwrap();
        for feature in Feature::AGENT {
            match agent_gate(&caps, *feature) {
                Gate::Disabled { code, reason } => {
                    assert_eq!(code, ReasonCode::Frozen, "{feature:?}");
                    assert_eq!(reason.message, "会话模块已冻结", "理由取自模块声明原文");
                }
                other => panic!("{feature:?} 该跟着 Sessions 灰掉，实际 {other:?}"),
            }
        }
    }

    /// 删掉一条声明，对应入口必须变灰（#79 判据：**声明是唯一开关**）。
    #[test]
    fn deleting_a_declaration_greys_the_entry() {
        let full = serde_json::json!({ "signals": true });
        assert_eq!(
            agent_gate(&caps_with_agent(full), Feature::Signals),
            Gate::Enabled
        );
        // 删掉整条声明。
        let gone = serde_json::json!({});
        assert_eq!(
            agent_gate(&caps_with_agent(gone), Feature::Signals),
            Gate::Unknown,
            "声明删了就灰 —— 不许「大概还在」"
        );
    }

    /// `whenBusy` 的三个清单都是封闭的：`followUp` 是别名，`steer` / `reject` 明确不支持。
    #[test]
    fn when_busy_lists_are_closed() {
        let caps = caps_with_agent(serde_json::json!({ "signals": true }));
        let agent = caps.agent().expect("agent 块");
        for accepted in ["queue", "interrupt", "followUp"] {
            assert!(agent.accepts_when_busy(accepted), "{accepted} 该收");
        }
        assert_eq!(agent.when_busy_alias("followUp"), Some("queue"));
        let when_busy = agent.when_busy.as_ref().unwrap();
        assert!(when_busy.is_unsupported("steer"));
        assert!(when_busy.is_unsupported("reject"));
        assert!(!when_busy.is_unsupported("followUp"));
    }

    /// 快照切点 / 慢消费者策略：两个判据各一条，别让「引擎没声明」被读成「是」。
    #[test]
    fn snapshot_cut_and_slow_consumer_follow_the_declaration() {
        let caps = caps_with_agent(serde_json::json!({ "signals": true }));
        let agent = caps.agent().expect("agent 块");
        assert!(agent.snapshot_cut_is_seq());
        assert!(agent.slow_consumer_disconnects());
        // 老引擎没有这两条 → false（不是「默认是」）。
        let absent = nous_engine::AgentCapabilities::absent();
        assert!(!absent.snapshot_cut_is_seq());
        assert!(!absent.slow_consumer_disconnects());
        assert!(!absent.signals(), "没声明就是不可用");
    }

    /// `v1/tasks/{id}/signal` 归**能力级**的 `Signals` 门，不归 `Sessions` 模块门。
    #[test]
    fn signal_paths_belong_to_the_signals_feature() {
        assert_eq!(
            feature_for_path("POST", "/v1/tasks/{id}/signal"),
            Some(Feature::Signals)
        );
        assert_eq!(
            feature_for_path("POST", "/v1/tasks/73/signal"),
            Some(Feature::Signals),
            "拼好的具体路径也得归 Signals"
        );
        // 会话面没被顺手带走。
        assert_eq!(
            feature_for_path("GET", "/v1/sessions"),
            Some(Feature::Sessions)
        );
    }

    /// 按**路径**判的那个入口也必须走 `agent_gate`：signal 那条路径归
    /// `Feature::Signals`，而它的声明不在模块 `enabled` 里。少了分派的话，
    /// `gate_for_path` / `dead_path_disabled_reason` / `endpoint_enabled` 三条
    /// 全都会永远说「服务端未声明」—— 哪怕引擎明明白白声明了 `signals: true`。
    #[test]
    fn path_level_gates_dispatch_to_the_agent_block() {
        let caps = caps_with_agent(serde_json::json!({
            "signals": true,
            "backgroundTasks": { "observe": true, "signal": true, "abort": false }
        }));
        // 直接按路径：引擎声明了 → 可用。
        assert_eq!(
            gate_for_path(&caps, "POST", "/v1/tasks/73/signal"),
            Gate::Enabled,
            "signal 路径该按 agent 块判，不是按模块 enabled 判"
        );
        assert_eq!(dead_path_disabled_reason(Some(&caps), "v1/tasks/73/signal"), None);
        // 引擎没声明 → 灰 + 一句「服务端未声明这个功能」（不许自编理由）。
        let caps = caps_with_agent(serde_json::json!({}));
        assert_eq!(
            gate_for_path(&caps, "POST", "/v1/tasks/73/signal"),
            Gate::Unknown
        );
        assert_eq!(
            dead_path_disabled_reason(Some(&caps), "v1/tasks/73/signal").as_deref(),
            Some("服务端未声明这个功能（服务端未声明）"),
            "理由仍然只从一条通道出去"
        );
        // 页面级那条路径没被这次分派带偏：`v1/sessions` 还是模块门。
        assert_eq!(
            gate_for_path(&caps, "GET", "/v1/sessions"),
            Gate::Enabled,
            "Sessions 模块开着（caps_with_agent 里就是 enabled）"
        );
    }

    /// Desk-A6R1（#93）：上下文**条目级排除**走能力级门 —— 读
    /// `agent.features.contextExclusions`，不是 Sessions 模块门。
    ///
    /// 三条正交的判据：
    /// 1. 声明 `true` 才亮、`false` / 没声明都灰（缺省即否）；
    /// 2. **按路径**判的入口（`gate_for_path` / `dead_path_disabled_reason` /
    ///    `endpoint_enabled`）必须走到这条门 —— `agent_gate` 的 `match` 有一个
    ///    `other =>` catch-all，漏了它**编译不会红**，只会永远判 `Unknown`；
    /// 3. `probe_path` 归回自己（探针路径就是这条端点，不是 messages / events）。
    #[test]
    fn context_exclusions_gate_follows_the_declaration() {
        let path = "/v1/sessions/7/context/exclusions";
        let template = "/v1/sessions/{id}/context/exclusions";

        let on = caps_with_agent(serde_json::json!({ "contextExclusions": true }));
        assert_eq!(
            agent_gate(&on, Feature::ContextExclusions),
            Gate::Enabled,
            "引擎声明 true → 亮"
        );
        assert_eq!(
            feature_for_path("POST", path),
            Some(Feature::ContextExclusions),
            "这条路径归能力级门，不归 Sessions 模块门"
        );
        assert_eq!(
            feature_for_path("POST", template),
            Some(Feature::ContextExclusions),
            "模板与拼好的具体路径必须同一个答案"
        );
        assert_eq!(
            gate_for_path(&on, "POST", path),
            Gate::Enabled,
            "按路径的入口也走 agent_gate（少了分派就永远 Unknown）"
        );
        assert_eq!(dead_path_disabled_reason(Some(&on), path.trim_start_matches('/')), None);

        // 声明 false / 没声明：灰，理由是引擎那句统一文案（客户端不编）。
        for features in [serde_json::json!({ "contextExclusions": false }), serde_json::json!({})] {
            let off = caps_with_agent(features);
            assert_eq!(
                agent_gate(&off, Feature::ContextExclusions),
                Gate::Unknown,
                "没声明 / 声明 false 都是不可用"
            );
            assert_eq!(
                agent_gate_reason(&off, Feature::ContextExclusions).as_deref(),
                Some("服务端未声明这个功能（服务端未声明）"),
                "理由只从一条通道出去"
            );
            assert_eq!(gate_for_path(&off, "POST", path), Gate::Unknown);
        }

        // 老引擎（没有 agent 块）：一律不可用。
        assert_eq!(
            agent_gate(&caps_without_agent(), Feature::ContextExclusions),
            Gate::Unknown
        );
        // Sessions 模块关着：能力再声明也不亮（端点全在 Sessions 行）。
        let mut closed = caps_with_agent(serde_json::json!({ "contextExclusions": true }));
        closed.modules = vec![serde_json::from_value(serde_json::json!({
            "name": "Sessions", "enabled": false, "endpoints": [],
            "reason": { "code": "frozen", "message": "会话模块已冻结" }
        }))
        .unwrap()];
        assert!(matches!(
            agent_gate(&closed, Feature::ContextExclusions),
            Gate::Disabled { .. }
        ));

        // 探针路径必须归回自己（否则「客户端认得但引擎没有」那条漂移检查会认错门）。
        let (method, probe) = Feature::ContextExclusions.probe_path();
        assert_eq!(method, "POST");
        assert_eq!(
            feature_for_path(method, probe),
            Some(Feature::ContextExclusions),
            "probe_path 与 feature_for_path 必须对得上：{method} {probe}"
        );
    }

    /// `Feature::AGENT` 与 `Feature::ALL` 互不重叠：页面级与能力级是两层，混在一起
    /// 插件页会凭空多十行、`module_feature` 也会开始抢 `Sessions`。
    #[test]
    fn agent_features_are_not_page_features() {
        assert_eq!(Feature::AGENT.len(), 10, "九项（#79）+ 上下文排除（Desk-A6R1 #93）");
        for feature in Feature::AGENT {
            assert!(feature.is_agent(), "{feature:?} 该算 agent 面");
            assert!(
                !Feature::ALL.contains(feature),
                "{feature:?} 不该进 Feature::ALL（那是页面级）"
            );
        }
        assert!(!Feature::Sessions.is_agent());
        assert!(!Feature::Attachments.is_agent(), "附件是两半门，不是 agent 面");
        // 没有 `agent` 面的模块名能骗过 `module_feature`。
        assert_eq!(module_feature("Sessions"), Some(Feature::Sessions));
    }

    /// 整份 `agent` 块（含 `extensions`）的 caps 工厂：`caps_with_agent` 只换 features，
    /// Desk-A9 的 `agent.extensions` 消费口要单独造一份。
    fn caps_with_agent_block(agent: serde_json::Value) -> Capabilities {
        serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.50" },
            "modules": [{ "name": "Sessions", "enabled": true, "endpoints": [] }],
            "runtime": { "provider": { "configured": true, "kind": "real" } },
            "agent": agent,
        }))
        .unwrap()
    }

    fn item(name: &str, protocol: Option<u32>) -> ExtItem {
        let mut extra = std::collections::HashMap::new();
        if let Some(p) = protocol {
            extra.insert("protocol".to_string(), serde_json::json!(p));
        }
        ExtItem {
            name: name.to_string(),
            version: String::new(),
            kind: "native".to_string(),
            category: None,
            summary: None,
            loaded: true,
            core: false,
            pid: None,
            state: Some("running".to_string()),
            error: None,
            draft: None,
            extra,
        }
    }

    /// Desk-A9 判据 1：PROTOCOL 3 扩展在只支持 4 的内核上**显示需重编**，
    /// 不能假装 hooks 可用；两边都声明了才判，缺一边不猜。
    #[test]
    fn protocol_three_extension_on_kernel_four_needs_rebuild() {
        let caps = caps_with_agent_block(serde_json::json!({
            "contract": 2,
            "extensions": {
                "protocol": 4,
                "stateDocument": "pi.ext",
                "reload": true,
                "probe": true,
                "registryRefresh": "reload"
            }
        }));
        assert_eq!(extension_protocol(&caps), Some(4));
        // 判据 1 的正样本：内核 4、扩展 3 → 需重编。
        assert_eq!(
            extension_protocol_compatible(&caps, &item("weather", Some(3))),
            Some(false)
        );
        assert!(extension_rebuild_reason(&caps, &item("weather", Some(3))).is_some());
        // 同代：4 对 4 → 不用重编。
        assert_eq!(
            extension_protocol_compatible(&caps, &item("nous", Some(4))),
            Some(true)
        );
        assert_eq!(extension_rebuild_reason(&caps, &item("nous", Some(4))), None);
        // 扩展自己没声明协议：不判（不许拿「没写」猜成 3）。
        assert_eq!(
            extension_protocol_compatible(&caps, &item("silent", None)),
            None
        );
        assert_eq!(extension_rebuild_reason(&caps, &item("silent", None)), None);
    }

    /// 内核没声明协议版本（老引擎 / 加法键还没给）：一律 `None` —— 兼容、不兼容
    /// 都不说。判据 7 的另一半：「老协议探针结果不误报新能力通过」。
    #[test]
    fn undeclared_kernel_protocol_is_never_guessed() {
        let caps = caps_with_agent_block(serde_json::json!({}));
        assert_eq!(extension_protocol(&caps), None);
        for item_protocol in [Some(3), Some(4)] {
            assert_eq!(
                extension_protocol_compatible(&caps, &item("weather", item_protocol)),
                None,
                "内核没声明时，扩展声明 {:?} 也不猜",
                item_protocol
            );
        }
        // 声明面：registryRefresh / reload / probe 缺省即否。
        assert_eq!(extension_registry_refresh(&caps), None);
        assert!(!extensions_reload_declared(&caps));
        assert!(!extensions_probe_declared(&caps));
    }

    /// `agent.extensions` 的声明面照单全收（`registryRefresh` 是字符串，其余是布尔）。
    #[test]
    fn agent_extensions_declarations_are_read_verbatim() {
        let caps = caps_with_agent_block(serde_json::json!({
            "extensions": {
                "protocol": 4,
                "stateDocument": "pi.ext",
                "reload": true,
                "probe": false,
                "registryRefresh": "reload",
                "future": "x"
            }
        }));
        assert_eq!(extension_protocol(&caps), Some(4));
        assert_eq!(
            extension_registry_refresh(&caps),
            Some("reload".to_string())
        );
        assert!(extensions_reload_declared(&caps));
        assert!(!extensions_probe_declared(&caps));
    }

    // ── #107：多库四门（`capabilities.databases`）────────────────────

    /// 新引擎的一格：`Data_Databases` 模块开着 + `databases` 整块。
    fn caps_with_databases(databases: serde_json::Value) -> Capabilities {
        serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.60" },
            "modules": [{
                "name": "Data_Databases",
                "enabled": true,
                "endpoints": [
                    "GET /v1/databases",
                    "POST /v1/databases",
                    "PATCH /v1/databases/:db",
                    "DELETE /v1/databases/:db",
                ],
            }],
            "runtime": { "provider": { "kind": "real" } },
            "databases": databases,
        }))
        .unwrap()
    }

    /// 旧引擎的形状：模块在（或不在）+ **没有** `databases` 键。
    fn caps_without_databases(keep_module: bool) -> Capabilities {
        let mut body = serde_json::json!({
            "contract": 1,
            "server": { "name": "nous", "version": "0.1.45" },
            "modules": [{ "name": "Sessions", "enabled": true, "endpoints": [] }],
            "runtime": { "provider": { "kind": "real" } },
        });
        if keep_module {
            body["modules"].as_array_mut().unwrap().push(serde_json::json!({
                "name": "Data_Databases",
                "enabled": true,
                "endpoints": ["GET /v1/databases"],
            }));
        }
        serde_json::from_value(body).unwrap()
    }

    /// 新引擎：四门各自读自己的 `enabled` / `reason`，谁也不顶替谁。
    ///
    /// 这是「列库能、改名不能」这种真实组合的回归 —— 拿 list 的结论当四门的
    /// truthy（或把整块当 truthy）会让删库按钮亮着、点下去 409/404。
    #[test]
    fn databases_four_gates_follow_their_own_declaration() {
        let all_on = caps_with_databases(serde_json::json!({
            "list": { "enabled": true },
            "create": { "enabled": true },
            "rename": { "enabled": true },
            "delete": { "enabled": true },
        }));
        for feature in Feature::DATABASES {
            assert_eq!(
                databases_gate(&all_on, *feature),
                Gate::Enabled,
                "{feature:?} 四门全开时必须可用"
            );
            // 分派与按路径两条都到同一个结论。
            assert_eq!(gate_feature(&all_on, *feature), Gate::Enabled);
            assert_eq!(gate(&all_on, *feature), Gate::Enabled);
            assert!(databases_enabled(&all_on, *feature));
            assert_eq!(databases_disabled_reason(Some(&all_on), *feature), None);
        }
        // 探针全部是本功能面自己的那条端点。
        for feature in Feature::DATABASES {
            let (method, path) = feature.probe_path();
            assert_eq!(
                feature_for_path(method, path),
                Some(*feature),
                "探针 {method} {path} 没归回 {feature:?}"
            );
            assert!(
                endpoint_enabled(&all_on, method, path),
                "{method} {path} 引擎声明了，必须算可用"
            );
        }

        // 改名关着、其余开着：只有改名灰，理由是引擎那句原文。
        let rename_off = caps_with_databases(serde_json::json!({
            "list": { "enabled": true },
            "create": { "enabled": true },
            "rename": { "enabled": false, "reason": "库改名要等它静下来" },
            "delete": { "enabled": true },
        }));
        assert_eq!(
            databases_gate(&rename_off, Feature::DatabasesRename),
            Gate::DisabledText {
                code: ReasonCode::NotImplemented,
                message: "库改名要等它静下来".to_string(),
            }
        );
        assert!(!databases_enabled(&rename_off, Feature::DatabasesRename));
        assert_eq!(
            databases_disabled_reason(Some(&rename_off), Feature::DatabasesRename).as_deref(),
            Some("库改名要等它静下来（服务端未提供）"),
            "正文逐字是引擎的 reason，只按 code 加前缀"
        );
        for feature in [
            Feature::DatabasesList,
            Feature::DatabasesCreate,
            Feature::DatabasesDelete,
        ] {
            assert_eq!(
                databases_gate(&rename_off, feature),
                Gate::Enabled,
                "别的门关掉不许连带 {feature:?}"
            );
        }
        // 按路径判也认得这一门：`PATCH /v1/databases/{db}` → 改名门。
        assert!(matches!(
            gate_for_path(&rename_off, "PATCH", "/v1/databases/work"),
            Gate::DisabledText { .. }
        ));
        assert_eq!(
            endpoint_disabled_reason(&rename_off, "PATCH", "v1/databases/{db}").as_deref(),
            Some("库改名要等它静下来（服务端未提供）")
        );
    }

    /// 旧引擎（`capabilities.databases` 整个键都没有）：**四门全灰 + 理由逐字**
    /// 「引擎版本不支持多库」。不许从 `/v1/databases*` 的 404 反推。
    ///
    /// 两半都要拦：`feature_enabled`（鼠标挂不挂点击）与键盘 Action 拿的是**同一个**
    /// 结论（`feature_gate` → `gate_feature`），所以这里钉的就是两处共用的分派。
    #[test]
    fn old_engine_without_databases_greys_four_gates_with_the_verbatim_reason() {
        // ① 旧引擎真的没有这个模块、也没有这个键。
        let old = caps_without_databases(false);
        assert!(old.databases().is_none(), "能力位缺失，不是四门 false");
        for feature in Feature::DATABASES {
            assert_eq!(databases_gate(&old, *feature), Gate::Unknown);
            assert_eq!(gate_feature(&old, *feature), Gate::Unknown);
            assert!(
                !matches!(gate_feature(&old, *feature), Gate::Enabled),
                "灰掉 = `feature_enabled` 为 false（点击不挂、键盘 Action 早退）"
            );
            assert_eq!(
                databases_disabled_reason(Some(&old), *feature).as_deref(),
                Some(DATABASES_UNSUPPORTED),
                "理由必须逐字「引擎版本不支持多库」"
            );
            // 按路径那两条出口说同一句话（设置页 / `≡ 更多` 各一行都读它）。
            let (method, path) = feature.probe_path();
            assert_eq!(
                endpoint_disabled_reason(&old, method, path).as_deref(),
                Some(DATABASES_UNSUPPORTED)
            );
        }
        assert_eq!(DATABASES_UNSUPPORTED, "引擎版本不支持多库");

        // ② 模块在、能力位仍然缺：结论一样 —— 位缺失就是「不支持」，不许拿模块
        //    enabled 替它回答。
        let module_only = caps_without_databases(true);
        for feature in Feature::DATABASES {
            assert_eq!(databases_gate(&module_only, *feature), Gate::Unknown);
            assert_eq!(
                databases_disabled_reason(Some(&module_only), *feature).as_deref(),
                Some(DATABASES_UNSUPPORTED)
            );
        }

        // ③ 还没连上引擎（能力表没拉回来）：不替引擎回答「有没有」。
        assert_eq!(
            databases_disabled_reason(None, Feature::DatabasesList).as_deref(),
            Some("多库：还没连上引擎（能力表还没拉回来）")
        );
    }

    /// 库清单四门**不是**页面级功能面：`Feature::ALL` 是一模块一面的表。
    /// 四门共用一个模块（`Data_Databases`），只能靠 `module_feature` 的单独一轮解析。
    #[test]
    fn databases_features_share_one_module_and_stay_out_of_all() {
        assert_eq!(Feature::DATABASES.len(), 4);
        for feature in Feature::DATABASES {
            assert!(feature.is_databases(), "{feature:?} 该算库清单四门");
            assert!(!feature.is_agent(), "{feature:?} 不是 agent 面");
            assert!(
                !Feature::ALL.contains(feature),
                "{feature:?} 不许进 Feature::ALL（四个变体一个模块，会抢 `module_feature`）"
            );
            assert_eq!(feature.module_name(), "Data_Databases");
            assert!(feature.probe_path().1.starts_with("v1/databases"));
        }
        // 一个模块只解出一个代表项（第一门），四门各自的差别从能力位读。
        assert_eq!(
            module_feature("Data_Databases"),
            Some(Feature::DatabasesList)
        );
        assert_eq!(
            module_feature("databases"),
            None,
            "引擎报的是全名 `Data_Databases`；短名没登记就是没登记（不猜）"
        );
        // 其它模块不许被这四门偷走。
        assert_eq!(module_feature("Sessions"), Some(Feature::Sessions));
        // 标签是四个动词，不是四个页面名。
        assert_eq!(Feature::DatabasesList.label(), "列库");
        assert_eq!(Feature::DatabasesCreate.label(), "建库");
        assert_eq!(Feature::DatabasesRename.label(), "改名");
        assert_eq!(Feature::DatabasesDelete.label(), "删库");
    }

    /// 路径归属：`/v1/databases*` 归库清单四门，**不落进 Sessions**；
    /// 而库维度（scoped）的 `…/{db}/sessions` 仍归原来的功能面。
    #[test]
    fn databases_paths_belong_to_the_four_gates_and_scoped_paths_keep_their_feature() {
        // 本体：同一条路径按方法分四门。
        assert_eq!(feature_for_path("GET", "/v1/databases"), Some(Feature::DatabasesList));
        assert_eq!(feature_for_path("POST", "/v1/databases"), Some(Feature::DatabasesCreate));
        for method in ["PATCH", "DELETE"] {
            assert_eq!(
                feature_for_path(method, "/v1/databases/work"),
                Some(if method == "PATCH" {
                    Feature::DatabasesRename
                } else {
                    Feature::DatabasesDelete
                }),
                "{method} /v1/databases/work 归属跑偏"
            );
            assert_eq!(
                feature_for_path(method, "/v1/databases/{db}"),
                Some(if method == "PATCH" {
                    Feature::DatabasesRename
                } else {
                    Feature::DatabasesDelete
                }),
                "{method} 模板与拼好的路径必须同一个答案"
            );
        }
        // 绝不落进会话面。
        for (method, path) in [("GET", "/v1/databases"), ("POST", "/v1/databases"), ("PATCH", "/v1/databases/work")] {
            assert_ne!(
                feature_for_path(method, path),
                Some(Feature::Sessions),
                "{method} {path} 不许被「其余归会话面」吞掉"
            );
        }
        // 库维度（scoped）路径：#177 的 `/v1/databases/<db>/...` 是原路径的另一种写法，
        // 归属要与原路径一致 —— 它们不是「库清单」那条面。
        for (method, path, want) in [
            ("GET", "/v1/databases/work/sessions", Feature::Sessions),
            ("GET", "/v1/databases/work/sessions/7/entries", Feature::Sessions),
            ("POST", "/v1/databases/work/sessions/7/messages", Feature::Sessions),
            ("GET", "/v1/databases/work/stats/usage", Feature::Stats),
            ("POST", "/v1/databases/work/tasks/9/signal", Feature::Signals),
            ("POST", "/v1/databases/work/resources", Feature::Attachments),
            ("GET", "/v1/databases/{db}/sessions", Feature::Sessions),
        ] {
            assert_eq!(
                feature_for_path(method, path),
                Some(want),
                "{method} {path} 该归 {want:?}"
            );
        }
        // 不存在的库维度路径仍然 `None`（不许一律归会话面）。
        assert_eq!(
            feature_for_path("GET", "/v1/databases/work/nonsense-route"),
            None
        );
    }

    /// `#107` → `#104`：库入口的四行**一次拿全**（能不能点 + 为什么不能点）。
    ///
    /// 这是「一处消费模式」的判据：UI 只遍历 `database_entries`，不自己 match gate、
    /// 不自己编理由；`available` 与 `reason` 必须互补（不可能亮着却给理由）。
    #[test]
    fn database_entries_are_the_four_rows_with_one_consumption_shape() {
        let order: Vec<Feature> = Feature::DATABASES.to_vec();
        assert_eq!(
            order,
            vec![
                Feature::DatabasesList,
                Feature::DatabasesCreate,
                Feature::DatabasesRename,
                Feature::DatabasesDelete,
            ],
            "四行顺序 = 引擎 `databases` 键序 = UI 行序"
        );

        // ① 新引擎四门全开：四行都能点、都没有理由。
        let all_on = caps_with_databases(serde_json::json!({
            "list": { "enabled": true },
            "create": { "enabled": true },
            "rename": { "enabled": true },
            "delete": { "enabled": true },
        }));
        let rows = database_entries(Some(&all_on));
        assert_eq!(rows.len(), 4);
        assert_eq!(rows.iter().map(|r| r.feature).collect::<Vec<_>>(), order);
        for row in &rows {
            assert!(row.available, "{:?} 该能点", row.feature);
            assert_eq!(row.reason, None, "{:?} 能用就不给理由", row.feature);
            assert_eq!(row.label, row.feature.label());
        }

        // ② 关着一门：只有那一行灰，理由是引擎原文。
        let rename_off = caps_with_databases(serde_json::json!({
            "list": { "enabled": true },
            "create": { "enabled": true },
            "rename": { "enabled": false, "reason": "库改名要等它静下来" },
            "delete": { "enabled": true },
        }));
        for row in database_entries(Some(&rename_off)) {
            match row.feature {
                Feature::DatabasesRename => {
                    assert!(!row.available);
                    assert_eq!(
                        row.reason.as_deref(),
                        Some("库改名要等它静下来（服务端未提供）")
                    );
                }
                _ => {
                    assert!(row.available, "{:?} 不该跟着改名一起灰", row.feature);
                    assert_eq!(row.reason, None);
                }
            }
            assert_eq!(
                row.available,
                row.reason.is_none(),
                "{:?}「能点」与「给理由」必须互补",
                row.feature
            );
        }

        // ③ 旧引擎（没有 `databases` 位）：四行全灰，理由逐字那一句。
        let old = caps_without_databases(false);
        let rows = database_entries(Some(&old));
        assert_eq!(rows.len(), 4);
        for row in rows {
            assert!(!row.available, "{:?} 在旧引擎上必须灰", row.feature);
            assert_eq!(row.reason.as_deref(), Some(DATABASES_UNSUPPORTED));
        }
        // ④ 还没连上：四行全灰，理由说「还没连上」，不替引擎回答。
        for row in database_entries(None) {
            assert!(!row.available);
            assert_eq!(
                row.reason.as_deref(),
                Some("多库：还没连上引擎（能力表还没拉回来）")
            );
        }
    }
}
