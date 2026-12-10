//! 「资源」页：方案 03 —— 一个图标，三段并列（技能 / 提示词 / 扩展）。
//!
//! 外观稿见 `demo/resource-pages/preview.html` 的 03 号。这一刀是**只读**：
//! 拉 / 切 / 筛 / 搜 / 看详情，写操作（发布 / 归档 / 文件编辑）留第二刀。
//!
//! ## 为什么三段并列
//!
//! 技能和提示词同一个模子（两个私库、两套端点，但都是「纯文字 + 类别 + 可发布」），
//! 共用一套树 / 列表 / 详情。以前它们裹在「内容」段里再挂一个子开关：那一层不装
//! 任何东西、只多一次点击（2026-11-24 用户判断「内容这个没用」）—— 删掉，三个平铺。
//! 扩展不是列表 —— 有 `catalog` / `builtin` / `variants` / `archived` / `installed`
//! 五类东西，装 / 卸 / 归档是三件不同的事（核心三条 403）。硬塞成一个列表等于把
//! 五种东西涂成同一种颜色，见 `decisions.md` 2026-11-16 那条。
//!
//! ## 数据来源
//!
//! 三份 GET 全在 `nous-engine` 里（`skills()` / `prompts()` / `extensions()`），
//! 并发拉，各自落地 —— 一份挂了只写它自己的红字，别把整页染红（同 `data_console`）。
//! 类别树复用 `crate::category::build_tree`，不第三次手写 count + sort。
//!
//! ## 不做什么
//!
//! - 不在客户端算「这条能不能用」：`load.state` 是引擎给的，照抄。
//! - 不混会话里的「这次带哪些技能」：那是 `POST /v1/sessions` 的字段，已经做完（盘面）。
//! - 第一刀不写盘、不发写请求，一个字节都不写引擎。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable as _, Size};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::StatefulInteractiveElement as _;
use gpui_kit::*;
use nous_engine::types::{
    ExtCategories, ExtItem, Extensions, ProbeOut, ProbeStep, Prompt, Prompts, RepoArchive,
    RepoVariants, Skill, Skills, TrashList,
};
use nous_engine::PROBE_STEPS;
use nous_engine::{ellipsis_middle, pending_unit_count, Repo, RepoPending, RepoStatus};

use crate::app::Desktop;
use crate::category::{CatNode, build_tree, is_under, present_only};
use crate::ext_search::{self, BodyIndex, RowHit, UnitHits};

fn t() -> crate::theme::Skin {
    crate::theme::cur()
}

/// 底部仓片的徽标：GitHub mark（内联 SVG，填色版）。不请求 github.com、不抓头像。
pub(crate) const GH_MARK: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" d="M12 2C6.48 2 2 6.58 2 12.25c0 4.53 2.87 8.37 6.84 9.73.5.09.68-.22.68-.48v-1.7c-2.78.62-3.37-1.37-3.37-1.37-.45-1.18-1.11-1.5-1.11-1.5-.91-.63.07-.62.07-.62 1 .07 1.53 1.06 1.53 1.06.89 1.57 2.34 1.12 2.91.85.09-.66.35-1.12.63-1.38-2.22-.26-4.55-1.14-4.55-5.06 0-1.12.39-2.03 1.03-2.75-.1-.26-.45-1.3.1-2.71 0 0 .84-.28 2.75 1.05a9.4 9.4 0 0 1 5 0c1.91-1.33 2.75-1.05 2.75-1.05.55 1.41.2 2.45.1 2.71.64.72 1.03 1.63 1.03 2.75 0 3.93-2.34 4.8-4.57 5.05.36.32.68.94.68 1.9v2.82c0 .27.18.58.69.48A10.02 10.02 0 0 0 22 12.25C22 6.58 17.52 2 12 2Z"/></svg>"##;

/// 有远端时那个圆按钮里的箭头（右上）。
const ARROW_UP_RIGHT: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 8.5 8.5 3.5M8.5 3.5H4.6M8.5 3.5v3.9"/></svg>"##;

/// 分支在仓片 meta 行里最多占几个字符（300px 列 + 10px mono）。超了走中间省略，
/// 完整值进 tooltip。18 能让 `feat/skills-upstream-source` 变成 `feat/skills…source`。
const BRANCH_MAX_CHARS: usize = 18;

/// 能交给系统浏览器打开的 URL：**只认 http/https**，且必须有主机段。
///
/// 这条纯函数是那个 ↗ 的唯一判据 —— 引擎回什么就开什么等于让远端替我们决定
/// `xdg-open` 的 argv（`file:` / `javascript:` / 空串都该被挡在门外）。
/// 返回 `None` 时 UI 不打开、也不弹「已打开」。
pub(crate) fn external_url(raw: &str) -> Option<String> {
    let url = raw.trim();
    if url.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let lower = url.to_ascii_lowercase();
    let rest = if lower.starts_with("https://") {
        &url[8..]
    } else if lower.starts_with("http://") {
        &url[7..]
    } else {
        return None;
    };
    // `https://` / `https:///x` / `https://?q` 都没有主机，不是链接。
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        return None;
    }
    Some(url.to_string())
}

/// 用系统默认浏览器打开一个链接。返回 false = 连进程都没起来（`xdg-open` 不在、
/// 被策略挡住）；进程起来了不代表浏览器真显示出来了，那一步不归我们管。
///
/// `spawn` 只传 argv、不过 shell，URL 里的 `&` / `?` 不会被二次解释。
fn open_external(url: &str) -> bool {
    let Some(url) = external_url(url) else {
        return false;
    };
    #[cfg(target_os = "windows")]
    let spawned = std::process::Command::new("explorer").arg(&url).spawn();
    #[cfg(target_os = "macos")]
    let spawned = std::process::Command::new("open").arg(&url).spawn();
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let spawned = std::process::Command::new("xdg-open").arg(&url).spawn();
    spawned.is_ok()
}

/// 三个段，平铺：技能 / 提示词 / 扩展。
///
/// 以前是「内容（技能 · 提示词）/ 扩展」两段 + 一层内容类型子开关。`内容` 那层
/// 既不装东西也不做事，只让人多点一次 —— 2026-11-24 删掉，三个并列。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Section {
    #[default]
    Skills,
    Prompts,
    Extensions,
}

impl Section {
    pub fn label(self) -> &'static str {
        match self {
            Self::Skills => "技能",
            Self::Prompts => "提示词",
            Self::Extensions => "扩展",
        }
    }

    /// 三个段各自那份状态（类别筛选 / 搜索框）用的槽位。**只在这里排下标**，
    /// 别处一律用 `slot()`，省得再加一段时有人漏改一处。
    pub(crate) fn slot(self) -> usize {
        match self {
            Self::Skills => 0,
            Self::Prompts => 1,
            Self::Extensions => 2,
        }
    }

    /// 反过来：仓 → 段。`Kind` / `ResourceState` / `PublishState` 的槽位都从这里转，
    /// 不再各自写一张「Skill → 0、Prompt → 1、Ext → 2」的转发表（评审 E：
    /// 三份同形转发，加一段时三处都要改，改漏一处就错位）。
    pub(crate) fn from_repo(repo: Repo) -> Self {
        match repo {
            Repo::Skills => Self::Skills,
            Repo::Prompts => Self::Prompts,
            Repo::Extensions => Self::Extensions,
        }
    }

    /// 仓的槽位。**下标的唯一真相是 [`Section::slot`]**，这里只是转一手。
    pub(crate) fn slot_of(repo: Repo) -> usize {
        Self::from_repo(repo).slot()
    }

    /// 这一段对应的私库（`/v1/repos/{repo}/*` 用的仓名）。
    pub(crate) fn repo(self) -> Repo {
        match self {
            Self::Skills => Repo::Skills,
            Self::Prompts => Repo::Prompts,
            Self::Extensions => Repo::Extensions,
        }
    }
}

/// 类别列站在哪一档。
///
/// **2026-12-08 起树里只有一档**（拍板，demo `skill-tree` 方案 C）：类别（目录）与属性
/// （未分类 / 隐藏 / 默认 …）同列，靠行的样式区分「能右键改的」和「只能点的」。
/// 这个枚举还留着，因为 `resource_scope` 与自动化的 `NOUS_AUTO_CAT_MENU` 还在用它
/// 表示「当前想看哪一半」；渲染不再按它裁剪。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CatScope {
    #[default]
    System,
    Category,
}

/// 自绘标题栏吃掉的高度。鼠标给的是**窗口坐标**，浮层挂在标题栏下面那一层 ——
/// 不减掉这一截，菜单会比光标低 34px（2026-11-28 在真机上量出来的）。
/// 非 Linux 没有这条自绘标题栏（Windows 冻结、macOS 用系统那套），所以是 0。
#[cfg(target_os = "linux")]
const MENU_TOPBAR: f32 = crate::chrome::TITLE_BAR_H;
#[cfg(not(target_os = "linux"))]
const MENU_TOPBAR: f32 = 0.;

/// 类别行右键菜单。坐标是**窗口坐标**（`MouseDownEvent::position`），所以浮层挂在
/// app 那一层画 —— 挂进这一栏的话坐标会差一个左栏宽度。
pub(crate) struct CatMenu {
    pub(crate) path: String,
    pub(crate) x: f32,
    pub(crate) y: f32,
}

/// 就地改名 / 就地新增那一行：输入框 + 它的原文。
///
/// `from` 是空串时这一行是「新增」（`op = add`），否则是改名。两者共用一条路 ——
/// 差别只在提交时发给引擎的 op，不另写一套表单。
pub(crate) struct CatRename {
    pub(crate) from: String,
    pub(crate) input: Entity<InputState>,
    /// 上一次失败的原因（空名 / 引擎拒绝）。摆在这行下面，不弹窗。
    pub(crate) err: Option<String>,
    pub(crate) busy: bool,
}

/// 列表选中项。用名字（不是下标）：刷新之后行序可能变，id 才不会指错行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Selected {
    Skill(String),
    Prompt(String),
    Ext(String),
}

/// Desk#70：从命中预览点进详情时要看的那个位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HitFocus {
    /// 哪个条目（换选中就失效）。
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) line: u32,
}

/// 扩展列表里的一行。五种来源都归一成一行，但 `kind` 只用来画 chip ——
/// 行为不合并（装 / 卸 / 归档三件不同的事，第二刀才接）。
#[derive(Debug, Clone)]
pub(crate) struct ExtRow {
    pub(crate) name: String,
    pub(crate) summary: Option<String>,
    pub(crate) category: Vec<String>,
    pub(crate) kind: ExtKind,
    /// `items[].draft`：盘上比已发布版本多几处改动。0 / 缺失 = 没有草稿。
    /// 随列表同一次响应回来，不在客户端自己算、也不发第二个 GET。
    pub(crate) draft: Option<u32>,
    /// 「清单是 TS 时代的 JS」这件事本身，与档位正交：`nous` / `skills` / `prompts`
    /// 三条核心里装的还是老 JS 插件，它们**是内置的**，只是跑不起来。
    /// 以前把换代当档位（legacy 压过 core），于是真机上「内置 0 条、待重写 4 条」——
    /// 看着像引擎没带核心扩展，其实带了两件事：内置于它，待重写于它们。
    pub(crate) legacy: bool,
    /// 引擎给的原始 `state`（`running` / `crashed` / `disabled` / …）：**进程层**的事实，
    /// 与「定义已发布且兼容」正交（Desk-A9 判据 2/3）。客户端不翻译它，渲染层自己挑。
    pub(crate) state: Option<String>,
    /// 这条清单声明的协议版本（`items[].protocol`，未知字段本来就在 `extra` 里）。
    /// `None` = 没声明 —— 不据此判兼容（那走 capability.rs 的单点）。
    pub(crate) protocol: Option<u32>,
    /// `items[].loaded`：清单读进来并装载过（≠ 进程现在活着）。
    pub(crate) loaded: bool,
    /// `items[].pid`：进程层观测。`None` = 没跑起来。
    pub(crate) pid: Option<i64>,
    /// 引擎给的错误原话（`items[].error`）：crashed / 清单不合法时**照登**，
    /// 不翻译、不摘要（Desk-A9 判据 3）。与 `summary` 分开留着 —— 摘要可能是
    /// 人话描述，错误原文是另一件事，不能互相冒充。
    pub(crate) error: Option<String>,
}

impl ExtRow {
    /// 行尾那个 chip：说什么 + 用什么颜色 + 要不要当危险色画。
    pub(crate) fn chip(&self) -> (&'static str, u32, bool) {
        if self.legacy {
            return (ExtKind::Legacy.label(), t().p.danger, true);
        }
        (self.kind.label(), self.kind.color(), self.kind == ExtKind::Failed)
    }
}

/// 行尾「N 处待发布 ›」：草稿数唯一入口。0 / 缺失都不画（同一槽位的 status chip
/// 照旧出现）—— demo/ext-health 9-C 与技能上游页共用这一句文案。
pub(crate) fn pending_link_label(draft: Option<u32>) -> Option<String> {
    draft.filter(|n| *n > 0).map(|n| format!("{n} 处待发布 ›"))
}

/// 链接颜色：和详情横幅同一个 amber（palette 的 `warn` = 警告 / 琥珀）。
pub(crate) fn pending_link_color() -> u32 {
    t().p.warn
}

/// 同一句人话带出颜色，UI 两处都从这里取，不许各写一份。
pub(crate) fn pending_link_style(draft: Option<u32>) -> Option<(String, u32)> {
    pending_link_label(draft).map(|label| (label, pending_link_color()))
}

fn pending_banner(draft: Option<u32>) -> Option<String> {
    draft
        .filter(|n| *n > 0)
        .map(|n| format!("盘上比上次发布多了 {n} 处改动 —— 引擎跑的还是旧版。"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExtKind {
    /// 仓库里、本机装了、加载正常。
    On,
    /// 装是本机装的，但进程被**手动停止**（`state == "disabled"` 且没有 error）。
    ///
    /// 这不是故障：以前和「加载失败」挤在一档，于是「我按了停止」在界面上写成「加载失败」
    /// + 进程层故障，看着像坏了。灰色，不是 danger（Desk-A9）。
    Stopped,
    /// 仓库里但本机没装。
    Off,
    /// 加载失败（引擎给了 `load.state == "failed"`，或 `items[].kind == "invalid"`）。
    Failed,
    /// 引擎自带的，不在仓库里。
    Builtin,
    /// 本机 checkout 的变体（`<本体>@<id>`）。
    Variant,
    /// `.archive/` 里，别人也看不见。
    Archived,
    /// TS 时代（`qrd3wh`）的 JS 插件：清单都不合法，`index.js` 在新运行时里没有解释器。
    ///
    /// 这档不是「坏了」——是**换代**：装 / 卸都救不了，只能按 `nous-ext-sdk` 重写。
    /// 把它涂成「加载失败」会让人反复点「重装」，每点一次都是同一个错。
    Legacy,
    /// 协议不兼容：内核已升到 PROTOCOL 4，这条扩展还声明 3 —— **需重编**，
    /// 不能假装 hooks 可用（Desk-A9 判据 1）。判定在 capability.rs 单点，
    /// 这里只消费结论。
    Rebuild,
}

impl ExtKind {
    fn label(self) -> &'static str {
        match self {
            Self::On => "启用中",
            Self::Stopped => "已停止",
            Self::Off => "本机没装",
            Self::Failed => "加载失败",
            Self::Builtin => "内置",
            Self::Variant => "变体",
            Self::Archived => "已归档",
            Self::Legacy => "待重写（旧 JS）",
            Self::Rebuild => "需重编（协议不兼容）",
        }
    }

    fn color(self) -> u32 {
        match self {
            Self::On => t().p.accent,
            Self::Failed | Self::Legacy => t().p.danger,
            // 需重编不是「坏了」：amber（有路可走），不拿 danger 吓人。
            Self::Rebuild => t().p.warn,
            // 已停止是「我按的」：灰，不是 danger。
            Self::Stopped => t().p.muted,
            _ => t().p.muted,
        }
    }
}

/// 窄窗下中间列的两层。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ResCol {
    /// 当前段的条目列表（默认）。
    #[default]
    Items,
    /// 左树那一层：段切换 + 类别 + 垃圾站。
    Tree,
}

impl ResCol {
    /// 退一层：树 → 列表。到头就停着（Esc 连按不会退到别处去）。
    pub(crate) fn pop(self) -> Self {
        ResCol::Items
    }
}

/// Desk#42 扩展引用段的回包槽位。带 `for_name`：切走再切回时旧请求后到
/// 不许把新选中的详情盖掉（`for_selection` 按名字取，名字不匹配一律不画）。
#[derive(Debug, Clone, Default)]
pub(crate) struct ExtRefState {
    pub(crate) for_name: String,
    /// `None` = 还没拉到 / 404（没装、已归档、老引擎）→ 整段不出现；
    /// `Some(空)` 是明确知道「没人用」→ 画一句干净文案。
    pub(crate) refs: Option<nous_engine::types::ExtRefs>,
}

impl ExtRefState {
    pub(crate) fn for_selection(&self, name: &str) -> Option<&nous_engine::types::ExtRefs> {
        (self.for_name == name).then_some(self.refs.as_ref()).flatten()
    }
}

/// 引用 chip 的纯数据（给测试与渲染共用）：文案 / 颜色 / 名字要不要画成会话链接。
/// trigger 紫、session 蓝照 demo；未知 kind 降级成原样文案，不拦解析。
pub(crate) struct RefChip {
    pub(crate) label: String,
    pub(crate) color: u32,
    pub(crate) link: bool,
}

pub(crate) fn ext_ref_chip(kind: &str) -> RefChip {
    match kind {
        "trigger" => RefChip { label: "触发器".into(), color: t().p.ref_trigger, link: false },
        "session" => RefChip { label: "会话".into(), color: t().p.ref_session, link: true },
        other => RefChip { label: other.to_string(), color: muted(), link: false },
    }
}

/// 标题与 N=0 的那句话。N>0 时 `empty` 为空 —— 不画空表也不画这句。
pub(crate) fn ext_refs_heading(n: usize) -> (String, &'static str) {
    if n == 0 {
        ("引用".into(), "没有会话或触发器在用它 —— 卸载是干净动作。")
    } else {
        (format!("引用 · {n} 处"), "")
    }
}

/// 一个段的仓探针（底部仓片用）：`status` 画仓名 / 分支 / 路径 / 脏点 / ↗，
/// `pending` 算「N 处待发布」。两样分开存：一份挂了只降级它自己那一半。
///
/// **切换段才拉、拉到就缓存** —— 不一次 join 三个 status。`loading` / `failed`
/// 一起管住「正在拉」与「拉失败不再自动重拉」；`force` 由刷新 / 写操作触发。
#[derive(Default)]
pub(crate) struct RepoProbe {
    pub(crate) status: Option<RepoStatus>,
    pub(crate) pending: Option<RepoPending>,
    pub(crate) loading: bool,
    pub(crate) failed: bool,
}

/// Desk#43：详情里那张只读探针卡的一次运行。
///
/// `generation` 是重跑的锚：切走再切回不清结果（按名字认），但重跑之后旧回话必须丢掉。
/// `busy` 期间只画转圈 + 已用秒数，不画假的「第 N 步」—— 引擎一次回话，不装进度帧。
#[derive(Default)]
pub(crate) struct ExtProbeState {
    pub(crate) name: Option<String>,
    pub(crate) busy: bool,
    pub(crate) generation: u64,
    /// 真时钟：转圈旁边只报「已用 Ns」，不伪造五步的进度。
    pub(crate) started_at: Option<std::time::Instant>,
    pub(crate) out: Option<ProbeOut>,
    pub(crate) error: Option<String>,
}

impl ExtProbeState {
    /// 开始一次运行：结果按当前名字留着（重跑期间画 busy 盖住），代次 +1。
    pub(crate) fn begin(&mut self, name: String, generation: u64) {
        self.name = Some(name);
        self.busy = true;
        self.generation = generation;
        self.started_at = Some(std::time::Instant::now());
        self.error = None;
    }

    /// 收到一次回话。代次不对就是上一轮的残响，不许落进状态。
    /// `out == None` 表示引擎拒绝（非 2xx），`error` 是原文。
    pub(crate) fn finish(&mut self, out: Option<ProbeOut>, error: Option<String>, generation: u64) -> bool {
        if self.generation != generation {
            return false;
        }
        self.busy = false;
        self.started_at = None;
        self.out = out;
        self.error = error;
        true
    }

    /// 结果属于当前选中的扩展才画；切走再切回不重新拉。
    pub(crate) fn visible_for(&self, name: &str) -> bool {
        self.name.as_deref() == Some(name) && (!self.busy || self.out.is_some() || self.error.is_some())
    }
}

/// 一行日志：原文是引擎给的，客户端只加 `✓/✗` 与 ` — `。
pub(crate) fn probe_step_line(step: &ProbeStep) -> String {
    format!("{} {} — {}", if step.ok { "✓" } else { "✗" }, step.step, step.detail)
}

/// 末行合计。失败停在第几个就报第几步，不自己补后面没跑的步骤。
pub(crate) fn probe_summary(out: &ProbeOut) -> (String, bool) {
    if out.ok {
        return (format!("= 全绿，{}ms", out.elapsed_ms), true);
    }
    let idx = out
        .steps
        .iter()
        .position(|s| !s.ok)
        .unwrap_or(out.steps.len().saturating_sub(1));
    let name = out.steps.get(idx).map(|s| s.step.as_str()).unwrap_or("unknown");
    (format!("= {} 步挂在第 {} 步：{}", PROBE_STEPS.len(), idx + 1, name), false)
}

pub(crate) fn probe_error_line(error: &str) -> String {
    format!("= {error}")
}

/// 非 2xx 只取引擎的 `{error}` 原文：card 上那句红字不挂 `引擎 409：` 这种客户端包装。
pub(crate) fn probe_error_text(e: nous_engine::EngineError) -> String {
    match e {
        nous_engine::EngineError::Engine { message, .. } => message,
        other => other.to_string(),
    }
}

/// 这一页的全部状态。**只有这一页持有**，不塞进 `Desktop`。
pub(crate) struct ResourceState {
    pub(crate) section: Section,
    pub(crate) skills: Option<Skills>,
    pub(crate) prompts: Option<Prompts>,
    pub(crate) exts: Option<Extensions>,
    /// 变体绑定表（`GET /v1/repos/extend/variants`，Nous #76）。
    pub(crate) ext_variants: Option<RepoVariants>,
    /// 归档区（`GET /v1/repos/extend/archive`）：`.archive/` 里有什么。
    pub(crate) ext_archive: Option<RepoArchive>,
    /// 类别词表（`GET /v1/extensions/categories`）。
    pub(crate) ext_cats: Option<ExtCategories>,
    /// 垃圾站（`GET /v1/extensions/trash`）：卸载过、还没真删的源码目录。
    /// 没有它，「卸载」和「扔掉」在界面上是同一个按钮 —— 点了就再也找不回来。
    pub(crate) ext_trash: Option<TrashList>,
    /// Desk#42 扩展引用段：选中变时重拉一次，404 / 未拉到 = 整段不出现。
    pub(crate) ext_refs: ExtRefState,
    /// 三个段各自的仓探针（status + pending），按段槽位存。底部仓片读它。
    /// 名字 `probe` 已被仓探针占了 —— Desk#43 的扩展探针另叫 `ext_probe`。
    pub(crate) probe: [RepoProbe; 3],
    /// 详情里的只读探针卡：结果按扩展名留着，切走再切回不重跑。
    pub(crate) ext_probe: ExtProbeState,
    /// Desk#67 发布历史 + 一键回滚：历史 / 整页 / 回滚后态都在这里。
    /// 渲染与动作在 `ext_history.rs` —— 这一页只留字段与三处接线。
    pub(crate) hist: crate::ext_history::ExtHistoryState,
    /// 三个 tab 各自的类别筛选，切来切去能回到原来那一行。
    pub(crate) cat: [Option<String>; 3],
    /// Desk#70：三段的正文索引（客户端拉的全文，按 etag 缓存）。
    /// 每段一份 —— 切段不重拉另一段，也不拿另一段的缓存凑数。
    pub(crate) bodies: [BodyIndex; 3],
    /// 三段各自的搜索框。**各存一份**，切段时词还在（跟 `cat` 同款语义）。
    /// 用 `InputState`（不是裸 String）才有中文输入法 / 剪贴板 / 一键清空 —— 这些是
    /// 第一屏体验，跟左栏会话搜索同一套组件。
    search: [Entity<InputState>; 3],
    pub(crate) selected: Option<Selected>,
    /// Desk#70：进详情代码页要看哪个文件 / 高亮哪一行（`None` = 没从命中行走进来）。
    /// 点列表行下的命中预览时记下来，详情里照着画代码页。
    pub(crate) focus_hit: Option<HitFocus>,
    /// 窄窗下中间列自己在哪一层（照模板页 `NarrowCol` 那套）：条目列表 ↔ 类别树。
    /// 980 宽装不下三栏，左树整块不画 —— 不往下钻的话「内容 / 扩展」段切换、
    /// 类别、垃圾站三个入口就全没了。
    pub(crate) narrow_col: ResCol,
    loading: bool,
    error: Option<String>,

    // ── 写操作（第二刀）─────────────────────────────────────────────
    /// 当前是浏览 / 新建 / 编辑 / 发布。四个视图**互斥**，都占满列表 + 详情那一块，
    /// 不叠在列表上面 —— 「编辑是整页工作台，不是右栏抽屉」。
    pub(crate) view: crate::resource_write::View,
    pub(crate) form: Option<crate::resource_write::NewForm>,
    /// 变体表单（开变体 / 改分支）。与 `form` 互斥，跟 `view` 一起活着。
    pub(crate) variant: Option<crate::resource_write::VariantForm>,
    /// 改类别表单。
    pub(crate) category: Option<crate::resource_write::CategoryForm>,
    /// 三段各自的档位（系统 / 类别）。**各存一份**：在扩展段点到「类别」再切去技能，
    /// 回来还是原来的档 —— 跟 `cat` 筛选同款语义。
    pub(crate) scope: [CatScope; 3],
    /// 类别行右键菜单（只活在类别档）。
    pub(crate) cat_menu: Option<CatMenu>,
    /// 正在就地改名 / 新增的那一行。
    pub(crate) cat_rename: Option<CatRename>,
    /// 验界面用（`NOUS_AUTO_CAT_MENU=Basics`）：数据回来就把这个类别的右键菜单摆出来。
    /// headless 里点不动鼠标，跟 `auto_newcat` 同一族 —— 只为准，不是功能。
    pub(crate) auto_cat_menu: Option<String>,
    pub(crate) edit: Option<crate::resource_write::EditSession>,
    pub(crate) publish: crate::resource_write::PublishState,
    /// 归档 / 真删 / 丢掉改动 的确认层。不可逆的动作必须先过这一步。
    pub(crate) confirm: Option<crate::resource_write::Confirm>,
    /// Desk#68 批量操作（选择模式 / 勾选集 / 结果面板 / 换类别弹层）。
    /// 状态与渲染都在 `ext_batch.rs`，这里只留一个字段当接线口 —— #67 / #70 也在改
    /// 这个文件，能少长一行就少一行冲突。
    pub(crate) batch: crate::ext_batch::BatchState,
    /// 表单 / 编辑 / 发布这三个视图自己的输入订阅，跟着资源页一起活。
    pub(crate) write_subs: Vec<Subscription>,
}

impl ResourceState {
    /// 三个搜索框的订阅源，交给 `Desktop::new` 收进 `_subs`（只在那里拿得到 window）。
    pub(crate) fn search_boxes(&self) -> &[Entity<InputState>; 3] {
        &self.search
    }

    /// 必须拿到 `window` 才能建 `InputState`，所以不是 `Default`。
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Desktop>) -> Self {
        let mut box_for = |ph: &'static str| {
            cx.new(|cx| InputState::new(window, cx).placeholder(ph))
        };
        Self {
            section: Section::default(),
            skills: None,
            prompts: None,
            exts: None,
            ext_variants: None,
            ext_archive: None,
            ext_cats: None,
            ext_trash: None,
            ext_refs: ExtRefState::default(),
            probe: Default::default(),
            ext_probe: Default::default(),
            hist: Default::default(),
            cat: [None, None, None],
            bodies: Default::default(),
            search: [
                box_for("搜技能：名字 / 描述 / 正文（空格 = 都要有）"),
                box_for("搜提示词：名字 / 摘要 / 正文"),
                box_for("搜扩展：名字 / 摘要 / 正文"),
            ],
            selected: None,
            focus_hit: None,
            narrow_col: ResCol::Items,
            loading: false,
            error: None,
            view: crate::resource_write::View::Browse,
            form: None,
            variant: None,
            category: None,
            edit: None,
            publish: Default::default(),
            confirm: None,
            batch: Default::default(),
            scope: [CatScope::System; 3],
            cat_menu: None,
            cat_rename: None,
            auto_cat_menu: None,
            write_subs: Vec::new(),
        }
    }


    /// 当前段的槽位。转给 [`Section::slot`] —— 下标只在那里排一次。
    pub(crate) fn slot(&self) -> usize {
        self.section.slot()
    }

    #[allow(dead_code)] // 渲染不再按档裁剪；留着给 resource_scope / 自动化用。
    pub(crate) fn scope(&self) -> CatScope {
        self.scope[self.slot()]
    }

    /// 这一段的类别**词表**（含零计数类别）。三段各一份来源，别在渲染里各写一遍：
    /// 技能 / 提示词随名册一起回来（`skills.categories` / `prompts.categories`），
    /// 扩展优先取词表端点，没有再退回清单里那份（老形状）。顺序照抄，不再排一次
    /// （引擎已经父在子前、逐段 zh-CN 排好）。
    pub(crate) fn vocab(&self) -> Vec<String> {
        match self.section {
            Section::Skills => self
                .skills
                .as_ref()
                .map(|s| s.categories.clone())
                .unwrap_or_default(),
            Section::Prompts => self
                .prompts
                .as_ref()
                .map(|p| p.categories.clone())
                .unwrap_or_default(),
            Section::Extensions => self
                .ext_cats
                .as_ref()
                .map(|c| c.categories.clone())
                .filter(|c| !c.is_empty())
                .or_else(|| self.exts.as_ref().map(|e| e.categories.clone()))
                .unwrap_or_default(),
        }
    }

    fn hydrated(&self) -> bool {
        self.skills.is_some() && self.prompts.is_some() && self.exts.is_some()
    }

    /// 扩展页的三份数据合成一个视图。没拉到清单就没有视图（其余两份单独来也没用）。
    /// 当前选中那条的名字（三段的选中都是名字，不是下标）。
    pub(crate) fn selected_name(&self) -> String {
        match self.selected.as_ref() {
            Some(Selected::Ext(n)) | Some(Selected::Skill(n)) | Some(Selected::Prompt(n)) => n.clone(),
            None => String::new(),
        }
    }

    pub(crate) fn ext_view(&self) -> Option<ExtView<'_>> {
        self.exts.as_ref().map(|exts| ExtView {
            exts,
            variants: self.ext_variants.as_ref(),
            archive: self.ext_archive.as_ref(),
        })
    }
}

// ── 行的数据（纯函数，好单测）─────────────────────────────────────────

/// Desk#70 搜索态：词表 + 这一段正文缓存。**只读**——判定全在 `ext_search`，
/// 这里只把「这一行的名字命中吗 / 正文命中在哪」翻译给渲染层。
struct SearchView<'a> {
    toks: Vec<String>,
    index: &'a BodyIndex,
}

impl SearchView<'_> {
    /// 词非空才算在搜 —— 空格不算（那是「没输入」）。
    fn active(&self) -> bool {
        !self.toks.is_empty()
    }

    /// 名字 / 摘要命中吗？不在搜时**恒为真**（浏览态不筛）。
    fn probe(&self, parts: &[&str]) -> (bool, Option<UnitHits>) {
        if !self.active() {
            return (true, None);
        }
        let name_ok = ext_search::name_hit(parts, &self.toks);
        (name_ok, self.body(parts[0]))
    }

    /// 正文命中（没缓存 = `None`：不知道，不等于「没命中」）。
    fn body(&self, name: &str) -> Option<UnitHits> {
        if !self.active() {
            return None;
        }
        self.index.hits(name, &self.toks).filter(|h| !h.is_empty())
    }
}

/// 可加载的技能：隐藏的（`disable-model-invocation`）不进主列表，但树里有「隐藏」这一档能看。
pub(crate) fn visible_skills<'a>(skills: &'a Skills, cat: Option<&str>, q: &str) -> Vec<&'a Skill> {
    let mut out: Vec<&Skill> = skills
        .skills
        .iter()
        .filter(|s| !s.hidden)
        .filter(|s| match cat {
            None => true,
            Some("∅") => s.category.is_empty(),
            Some("@hidden") => false,
            // 上游桶：有 `upstream` 脚注的（从别处同步来的）。它不是类别 —— 盘上
            // 没有这个目录，`sources.json` 在 `Skill/` 根下，见 `upstream` 模块。
            Some("@upstream") => s.upstream.is_some(),
            Some(c) => s.category.iter().any(|x| is_under(x, c)),
        })
        .filter(|s| {
            q.trim().is_empty()
                || s.name.to_lowercase().contains(&q.to_lowercase())
                || s.description
                    .as_deref()
                    .is_some_and(|d| d.to_lowercase().contains(&q.to_lowercase()))
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub(crate) fn hidden_skills(skills: &Skills) -> Vec<&Skill> {
    let mut out: Vec<&Skill> = skills.skills.iter().filter(|s| s.hidden).collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub(crate) fn visible_prompts<'a>(prompts: &'a Prompts, cat: Option<&str>, q: &str) -> Vec<&'a Prompt> {
    let mut out: Vec<&Prompt> = prompts
        .prompts
        .iter()
        .filter(|p| match cat {
            None => true,
            Some("∅") => p.category.is_empty(),
            Some("@default") => prompts.default.as_deref() == Some(p.name.as_str()),
            Some(c) => p.category.iter().any(|x| is_under(x, c)),
        })
        .filter(|p| {
            q.trim().is_empty()
                || p.name.to_lowercase().contains(&q.to_lowercase())
                || p.summary
                    .as_deref()
                    .is_some_and(|d| d.to_lowercase().contains(&q.to_lowercase()))
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// 扩展那一页的五种东西，按「仓库 → 内置 → 变体 → 归档」摊平（同 demo）。
///
/// 顺序不是字母序：`installed` 的先按仓库目录顺序，内置 / 变体 / 归档跟上。
/// demo 里默认勾选的 `catalog` 在最上面 —— 用户找「扩展」先看仓里有什么。
///
/// **引擎 0.1.9 起给的是 `items[]`**（`{name, version, kind, category, summary,
/// loaded, pid, state, error}`）：它只说「盘上这一条现在是什么状态」，不再分
/// catalog / builtin / variants / archived 五份。所以有 `items` 就用 `items`，
/// 老形状只在拿不到 `items` 时兜底 —— 两条路只留一个真相，不合并两套再猜。
/// 扩展页要的三份数据：运行时清单 + 变体绑定表 + 归档区。
///
/// 三者不是一份响应：`GET /v1/extensions` 说的是「进程现在怎么样」，
/// `/v1/repos/extend/{variants,archive}` 说的是「仓库里还有什么」。以前 TS 内核把
/// 它们塞在一份响应里，现在分开了 —— 合成在这里做，别让渲染层知道有三份。
#[derive(Clone, Copy)]
pub(crate) struct ExtView<'a> {
    pub(crate) exts: &'a Extensions,
    pub(crate) variants: Option<&'a RepoVariants>,
    pub(crate) archive: Option<&'a RepoArchive>,
}

impl<'a> ExtView<'a> {
    fn variant_count(&self) -> usize {
        self.variants.map(|v| v.family("extend").count()).unwrap_or(0)
    }

    fn archived_count(&self) -> usize {
        self.archive.map(|a| a.items.len()).unwrap_or(0)
    }

    /// 变体行的名字：绑定表按 `<id>` 记账，不记「本体是谁」—— 本体看详情里的分支。
    fn variant_rows(&self) -> Vec<ExtRow> {
        let Some(variants) = self.variants else { return Vec::new() };
        variants
            .family("extend")
            .map(|(id, binding)| ExtRow {
                name: id.clone(),
                summary: Some(if binding.branch.is_empty() {
                    "extend 的变体".to_string()
                } else {
                    format!("变体分支 {}", binding.branch)
                }),
                category: vec![],
                kind: ExtKind::Variant,
                legacy: false,
                draft: None,
                state: None,
                protocol: None,
                loaded: false,
                pid: None,
                error: None,
            })
            .collect()
    }

    fn archived_rows(&self) -> Vec<ExtRow> {
        let Some(archive) = self.archive else { return Vec::new() };
        archive
            .items
            .iter()
            .map(|unit| ExtRow {
                name: unit.name.clone(),
                // 归档物只有名字：`.archive/` 里没有清单、没有版本。
                summary: Some("已归档（在 .archive/ 里，恢复回来才知道是什么）".to_string()),
                category: vec![],
                kind: ExtKind::Archived,
                legacy: false,
                draft: None,
                state: None,
                protocol: None,
                loaded: false,
                pid: None,
                error: None,
            })
            .collect()
    }
}

pub(crate) fn ext_rows(
    src: ExtView<'_>,
    caps: Option<&nous_engine::Capabilities>,
    cat: Option<&str>,
    q: &str,
) -> Vec<ExtRow> {
    let exts = src.exts;
    let mut out = Vec::new();
    if !exts.items.is_empty() {
        for item in &exts.items {
            // 判档顺序有讲究：**核心先判** —— 引擎自带的就该在「内置」里，
            // 哪怕它装的是老 JS（那是 chip 上的一句「待重写」，不是另一个档）。
            // 然后才是换代 / 清单不合法 / 协议不兼容 / 进程在不在。
            let legacy = item.kind == "legacy-js";
            // 判据 1 的判定只在 capability.rs 一处：没连上引擎（caps=None）
            // 就**不判** —— 不拿「没 caps」猜成兼容。
            let rebuild = caps
                .and_then(|caps| crate::capability::extension_rebuild_reason(caps, item));
            let kind = if item.core {
                ExtKind::Builtin
            } else if legacy {
                ExtKind::Legacy
            } else if item.kind == "absent" {
                // 卸载过的：目录不在源码根里（搬进了 trash），但名字还在删除名单上。
                // 内核 0.1.16 起 `items` 会把它们列成 `absent` —— 不然「安装」没有入口。
                ExtKind::Off
            } else if item.kind == "invalid" {
                ExtKind::Failed
            } else if rebuild.is_some() {
                // PROTOCOL 3 扩展在只支持 4 的内核上：显示需重编，不假装 hooks 可用。
                ExtKind::Rebuild
            } else if item.state.as_deref() == Some("running") {
                ExtKind::On
            } else if item.state.as_deref() == Some("disabled") && item.error.is_none() {
                // 手动停止（没有错误原文）：不是故障，单成一档。
                ExtKind::Stopped
            } else {
                ExtKind::Failed
            };
            out.push(ExtRow {
                name: item.name.clone(),
                // 清单不合法时没有 summary，引擎给的 error 才是人能看懂的那句话。
                // 需重编时把 capability.rs 那句人话垫上（唯一出口，UI 不自己拼）。
                summary: item
                    .summary
                    .clone()
                    .or_else(|| item.error.clone())
                    .or_else(|| rebuild.clone()),
                // 新形状里 category 是一个字符串（清单里就是 Option<String>）。
                category: item.category.clone().into_iter().collect(),
                kind,
                legacy,
                draft: item.draft,
                // 进程层与定义层分开留着：判据 2 —— 不能只凭 pid 存在或
                // state=running 宣称 hook 已生效，也不能拿 crashed 冒充「没发布」。
                state: item.state.clone(),
                protocol: crate::capability::extension_protocol_of_item(item),
                loaded: item.loaded,
                pid: item.pid,
                error: item.error.clone(),
            });
        }
        out.extend(src.variant_rows());
        out.extend(src.archived_rows());
        return filter_ext_row(out, cat, q);
    }
    for e in &exts.catalog {
        let failed = exts
            .load
            .get(&e.name)
            .and_then(|l| l.state.as_deref())
            == Some("failed");
        let kind = if failed {
            ExtKind::Failed
        } else if exts.installed.iter().any(|n| n == &e.name) {
            ExtKind::On
        } else {
            ExtKind::Off
        };
        out.push(ExtRow {
            name: e.name.clone(),
            summary: e.summary.clone(),
            category: e.category.clone(),
            kind,
            legacy: false,
            draft: None,
            state: None,
            protocol: None,
            loaded: false,
            pid: None,
            error: None,
        });
    }
    for name in &exts.builtin {
        out.push(ExtRow {
            name: name.clone(),
            summary: None,
            category: vec![],
            kind: ExtKind::Builtin,
            legacy: false,
            draft: None,
            state: None,
            protocol: None,
            loaded: false,
            pid: None,
            error: None,
        });
    }
    for (family, variants) in &exts.variants {
        for v in variants {
            let name = v.key.clone().unwrap_or_else(|| v.id.clone().unwrap_or_default());
            if name.is_empty() {
                continue;
            }
            let failed = exts
                .load
                .get(&name)
                .and_then(|l| l.state.as_deref())
                == Some("failed");
            let summary = exts
                .load
                .get(&name)
                .and_then(|l| l.error.clone())
                .or_else(|| Some(format!("{family} 的变体")));
            let category = exts
                .catalog
                .iter()
                .find(|e| e.name == *family)
                .map(|e| e.category.clone())
                .unwrap_or_default();
            out.push(ExtRow {
                name,
                summary,
                category,
                kind: if failed { ExtKind::Failed } else { ExtKind::Variant },
                legacy: false,
                draft: None,
                state: None,
                protocol: None,
                loaded: false,
                pid: None,
                error: None,
            });
        }
    }
    for a in &exts.archived {
        out.push(ExtRow {
            name: a.name.clone(),
            summary: a.summary.clone(),
            category: a.category.clone(),
            kind: ExtKind::Archived,
            legacy: false,
            draft: None,
            state: None,
            protocol: None,
            loaded: false,
            pid: None,
            error: None,
        });
    }
    filter_ext_row(out, cat, q)
}

/// 这一条还能不能走**文件面**（`/v1/{kind}/{file,file,publish,create}`）。
///
/// 文件面认的是源码根里的目录名。已归档的住在 `.archive/`，旧 JS 插件虽然还在根里
/// 但连清单都不合法 —— 两档都不该挂「编辑 / 发布 / 复制」：点下去只会 404，
/// 而 404 长得像「没有这个扩展」，查起来最费劲。
pub(crate) fn file_backed(kind: Option<ExtKind>) -> bool {
    // 认的是源码根里**真有这个目录**：已归档在 `.archive/`、变体在另一棵 worktree、
    // 本机没装（`Off`，目录被搬进 trash）三档按名字找都是 404 —— 都收着不给。
    // 清单不合法（`Failed`）反而要给：目录在，编辑就是修清单那条路。
    !matches!(
        kind,
        Some(ExtKind::Archived)
            | Some(ExtKind::Legacy)
            | Some(ExtKind::Variant)
            | Some(ExtKind::Off)
    )
}

/// 列表的筛选：状态桶（`@on` / `@bad` / …）+ 类别 + 搜索词。
///
/// 从 `ext_rows` 拆出来：两种数据形状（`items[]` 与老的五份）走同一条筛选，
/// 分开写就会出现「一边能搜、一边不能」。
fn filter_ext_row(out: Vec<ExtRow>, cat: Option<&str>, q: &str) -> Vec<ExtRow> {
    let q_lower = q.trim().to_lowercase();
    out.into_iter()
        .filter(|r| match cat {
            None => true,
            Some("@on") => r.kind == ExtKind::On,
            Some("@stopped") => r.kind == ExtKind::Stopped,
            Some("@rebuild") => r.kind == ExtKind::Rebuild,
            Some("@bad") => r.kind == ExtKind::Failed,
            Some("@builtin") => r.kind == ExtKind::Builtin,
            Some("@variant") => r.kind == ExtKind::Variant || r.kind == ExtKind::Failed,
            Some("@archived") => r.kind == ExtKind::Archived,
            Some("@legacy") => r.kind == ExtKind::Legacy,
            Some("∅") => r.category.is_empty(),
            Some(c) => r.category.iter().any(|x| is_under(x, c)),
        })
        .filter(|r| {
            q_lower.is_empty()
                || r.name.to_lowercase().contains(&q_lower)
                || r.summary
                    .as_deref()
                    .is_some_and(|s| s.to_lowercase().contains(&q_lower))
        })
        .collect()
}

/// 当前段能看到的条目数（段按钮上那个小数字）。
///
/// 扩展的计数只数**能看见的那一份**：有 `items` 就数 `items`（盘上真相），
/// 没有才退回老形状的 `catalog`。两个都数是「段写 4、列表 7」的老毛病。
pub(crate) fn counts(skills: Option<&Skills>, prompts: Option<&Prompts>, ext: Option<ExtView<'_>>) -> (usize, usize, usize) {
    (
        skills.map(|s| s.skills.iter().filter(|x| !x.hidden).count()).unwrap_or(0),
        prompts.map(|p| p.prompts.len()).unwrap_or(0),
        ext.map(|v| {
            if v.exts.items.is_empty() {
                v.exts.catalog.len()
            } else {
                // 段上那个数字 = 列表里能看到的行数（清单 + 变体 + 归档）。
                v.exts.items.len() + v.variant_count() + v.archived_count()
            }
        })
        .unwrap_or(0),
    )
}

// ── 拉取 ───────────────────────────────────────────────────────────────

impl Desktop {
    /// 切进资源页 / 手动刷新：三份 GET 并发拉，各自落地。
    ///
    /// 已经拉过且没强制就不重来 —— 跟 `load_console` 一个口径；右栏没拿到之前
    /// 不该因每帧重拉把引擎打爆。引擎还没连上时只写一句话，不启动轮询。
    pub(crate) fn load_resources(&mut self, force: bool, cx: &mut Context<Self>) {
        // 底部仓片：跟着刷新 / 写操作失效，并且只在当前段拉 —— 不一次 join 三个 status。
        self.ensure_repo_probe(force, cx);
        if self.resources.loading {
            return;
        }
        if !force && self.resources.hydrated() {
            return;
        }
        // 上游概览（`GET …/upstream`）：列表行的 chip、列表顶的带子、详情第五行都读它。
        // **只读盘不联网**，所以可以跟着技能清单一起来；拉不到就是没有 chip，
        // 不影响技能页本身（一份挂了别把整页染红）。
        self.upstream_refresh_overview(cx);
        self.upstream_refresh_states(cx);
        let Some(engine) = self.engine.clone() else {
            self.resources.error = Some("还没连上引擎 —— 去「≡ 更多」里重新连接".into());
            cx.notify();
            return;
        };
        self.resources.loading = true;
        self.resources.error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            // 六份并发：一份 500 不该把另两份一起拖成白屏。扩展那三份同理 ——
            // 变体 / 归档端点旧引擎没有（404），不能因此把扩展清单本身也画成空。
            let (skills, prompts, exts, variants, archive, cats, trash) = tokio::join!(
                engine.skills(),
                engine.prompts(),
                engine.extensions(),
                engine.ext_variants(),
                engine.ext_archive(),
                engine.ext_categories(),
                engine.ext_trash(),
            );
            let _ = this.update(cx, |this, cx| {
                this.resources.loading = false;
                let mut errs = Vec::new();
                match skills {
                    Ok(v) => this.resources.skills = Some(v),
                    Err(e) => errs.push(format!("技能：{e}")),
                }
                match prompts {
                    Ok(v) => this.resources.prompts = Some(v),
                    Err(e) => errs.push(format!("提示词：{e}")),
                }
                match exts {
                    Ok(v) => this.resources.exts = Some(v),
                    Err(e) => errs.push(format!("扩展：{e}")),
                }
                // 这三份失败不进 `error`（页面照常可看），但也不许各自编个默认值装作成功：
                // 没拿到就是 `None`，视图里那一档自然空着。
                this.resources.ext_variants = variants.ok();
                this.resources.ext_archive = archive.ok();
                this.resources.ext_cats = cats.ok();
                this.resources.ext_trash = trash.ok();
                if !errs.is_empty() {
                    this.resources.error = Some(errs.join(" · "));
                }
                // Desk#70：清单重拉 = 盘上可能变了，正文索引整段失效（下次输入重拉）。
                for idx in this.resources.bodies.iter_mut() {
                    idx.clear();
                }
                // 清单到之前就打过字的话，这一刻才有「可见条目」可拉 —— 接上，别等下一次按键。
                this.resource_search_typed(cx);
                // 验界面钩子：数据到位之后把那个类别的菜单摆出来（只做一次）。
                if let Some(word) = this.resources.auto_cat_menu.take() {
                    // 先看哪一段有这个类别（技能仓词表常为空，默认段多半没有）。
                    let has_here = this.resources.vocab().iter().any(|c| c == &word);
                    if !has_here {
                        for sec in [Section::Prompts, Section::Extensions, Section::Skills] {
                            this.resources.section = sec;
                            if this.resources.vocab().iter().any(|c| c == &word) {
                                break;
                            }
                        }
                    }
                    let slot = this.resources.section.slot();
                    let has = this.resources.vocab().iter().any(|c| c == &word);
                    if has {
                        this.resources.scope[slot] = CatScope::Category;
                        log::info!("NOUS_AUTO_CAT_MENU：菜单摆在 {word} 上（验界面用）");
                        this.resources.cat_menu = Some(CatMenu {
                            path: word,
                            x: 120.,
                            y: 200.,
                        });
                    } else {
                        log::warn!("NOUS_AUTO_CAT_MENU：词表里没有 {word}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn resource_section(&mut self, section: Section, cx: &mut Context<Self>) {
        if self.resources.section == section {
            return;
        }
        self.resources.section = section;
        self.resources.selected = None;
        self.resources.focus_hit = None;
        // 仓片抽屉跟着段走：在抽屉里换页签也是「换段」，两边必须停在同一个仓上，
        // 否则抽屉说扩展、下面的仓片说技能（两份真相）。
        if self.resources.publish.open {
            self.resources.publish.tab = section.repo();
            self.resources.publish.unit = None;
        }
        self.load_resources(false, cx);
        // 列表清单可能已经 hydrated（load_resources 提前返回），但仓片还得拉新的那一段。
        self.ensure_repo_probe(false, cx);
        // 词是**按段各存一份**的：切回来时词还在，正文也该接着拉（不重拉拉过的）。
        self.resource_search_typed(cx);
        cx.notify();
    }

    /// Desk#70：当前段**可见条目**的名字（正文只对这些拉 / 只对这些搜）。
    ///
    /// 跟列表同一个 `visible_*` 口径：类别筛选、隐藏档、垃圾站都不搜 ——
    /// 搜出「列表里根本看不见的那一条」是最难解释的一类结果。
    /// 已归档的那一档（`.archive/` 里）名字照旧进清单：它拉正文会 404，
    /// `BodyIndex::mark_failed` 记一笔就不再问，名字 / 摘要命中不受影响。
    pub(crate) fn visible_names(&self) -> Vec<String> {
        let slot = self.resources.slot();
        let cat = self.resources.cat[slot].as_deref();
        match self.resources.section {
            Section::Skills => self
                .resources
                .skills
                .as_ref()
                .map(|s| {
                    visible_skills(s, cat, "")
                        .into_iter()
                        .map(|x| x.name.clone())
                        .collect()
                })
                .unwrap_or_default(),
            Section::Prompts => self
                .resources
                .prompts
                .as_ref()
                .map(|p| {
                    visible_prompts(p, cat, "")
                        .into_iter()
                        .map(|x| x.name.clone())
                        .collect()
                })
                .unwrap_or_default(),
            Section::Extensions => self
                .resources
                .ext_view()
                .map(|v| {
                    ext_rows(v, self.caps.as_ref(), cat, "")
                        .into_iter()
                        .map(|x| x.name)
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    /// Desk#70：搜索框里敲了一个字。空词 = 纯本地（重画列表就够）；非空且这一段
    /// 正文没拉齐 → 开始拉（只拉缺的那几条）。
    ///
    /// 词从**搜索框自己**读（`InputState` 是唯一真相，跟列表渲染同一条路）——
    /// 别在订阅回调里再传一份 `String`，那样两处会不同步。
    pub(crate) fn resource_search_typed(&mut self, cx: &mut Context<Self>) {
        let slot = self.resources.section.slot();
        let q = self.resources.search[slot].read(cx).value().trim().to_string();
        cx.notify();
        if q.is_empty() {
            return;
        }
        let visible = self.visible_names();
        self.resource_search(visible, cx);
    }

    /// Desk#70：搜索框变了。词非空且这一段正文没拉齐 → 开始拉（只拉缺的那几条）。
    ///
    /// 拉齐之后纯本地：这个函数一行网络都不发（缓存命中就返回）。
    /// 取消中的一趟还在飞时也不再开新的一趟（否则「取消」等于没按）。
    pub(crate) fn resource_search(&mut self, visible: Vec<String>, cx: &mut Context<Self>) {
        let slot = self.resources.slot();
        let missing = self.resources.bodies[slot].missing(&visible);
        if missing.is_empty() {
            return;
        }
        if self.resources.bodies[slot].progress_text().is_some() {
            return;
        }
        let Some(engine) = self.engine.clone() else { return };
        let Some(handle) = crate::TOKIO.get().cloned() else { return };
        let kind = self.resources.section.repo().key();
        let total = missing.len();
        let generation = self.resources.bodies[slot].begin_pull(total);
        cx.notify();

        cx.spawn(async move |this, cx| {
            // 拉取在 tokio 里跑，进度用 `Arc<Mutex<usize>>` 往回递 —— 每读一条就 `update`
            // 一次 UI 是这一层最容易犯的错（同 SSE 合帧那条规矩）。
            let done = std::sync::Arc::new(std::sync::Mutex::new(0usize));
            let done2 = done.clone();
            let task = handle.spawn(async move {
                let mut out: Vec<(String, Option<ext_search::UnitBody>)> = Vec::new();
                ext_search::pull_bodies(&engine, kind, &missing, |name, body| {
                    if let Ok(mut d) = done2.lock() {
                        *d += 1;
                    }
                    out.push((name.to_string(), body));
                })
                .await;
                out
            });
            // 进度：100ms 看一眼，**变了才 `cx.notify()`**（同 SSE 合帧那条规矩：
            // 每读一条就重画一次会把列表打成幻灯片）。这一趟结束 / 取消就退出。
            let mut last = usize::MAX;
            let got = loop {
                if task.is_finished() {
                    break task.await;
                }
                let now = done.lock().map(|d| *d).unwrap_or(0);
                let alive = this
                    .update(cx, |this, cx| {
                        // 槽位**是这一趟出发时的**（`slot` 在闭包外捕获）：拉的过程中
                        // 用户可能切了段，按当前段写会把正文塞进别人的缓存。
                        let alive = this.resources.bodies[slot].is_current(generation);
                        if alive && now != last {
                            this.resources.bodies[slot].progress(generation, now);
                            cx.notify();
                        }
                        alive
                    })
                    .unwrap_or(false);
                if !alive {
                    // 取消了：等任务自己跑完再走（不 abort —— 已经拉到的几条留着不白花），
                    // 结果下面按 `is_current` 丢掉。
                    break task.await;
                }
                last = now;
                smol::Timer::after(std::time::Duration::from_millis(100)).await;
            };
            let _ = this.update(cx, |this, cx| {
                // 取消了 / 又开了一趟：这一趟的结果作废（不写缓存、不改进度）。
                // 切段不算取消：那一趟拉的还是**原来那段**的正文，落回原槽位。
                if !this.resources.bodies[slot].is_current(generation) {
                    return;
                }
                match got {
                    Ok(rows) => {
                        for (name, body) in rows {
                            match body {
                                Some(b) => this.resources.bodies[slot].put(name, b),
                                // 拉不到不写成「没有正文」（那会让空态撒谎），只记一笔不再问。
                                None => this.resources.bodies[slot].mark_failed(&name),
                            }
                        }
                    }
                    Err(e) => log::warn!("读正文任务挂了：{e}"),
                }
                this.resources.bodies[slot].end_pull();
                cx.notify();
            });
        })
        .detach();
    }

    /// Desk#70：「取消」按钮 —— **真的回浏览态**，不弹错。
    ///
    /// 以前只 `cancel_pull()`：进度条没了，但搜索词和半套结果还挂在列表上 ——
    /// 用户按了「取消」却还在看一次搜到一半的结果（评审 D2）。现在两样一起清：
    ///
    /// 1. **词**：`InputState` 是唯一真相，清掉它列表那条 `visible_*` 过滤链就回到浏览态
    ///    （词空 = 不筛），行下的命中预览也跟着消失；
    /// 2. **进度**：`cancel_pull()` 涨代号，还在飞的那一趟回来对不上，不写缓存也不改进度。
    ///
    /// 已经拉到的几条正文**留着**：那是缓存不是结果，下次输入还能省一趟 HTTP
    /// （decisions 2026-12-05「取消不 abort 任务」）。
    pub(crate) fn resource_search_cancel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let slot = self.resources.slot();
        self.resources.bodies[slot].cancel_pull();
        self.resources.search[slot]
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    /// 当前段的仓探针：没拉过就拉一次（status + pending 并发），已有就吃缓存。
    /// `force` 把三段的缓存全清掉、只重拉当前段（写操作 / 手动刷新走这条）。
    /// 拉失败只标记 `failed`，不挡列表 —— 仓片自己降级成一行文案。
    pub(crate) fn ensure_repo_probe(&mut self, force: bool, cx: &mut Context<Self>) {
        let idx = self.resources.section.slot();
        if force {
            for p in self.resources.probe.iter_mut() {
                *p = RepoProbe::default();
            }
        }
        // 两半各自判缓存：status 到了、pending 没到（上回那一半失败）时也要补拉，
        // 不然仓片有分支名、抽屉永远「正在读」（两份缓存，不能拿一份当两半的证明）。
        let p = &self.resources.probe[idx];
        if p.loading || (p.status.is_some() && p.pending.is_some()) {
            return;
        }
        if self.resources.probe[idx].failed && !force {
            return;
        }
        let Some(engine) = self.engine.clone() else {
            return;
        };
        let repo = self.resources.section.repo();
        let key = repo.repo_key().to_string();
        self.resources.probe[idx].loading = true;
        self.resources.probe[idx].failed = false;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (status, pending) = tokio::join!(
                engine.repo_status(&key),
                engine.repo_pending(&key),
            );
            let _ = this.update(cx, |this, cx| {
                let p = &mut this.resources.probe[idx];
                p.loading = false;
                match status {
                    Ok(s) => p.status = Some(s),
                    Err(e) => {
                        p.failed = true;
                        log::warn!("仓状态拉不到（{key}）：{e}");
                    }
                }
                if let Ok(pen) = pending {
                    p.pending = Some(pen);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// ↗ 圆按钮：把这一段的远端仓在系统浏览器里打开。
    ///
    /// 只在 `status.remote` 存在时才画这个按钮，所以这里收到的应该是引擎给的 origin URL；
    /// 仍然再过一遍 `external_url` —— 远端字段是数据，不是信任状。打不开就说打不开，
    /// 别假装点成功了（点下去没反应算 bug）。
    pub(crate) fn open_repo_remote(&mut self, url: String, cx: &mut Context<Self>) {
        if open_external(&url) {
            return;
        }
        self.notify(
            format!("打不开这个远端地址：{url}"),
            crate::app::NoticeKind::Error,
            cx,
        );
    }

    /// COPY 路径条：走现有剪贴板通道，提示里说清「复制的是引擎那台机器上的路径」——
    /// 免得用户以为复制的是自己桌面上的路径。
    fn copy_repo_path(&mut self, path: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.clone()));
        self.notify(
            format!("已复制引擎那台机器上的路径：{path}"),
            crate::app::NoticeKind::Info,
            cx,
        );
    }

    pub(crate) fn resource_cat(&mut self, cat: Option<String>, cx: &mut Context<Self>) {
        let slot = self.resources.slot();
        if self.resources.cat[slot] == cat {
            return;
        }
        self.resources.cat[slot] = cat;
        self.resources.selected = None;
        // 只搜可见条目：换了类别，可见集合就变了，缺的那几条接着拉。
        self.resource_search_typed(cx);
        cx.notify();
    }

    pub(crate) fn resource_select(&mut self, sel: Selected, cx: &mut Context<Self>) {
        let name = sel.name_of().to_string();
        let is_ext = matches!(sel, Selected::Ext(_));
        // 换一条就丢掉上一份命中定位 —— 否则详情会照着别人的行号画高亮。
        if self.resources.focus_hit.as_ref().is_some_and(|f| f.name != name) {
            self.resources.focus_hit = None;
        }
        self.resources.selected = Some(sel);
        // 探针结果按名字存在 `ext_probe` 里，切走再切回照旧显示 —— 不在这里清、也不重跑。
        // Desk#42：进详情拉一次引用段。先清掉旧回包（404 / 未拉 = 整段不画），
        // 回包按 for_name 对照，切走时旧请求后到也不会盖掉新的一条。
        if is_ext {
            self.resources.ext_refs = ExtRefState { for_name: name.clone(), refs: None };
            self.refresh_ext_refs(name.clone(), cx);
            // Desk#67：进详情拉一次发布历史。详情段只要最近 3 行，所以按 `DETAIL_LIMIT`
            // 拉；点「全部 N 版 ›」进整页时**另按 `PAGE_LIMIT` 重拉一次** —— 复用这一趟
            // 就是「说了全部，实际只给了 50 条」（评审 C1）。
            // 拉不到 = 段里一句话，不画空表、也不猜「没发布过」。
            self.load_ext_history(name, crate::ext_history::DETAIL_LIMIT, cx);
        }
        cx.notify();
    }

    /// Desk#70：点列表行下的命中预览 —— 选中这一条，并记下「哪个文件第几行」，
    /// 详情就画代码页 + 高亮那一行（票面「点行进详情代码页并高亮命中行」）。
    pub(crate) fn resource_open_hit(
        &mut self,
        sel: Selected,
        path: String,
        line: u32,
        cx: &mut Context<Self>,
    ) {
        let name = sel.name_of().to_string();
        self.resource_select(sel, cx);
        self.resources.focus_hit = Some(HitFocus { name, path, line });
        cx.notify();
    }

    /// Desk#42：引用行的名字点一下就跳到它自己那一页。
    /// session 用名字查会话树拿 id（refs 是展示名，不是 id），找不到就只切页、不装作跳成功。
    fn open_ext_ref(&mut self, kind: &str, name: String, cx: &mut Context<Self>) {
        if kind == "session" {
            let id = self.sessions.iter().find(|s| s.name == name).map(|s| s.id);
            if let Some(id) = id {
                self.select_session(id, false, cx);
            } else {
                self.notify(
                    format!("会话「{name}」不在当前列表里 —— 可能已归档"),
                    crate::app::NoticeKind::Info,
                    cx,
                );
            }
            return;
        }
        self.switch_tab(crate::app::Tab::Triggers, cx);
        self.select_trigger(&name, cx);
    }

    /// 当前选中的扩展详情：GET /v1/extensions/refs?name=… 一次，不缓存、不订阅。
    /// 404 是「不知道」（没装 / 已归档 / 老引擎）→ 保持 `None`，整段不出现。
    fn refresh_ext_refs(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else { return };
        let Some(handle) = crate::TOKIO.get().cloned() else { return };
        let req_name = name.clone();
        cx.spawn(async move |this, cx| {
            let got = handle.spawn(async move { engine.refs(&req_name).await }).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(Ok(refs)) = got {
                    // 选中在飞行期间换过就丢弃旧回包。
                    if this.resources.ext_refs.for_name == name {
                        this.resources.ext_refs.refs = Some(refs);
                        cx.notify();
                    }
                }
                // 404 / 网络错：保留 None，不画段也不画红。
            });
        })
        .detach();
    }

    /// 结果 / 409 的原文都按名字留着，切走再切回不重跑；重跑用 `generation` 丢掉旧回话。
    pub(crate) fn resource_ext_probe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 能力齐了才发请求；灰掉理由由 capability.rs 单点给，UI 不自己编。
        if let Some(reason) = self.endpoint_disabled_reason("POST", "/v1/extensions/probe") {
            self.resources.ext_probe.error = Some(reason);
            cx.notify();
            return;
        }
        let name = self.resources.selected_name();
        if name.is_empty() {
            return;
        }
        if self.resources.ext_probe.busy {
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.resources.ext_probe.error = Some("还没连上引擎".to_string());
            cx.notify();
            return;
        };
        let generation = self.resources.ext_probe.generation.wrapping_add(1);
        self.resources.ext_probe.begin(name.clone(), generation);
        cx.notify();

        // 每秒只刷「已用 Ns」这一句：没有逐帧进度，也不模拟五步的节奏。
        // 1s 够了 —— 显示本身只到「秒」，无需 250ms 的高频重绘。
        let tick = cx.spawn_in(window, async move |this, cx| {
            loop {
                smol::Timer::after(std::time::Duration::from_millis(1000)).await;
                let mut running = false;
                let _ = this.update_in(cx, |this, _, cx| {
                    running = this.resources.ext_probe.busy;
                    if running {
                        cx.notify();
                    }
                });
                if !running {
                    break;
                }
            }
        });
        tick.detach();

        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = handle.spawn(async move { engine.probe(&name).await }).await;
            let _ = this.update_in(cx, |this, _, cx| {
                match res {
                    Ok(Ok(out)) => {
                        this.resources.ext_probe.finish(Some(out), None, generation);
                    }
                    // 非 2xx 的 error 原文照登：409 busy 尤其不能改写成「重试」。
                    Ok(Err(e)) => {
                        this.resources.ext_probe
                            .finish(None, Some(probe_error_text(e)), generation);
                    }
                    Err(e) => {
                        this.resources.ext_probe.finish(None, Some(format!("任务挂了：{e}")), generation);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

// ── 渲染 ───────────────────────────────────────────────────────────────

fn muted() -> u32 { t().p.muted }
fn line_color() -> u32 { t().p.line }
fn text_color() -> u32 { t().p.text }

/// 资源页整页：树 + 列表 + 详情三栏。
pub(crate) fn render(desk: &Desktop, cx: &mut Context<Desktop>, narrow: bool) -> AnyElement {
    use crate::resource_write::View;

    // 新建 / 编辑 / 发布都是**整页**：占满列表 + 详情那一块，不叠在列表上面。
    // 浏览才是三栏。四个视图互斥，同一时刻只有一个在画。
    let body = match desk.resources.view {
        View::New => crate::resource_write::render_new(desk, cx),
        View::Edit => crate::resource_write::render_edit(desk, cx),
        View::Variant => crate::resource_write::render_variant(desk, cx),
        View::Category => crate::resource_write::render_category(desk, cx),
        View::Trash => crate::resource_write::render_trash(desk, cx),
        View::Upstream => crate::upstream::render(desk, cx),
        // Desk#67：发布历史整页 —— 列表 + 详情那一块整块让位（左树留着，
        // 不然「我在哪个段」会丢）。Esc / 「← 回详情」返回。
        View::Browse if desk.resources.hist.page => {
            let mut root = div().flex().flex_row().flex_1().h_full().min_w(t().d(0.));
            if !narrow {
                root = root.child(render_tree(desk, cx, false));
            }
            root.child(crate::ext_history::render_page(desk, cx)).into_any_element()
        }
        View::Browse => {
            let mut root = div().flex().flex_row().flex_1().h_full().min_w(t().d(0.));
            if !narrow {
                root = root.child(render_tree(desk, cx, false));
            }
            // 窄窗的第二层：树**只换掉中间那一列**（列表的位置），右边的详情列照旧 ——
            // 树铺满整块的话详情列会被吃掉，看类别时反而没法对照条目（2026-11-23 反馈）。
            root = if narrow && desk.resources.narrow_col == ResCol::Tree {
                // 窄窗这一层是树顶替列表列 —— 仓片（仓名 / 分支 / N 处待发布 / 抽屉入口）
                // 必须跟着这一列一起走。以前它只属于列表列，于是窄窗一钻到「类别」层，
                // 底部仓库信息整块消失，发布入口也没了（2026-12-10 反馈）。
                root.child(
                    div()
                        .relative()
                        .h_full()
                        .flex()
                        .flex_col()
                        .min_h(t().d(0.))
                        .child(
                            div()
                                .flex_1()
                                .min_h(t().d(0.))
                                .child(render_tree(desk, cx, true)),
                        )
                        .child(repo_plaque(
                            &desk.resources,
                            desk.resources.publish.open,
                            cx,
                        ))
                        .child(crate::resource_write::render_publish_drawer(desk, cx)),
                )
            } else {
                // 仓片抽屉是 `absolute`，锚点是它的祖先里第一个 `relative`。
                // 列表列这一层加 `relative`，抽屉才贴在仓片上方，而不是飘到整页顶上。
                // 锚点只在浏览态需要：别的视图里没有仓片，也就没有抽屉。
                root.child(
                    div()
                        .relative()
                        .h_full()
                        .flex()
                        .flex_col()
                        .min_h(t().d(0.))
                        .child(render_list(desk, cx, narrow)),
                )
            };
            root.child(render_detail(desk, cx)).into_any_element()
        }
    };

    // 浮层压在整页上面，从下往上：换类别弹层 → 确认层 → 结果面板。
    // 只在真有浮层时套一层壳 —— 平时不多一层 flex，少一个「空的 flex_1 抢宽度」
    // 的机会（坑.md 64/94）。批量那两块（Desk#68）与确认层同一套摆法。
    let mut overlays: Vec<AnyElement> = Vec::new();
    if desk.resources.batch.picker.is_some() {
        overlays.push(scrim(crate::ext_batch::render_category_picker(desk, cx)));
    }
    if desk.resources.confirm.is_some() {
        overlays.push(crate::resource_write::render_confirm(desk, cx));
    }
    if desk.resources.batch.result.is_some() {
        overlays.push(scrim(crate::ext_batch::render_result(desk, cx)));
    }
    if overlays.is_empty() {
        return body;
    }
    let mut root = div()
        .relative()
        .flex()
        .flex_row()
        .flex_1()
        .h_full()
        .min_w(t().d(0.))
        .child(body);
    for layer in overlays {
        root = root.child(layer);
    }
    root.into_any_element()
}

/// 浮层壳：整块盖住 + 居中 + 一层暗底。确认层自己带这层壳（`render_confirm`），
/// 批量那两块共用这一份，别各写一遍 `absolute inset_0`。
fn scrim(inner: AnyElement) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(t().p.scrim))
        .child(inner)
        .into_any_element()
}

fn render_tree(desk: &Desktop, cx: &mut Context<Desktop>, narrow: bool) -> AnyElement {
    let r = &desk.resources;
    let (n_skills, n_prompts, n_ext) = counts(
        r.skills.as_ref(),
        r.prompts.as_ref(),
        r.ext_view(),
    );

    // 类别树：复用 category.rs 的纯函数，不第三次写 count + sort。
    // 词表来源只有 `vocab()` 一处（三段各不同），这里不再按段各拼一遍。
    //
    // 2026-12-08 拍板（demo `skill-tree` 方案 C）：树里**每一行都是能筛出一份列表的桶**。
    // 类别只列盘上真有的（零计数的词表条目不在树上占位），属性类（未分类 / 隐藏 / 默认）
    // 是**算出来的虚拟桶**，不落地、不建目录，靠记号 `∅` / `◌` 区分。
    let cats: Vec<String> = r.vocab();
    let (cat_nodes, special): (Vec<CatNode>, Vec<(&str, String)>) = match r.section {
        Section::Skills => {
            let skills = r.skills.as_ref().map(|s| s.skills.as_slice()).unwrap_or(&[]);
            (
                present_only(build_tree(&cats, skills.iter().map(|s| s.category.as_slice()))),
                r.skills.as_ref().map(|s| vec![
                    ("∅", format!("未分类  {}", s.skills.iter().filter(|x| x.category.is_empty() && !x.hidden).count())),
                    ("@hidden", format!("隐藏（模型看不见）  {}", hidden_skills(s).len())),
                    // 上游桶：跟「隐藏」一样是属性，不是类别。数字与 `上游 N 个源` 那一行同一口径
                    // （条目里带 `upstream` 脚注的有几条），免得两处各数一遍对不上。
                    ("@upstream", format!("上游  {}", s.skills.iter().filter(|x| x.upstream.is_some()).count())),
                ]).unwrap_or_default(),
            )
        }
        Section::Prompts => {
            let prompts = r.prompts.as_ref().map(|p| p.prompts.as_slice()).unwrap_or(&[]);
            (
                present_only(build_tree(&cats, prompts.iter().map(|p| p.category.as_slice()))),
                r.prompts.as_ref().map(|p| vec![
                    ("∅", format!("未分类  {}", p.prompts.iter().filter(|x| x.category.is_empty()).count())),
                    ("@default", format!("默认  {}", p.default.as_deref().unwrap_or("—"))),
                ]).unwrap_or_default(),
            )
        }
        Section::Extensions => {
            // 每条一个类别列表，交给 `build_tree` 去数（口径在 `ext_item_cats` 一处）。
            let items: Vec<Vec<String>> = r.exts.as_ref().map(ext_item_cats).unwrap_or_default();
            (
                present_only(build_tree(&cats, items.iter().map(|v| v.as_slice()))),
                vec![
                    ("@on", "启用中".into()),
                    ("@rebuild", "需重编".into()),
                    ("@stopped", "已停止".into()),
                    ("@bad", "加载失败".into()),
                    ("@legacy", "待重写".into()),
                    ("@builtin", "内置".into()),
                    ("@variant", "变体".into()),
                    ("@archived", "已归档".into()),
                ],
            )
        }
    };

    // 段按钮：三个段平铺，点谁换谁的列表。**不动 `narrow_col`** —— 筛选器不是导航。
    let seg_btn = |section: Section, n: usize, id: &'static str, cx: &mut Context<Desktop>| {
        let on = r.section == section;
        div()
            .id(ElementId::Name(id.into()))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.resource_section(section, cx);
            }))
            .flex_1()
            .py(t().d(7.))
            .text_size(t().fs(12.))
            .text_color(rgb(if on { t().p.accent_fg } else { muted() }))
            .bg(rgb(if on { t().p.accent_soft } else { t().p.panel }))
            .child(format!("{}  {n}", section.label()))
    };

    let slot = r.slot();
    let active = r.cat[slot].as_deref();
    // 上游**两处入口，各管一件事**（2026-12-08 拍板，demo C）：
    // - 树里一个属性桶 `上游 N`：筛出从别处同步来的条目（跟「隐藏」同类，不是类别）；
    // - 树下面一行 `上游 N 个源`：进上游那一页（源清单、检查更新）。
    // 只在技能段出现 —— 引擎那 12 条只挂 skills 私库，提示词 / 扩展点进来是空的。
    let upstream_entry = (r.section == Section::Skills)
        .then(|| crate::upstream::entry_row(desk.upstream.sources_len(), cx));
    let mut tree = div()
        .flex()
        .flex_col()
        .flex_1()
        .px(t().d(8.))
        .py(t().d(6.))
        .gap(t().d(1.))
;

    // 一棵树，不分档（2026-12-08 拍板，demo `skill-tree` 方案 C）：类别（目录）、
    // 属性（未分类 / 隐藏 / 默认 …）都在同一条列里，但**每一行都是能筛出一份列表的桶**。
    // 行的样子分两种：类别行能右键（改名 / 新建 / 删除），属性行只能点（它没有可改的东西）。
    {
        let renaming = r.cat_rename.as_ref();
        // 改名中的那一条即使 0 计数也得画：`present_only` 把它过滤掉，
        // 输入框就凭空消失（点了「改名」什么也没发生）。
        let renaming_path = renaming
            .filter(|rn| !rn.from.is_empty())
            .map(|rn| rn.from.as_str());
        for node in cat_nodes.iter().filter(|node| {
            node.count > 0 || node.has_children || renaming_path == Some(node.path.as_str())
        }) {
            let rn = renaming.filter(|rn| !rn.from.is_empty() && rn.from == node.path);
            tree = tree.child(match rn {
                Some(rn) => cat_editor_row(&node.path, node.depth, rn, cx),
                None => cat_live_row(
                    &node.label,
                    node.count,
                    active == Some(node.path.as_str()),
                    node.depth,
                    &node.path,
                    cx,
                ),
            });
        }
        // 属性桶：不是词表里的一条（不落地、不建目录），但能点、能筛。
        for (key, label) in &special {
            tree = tree.child(cat_row(label, active == Some(*key), 0, *key, cx));
        }
        // 底下一行「+ 加类别」：就地变输入框，**就在这一行变**（跳去顶上变
        // 是让人重新找位置，还是「点了就往下长」符合直觉）。跟改名共用一条提交路。
        match renaming.filter(|rn| rn.from.is_empty()) {
            Some(rn) => tree = tree.child(cat_editor_row("", 0, rn, cx)),
            None => tree = tree.child(
                div()
                    .id("res-cat-add")
                    .mt(t().d(8.))
                    .px(t().d(10.))
                    .py(t().d(5.))
                    .text_size(t().fs(11.5))
                    .text_color(rgb(muted()))
                    .hover(|h| h.bg(rgb(t().p.hover)).text_color(rgb(t().p.text_2)))
                    .child("+ 加类别")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.resource_cat_add_start(window, cx);
                    })),
            ),
        }
    }

    // 垃圾站单独一行：它不是一个筛选，是另一页（卸载过的东西不在清单里，
    // 混进类别树会被当成「另一个类别」）。
    if r.section == Section::Extensions {
        tree = tree.child(trash_row(r, cx));
    }

    div()
        // 宽窗是固定 248 的左栏；窄窗它顶替列表那一列，宽度就跟列表一样（不铺满）。
        .when(narrow, |el| el.w(t().d(crate::app::TEMPLATE_LIST_W)))
        .when(!narrow, |el| el.w(t().d(crate::app::PRESET_TREE_W)))
        .h_full()
        .flex()
        .flex_col()
        .border_r(t().d(1.))
        .border_color(rgb(line_color()))
        .bg(rgb(t().p.panel))
        .child(
            div()
                .px(t().d(12.))
                .pt(t().d(12.))
                .pb(t().d(8.))
                .flex()
                .items_center()
                .gap(t().d(6.))
                // 窄窗：这一层是「往上钻」出来的，得有回去的路 ——
                // 跟模板页那颗 `‹ 类别` 同一套（同一个位置、同一个手势）。
                .when(narrow, |el| {
                    el.child(
                        div()
                            .id("res-back-items")
                            .flex()
                            .items_center()
                            .gap(t().d(3.))
                            .h(t().d(20.))
                            .px(t().d(6.))
                            .rounded(t().r(5.))
                            .border(t().d(1.))
                            .border_color(rgb(t().p.line))
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.text_2))
                            .hover(|h| h.bg(rgb(t().p.hover)))
                            .child(Icon::new(IconName::ChevronLeft).size(t().d(12.)))
                            .child("条目")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.resources.narrow_col = ResCol::Items;
                                cx.notify();
                            })),
                    )
                })
                .child(
                    div()
                        .text_size(t().fs(13.))
                        .text_color(rgb(text_color()))
                        // 窄窗这一层只剩类别 —— 标题就叫类别，别写「资源」（筛选器不在这儿，
                        // 写着「资源」会让人以为段切换也在这儿，白白找一圈）。
                        .child(if narrow { "类别" } else { "资源" }),
                ),
        )
        // 筛选器（段 + 内容类型）只在宽窗跟着树走 —— 窄窗它们是列表头顶那一行，
        // 不搬进树：搬进来就变成「树里的层级」，点一下等于换列（2026-11-23 的错）。
        .when(!narrow, |el| {
            el.child(
                div()
                    .mx(t().d(10.))
                    .flex()
                    .gap(t().d(3.))
                    .rounded(t().r(7.))
                    .bg(rgb(t().p.hover))
                    .child(seg_btn(Section::Skills, n_skills, "res-seg-skills", cx))
                    .child(seg_btn(Section::Prompts, n_prompts, "res-seg-prompts", cx))
                    .child(seg_btn(Section::Extensions, n_ext, "res-seg-ext", cx)),
            )
        })
        .when_some(upstream_entry, |el, entry| {
            el.child(
                div()
                    .px(t().d(8.))
                    .pb(t().d(4.))
                    .border_t(t().d(1.))
                    .border_color(rgb(line_color()))
                    .child(entry),
            )
        })
        .child(tree)
        .into_any_element()
}

/// 筛选器要做的事：切段。
///
/// **筛选器不动 `narrow_col`**：它只决定「列表里是哪一批」，不决定「现在看到哪一层」。
/// 上一版把段按钮搬进窄窗的树里，点一下就把中间列换掉 —— 那是把筛选器当成了导航。
fn filter_pill(
    label: String,
    on: bool,
    id: &'static str,
    section: Section,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    div()
        .id(ElementId::Name(id.into()))
        .flex()
        .items_center()
        .h(t().d(22.))
        .px(t().d(7.))
        .rounded(t().r(6.))
        .text_size(t().fs(11.))
        .whitespace_nowrap()
        .when(on, |el| el.bg(rgb(t().p.accent_soft)).text_color(rgb(t().p.accent_fg)))
        .when(!on, |el| {
            el.text_color(rgb(t().p.text_2)).hover(|h| h.bg(rgb(t().p.hover)))
        })
        .child(label)
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.resource_section(section, cx);
        }))
        .into_any_element()
}

/// 扩展段 `⋯` 菜单里的一行。纯数据：渲染和判据共用一份，别在渲染里另写一遍顺序。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExtMenu {
    /// 重扫扩展目录。技能 / 提示词没有进程，改完文件即生效，所以只有这一段有。
    Reload,
    /// 垃圾站里有几份。
    Trash(usize),
}

/// `⋯` 里有哪些项、按什么顺序。
///
/// 垃圾站**空着不进菜单**：它在树里有一行、且常显（2026-11-23 的可见性判据），
/// 空着再给一个菜单项就是同一页两个入口。菜单这一项只在「刚卸载完、想回去看」
/// 时有用 —— 那时它必然非空。
pub(crate) fn ext_menu_items(trash_len: usize) -> Vec<ExtMenu> {
    // 类别不再进 `⋯`：三段统一的入口是「类别档里右键那一行」（改名 / 新建 / 删除），
    // 同一个动作只留一个入口，别在这儿再开一个（用户 2026-11-28 定的 B 方案）。
    let mut items = vec![ExtMenu::Reload];
    if trash_len > 0 {
        items.push(ExtMenu::Trash(trash_len));
    }
    items
}

/// 扩展段的段工具：一颗 `⋯`，动作进浮层菜单。
///
/// 0.9.27 及以前是并排三颗（重载 / 垃圾站 / 类别）。它们和段 pill 落在同一条
/// 视觉带上、又是两个层级，扫一眼像「段按钮被顶掉了」（2026-11-24 用户提的）；
/// 并排还会把 `+ 新建` 挤到窄窗边上。菜单交给 gpui-kit 的 `DropdownMenu`：
/// Esc / 点外面 / 翻边都由库管，本文件不另造浮层和开合状态。
fn more_btn(r: &ResourceState, cx: &mut Context<Desktop>) -> AnyElement {
    // 技能 / 提示词没有进程、词表、垃圾站：不画一颗点了没反应的按钮。
    if r.section != Section::Extensions {
        return div().into_any_element();
    }
    let trash_len = r.ext_trash.as_ref().map(|t| t.items.len()).unwrap_or(0);
    let items = ext_menu_items(trash_len);
    let this = cx.entity().downgrade();
    Button::new("res-ext-more")
        .ghost()
        .small()
        .compact()
        .icon(Icon::new(IconName::Ellipsis).size(t().d(15.)))
        .tooltip("扩展的更多动作")
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _window, _cx| {
            let mut menu = menu.min_w(t().d(158.));
            for item in items.clone() {
                menu = match item {
                    ExtMenu::Reload => {
                        let this = this.clone();
                        menu.item(PopupMenuItem::new("重载注册表").on_click(
                            move |_: &ClickEvent, window, cx: &mut App| {
                                let _ = this
                                    .update(cx, |this, cx| this.resource_ext_reload(window, cx));
                            },
                        ))
                    }
                    ExtMenu::Trash(n) => {
                        let this = this.clone();
                        menu.item(PopupMenuItem::separator()).item(
                            PopupMenuItem::new(format!("垃圾站 {n}")).on_click(
                                move |_: &ClickEvent, window, cx: &mut App| {
                                    let _ = this.update(cx, |this, cx| {
                                        this.resource_open_trash(window, cx)
                                    });
                                },
                            ),
                        )
                    }
                };
            }
            menu
        })
        .into_any_element()
}

fn cat_row(label: &str, on: bool, depth: usize, key: &str, cx: &mut Context<Desktop>) -> AnyElement {
    let key = key.to_string();
    div()
        .id(ElementId::Name(format!("res-cat-{}", key).into()))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            let next = if this.resources.cat[this.resources.slot()].as_deref() == Some(key.as_str()) {
                None
            } else {
                Some(key.clone())
            };
            this.resource_cat(next, cx);
            // 窄窗：点类别 = 往下钻到条目。不钻的话点了看不出变化（树还占着这一列）。
            // **只有真选中才钻**：再点一次是取消筛选，这时钻下去只会看到「全部」，
            // 让人以为点错了行（`未分类` 看着切了、`写作` 看着没切，就是这个）。
            if this.resources.cat[this.resources.slot()].is_some() {
                this.resources.narrow_col = ResCol::Items;
            }
            cx.notify();
        }))
        .flex()
        .px(t().d(10.))
        .py(t().d(5.))
        .pl(t().d(10. + depth as f32 * 12.))
        .rounded(t().r(5.))
        .text_size(t().fs(12.))
        .text_color(rgb(if on { t().p.accent_fg } else { text_color() }))
        .when(on, |el| el.bg(rgb(t().p.accent_soft)))
        .hover(|el| el.bg(rgb(t().p.row_hover)))
        .child(label.to_string())
        .into_any_element()
}

/// 类别行右键菜单。挂在 **app 那一层**画（坐标是窗口坐标），这一层只负责长什么样。
///
/// 为什么不用 gpui-kit 的 `ContextMenuExt`：那是「一整个列表共用一套菜单」的用法，
/// 而这里菜单要**记住是哪一行**（`path` 跟着菜单走），而且删除需要先过确认层 ——
/// 触发器页早就是这么做的（`triggers::cat_menu_overlay`），同一套办法，别再造一个。
pub(crate) fn cat_menu_overlay(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(menu) = desk.resources.cat_menu.as_ref() else {
        return div().into_any_element();
    };
    let (x, y) = (menu.x, menu.y);

    let path = menu.path.clone();
    let ren = path.clone();
    let del = path.clone();

    let row = |id: &'static str, text: String, danger: bool| {
        div()
            .id(id)
            .flex()
            .items_center()
            .px(t().d(10.))
            .h(t().d(28.))
            .rounded(t().r(5.))
            .text_size(t().fs(11.5))
            .text_color(rgb(if danger { t().p.danger } else { t().p.text }))
            .cursor_pointer()
            .hover(|h| h.bg(rgb(t().p.hover)))
            .child(text)
    };

    div()
        // **必须 `inset_0`，不能只写 `absolute + size_full`**：绝对定位元素没给
        // left/top 时停在「前一个兄弟之后」的静态位置 —— body 的头一个孩子是满高的
        // 壳子，于是这层浮层被摆到 y=820 之下，画得出来、看不见（2026-11-28 踩的坑）。
        .absolute()
        .inset_0()
        .child(
            div()
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _, cx| {
                        this.resource_cat_menu_close(cx);
                    }),
                ),
        )
        .child(
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(t().d(172.))
                .flex()
                .flex_col()
                .p(t().d(4.))
                .rounded(t().r(7.))
                .bg(rgb(t().p.overlay))
                .border(t().d(1.))
                .border_color(rgb(t().p.line))
                // 面板本身要吃住鼠标：不吃的话点击穿到底下那行类别，等于「又点了一次」
                // → 选中它并钻进列表，菜单项永远点不到（坑.md 59 同一族）。
                // 用 `block_mouse_except_scroll` 而不是 `occlude`：滚轮还得能滚菜单。
                .block_mouse_except_scroll()
                .child(row("res-cat-rename", "改名…".into(), false).on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.resource_cat_rename_start(ren.clone(), window, cx);
                    }),
                ))
                .child(row("res-cat-new", "新建类别…".into(), false).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.resource_cat_menu_close(cx);
                        this.resource_cat_add_start(window, cx);
                    }),
                ))
                .child(
                    div()
                        .h(t().d(1.))
                        .mx(t().d(6.))
                        .my(t().d(4.))
                        .bg(rgb(t().p.line_soft)),
                )
                .child(row("res-cat-remove", "删除…".into(), true).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.resource_ask_cat_remove(del.clone(), cx);
                    }),
                ))
                .child(
                    div()
                        .px(t().d(10.))
                        .pb(t().d(4.))
                        .text_size(t().fs(10.))
                        .line_height(t().d(15.))
                        .text_color(rgb(muted()))
                        .child("改名 / 删除会连带改写挂着它的条目"),
                ),
        )
        .into_any_element()
}

/// 类别档里的一行：能点（筛选）、能右键（菜单）。
///
/// 系统档的 `cat_row` 没有右键 —— 那些行没有能改的东西，给它挂菜单就是骗人。
fn cat_live_row(
    label: &str,
    count: usize,
    on: bool,
    depth: usize,
    key: &str,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    let key = key.to_string();
    let menu_key = key.clone();
    div()
        .id(ElementId::Name(format!("res-cat-{key}").into()))
        .on_click(cx.listener({
            let key = key.clone();
            move |this, _: &ClickEvent, _, cx| {
                let next =
                    if this.resources.cat[this.resources.slot()].as_deref() == Some(key.as_str()) {
                        None
                    } else {
                        Some(key.clone())
                    };
                this.resource_cat(next, cx);
                // 窄窗钻到列表，跟属性行同一个规矩（只有真选中才钻）。
                if this.resources.cat[this.resources.slot()].is_some() {
                    this.resources.narrow_col = ResCol::Items;
                }
                cx.notify();
            }
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                // `ev.position` 是**窗口坐标**，而浮层挂在标题栏下面那一层：Linux 自绘
                // 标题栏占掉顶部 34px（`chrome::TITLE_BAR_H`），不减掉的话菜单会比光标
                // 低 34px —— 看着像「没对准」，点起来还会点空。
                this.resource_cat_menu(
                    menu_key.clone(),
                    ev.position.x.into(),
                    (ev.position.y - px(MENU_TOPBAR)).into(),
                    cx,
                );
            }),
        )
        .flex()
        .items_center()
        .px(t().d(10.))
        .py(t().d(5.))
        .pl(t().d(10. + depth as f32 * 12.))
        .rounded(t().r(5.))
        .text_size(t().fs(12.))
        .text_color(rgb(if on { t().p.accent_fg } else { text_color() }))
        .cursor_pointer()
        .when(on, |el| el.bg(rgb(t().p.accent_soft)))
        .hover(|el| el.bg(rgb(t().p.row_hover)))
        .child(label.to_string())
        .child(div().flex_1())
        .child(
            div()
                .text_size(t().fs(11.))
                .text_color(rgb(muted()))
                .child(count.to_string()),
        )
        .into_any_element()
}

/// 就地改名 / 就地新增那一行：输入框顶掉标签，下面一行「改名 / 取消 + 错误」。
///
/// 为什么不用浮层：改个名字弹一层对话框，等于把「一行的事」升格成「一页的事」；
/// 而删除反过来 —— 那一层确认必须留住（不可逆）。同名两件事不同重量。
fn cat_editor_row(from: &str, depth: usize, rn: &CatRename, cx: &mut Context<Desktop>) -> AnyElement {
    let typing = !from.is_empty();
    let busy = rn.busy;
    let mut row = div()
        .flex()
        .flex_col()
        .gap(t().d(4.))
        .px(t().d(6.))
        .py(t().d(4.))
        .pl(t().d(6. + depth as f32 * 12.));
    row = row.child(div().h(t().d(26.)).child(Input::new(&rn.input).appearance(true)));
    let mut btns = div().flex().items_center().gap(t().d(6.));
    btns = btns.child(
        div()
            .id("res-cat-rename-ok")
            .px(t().d(7.))
            .py(t().d(2.))
            .rounded(t().r(5.))
            .bg(rgb(t().p.accent))
            .text_size(t().fs(11.))
            .text_color(rgb(t().p.on_accent))
            .when(busy, |el| el.opacity(0.5))
            .child(if busy {
                "保存中…"
            } else if typing {
                "改名"
            } else {
                "加进词表"
            })
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.resource_cat_rename_submit(window, cx);
            })),
    );
    btns = btns.child(
        div()
            .id("res-cat-rename-no")
            .px(t().d(7.))
            .py(t().d(2.))
            .rounded(t().r(5.))
            .border(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .text_size(t().fs(11.))
            .text_color(rgb(muted()))
            .hover(|el| el.text_color(rgb(t().p.text_2)))
            .child("取消")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.resource_cat_rename_cancel(cx);
            })),
    );
    btns = btns.child(div().flex_1()).child(
        div()
            .text_size(t().fs(10.))
            .text_color(rgb(muted()))
            .child("↵ 落盘"),
    );
    row = row.child(btns);
    if let Some(err) = rn.err.as_ref() {
        row = row.child(
            div()
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.danger))
                .child(err.clone()),
        );
    }
    // Esc 取消。挂在整行上：输入框自己不吃 Esc（它只吃字符键与回车）。
    row.on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
        if ev.keystroke.key == "escape" {
            this.resource_cat_rename_cancel(cx);
        }
    }))
    .into_any_element()
}

/// 扩展清单归一成「每条一个类别列表」——树和未分类计数共用这一份，
/// 别在渲染里再数一遍（两处数法迟早不一致）。
fn ext_item_cats(exts: &Extensions) -> Vec<Vec<String>> {
    if exts.items.is_empty() {
        exts.catalog
            .iter()
            .map(|x| x.category.clone())
            .chain(exts.archived.iter().map(|x| x.category.clone()))
            .collect()
    } else {
        exts.items
            .iter()
            .map(|x| x.category.clone().into_iter().collect())
            .collect()
    }
}

/// 这一段的「未分类」有几条。口径跟树里那行一致（技能排除 hidden —— 隐藏的不在人
/// 能看见的清单里，数进来就是多一条找不到的）。
fn uncat_count(r: &ResourceState) -> usize {
    match r.section {
        Section::Skills => r
            .skills
            .as_ref()
            .map(|s| {
                s.skills
                    .iter()
                    .filter(|x| x.category.is_empty() && !x.hidden)
                    .count()
            })
            .unwrap_or(0),
        Section::Prompts => r
            .prompts
            .as_ref()
            .map(|p| p.prompts.iter().filter(|x| x.category.is_empty()).count())
            .unwrap_or(0),
        Section::Extensions => r
            .exts
            .as_ref()
            .map(|e| ext_item_cats(e).iter().filter(|c| c.is_empty()).count())
            .unwrap_or(0),
    }
}

/// 垃圾站那一行。数字是「有几份」——同一扩展卸载过两次就是两份，别拿扩展数糊弄。
fn trash_row(r: &ResourceState, cx: &mut Context<Desktop>) -> AnyElement {
    let n = r.ext_trash.as_ref().map(|t| t.items.len()).unwrap_or(0);
    let on = r.view == crate::resource_write::View::Trash;
    // **空着也显示**：它是「另一页」的入口，不是筛选。藏起来的时候人只会觉得
    // 「这版本没做垃圾站」——2026-11-23 在真机上就被这么问过。
    div()
        .id("res-trash")
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.resources.narrow_col = ResCol::Items;
            this.resource_open_trash(window, cx);
        }))
        .flex()
        .px(t().d(10.))
        .py(t().d(5.))
        .mt(t().d(6.))
        .rounded(t().r(5.))
        .text_size(t().fs(12.))
        .text_color(rgb(if on { t().p.accent_fg } else { muted() }))
        .when(on, |el| el.bg(rgb(t().p.accent_soft)))
        .hover(|el| el.bg(rgb(t().p.row_hover)))
        .child(format!("垃圾站  {n}"))
        .into_any_element()
}

/// 资源页中间列底部的仓片（三段共用一套）。
///
/// 形态照 `demo/repo-footer/v02` 的 03：上段是 GitHub mark、仓名、`分支 · N 处待发布`、
/// 以及「有 remote 才有」的 ↗；下段一条 hairline 隔开的路径条 + COPY。高约 70。
/// 三段只差数据：仓名 / 分支 / 路径 / 处数。
fn repo_plaque(r: &ResourceState, drawer_open: bool, cx: &mut Context<Desktop>) -> AnyElement {
    let idx = r.section.slot();
    let repo = r.section.repo();
    let probe = &r.probe[idx];

    // status 拉失败：只降级这一行，不挡列表（列表照常可看）。
    if probe.failed {
        return div()
            .flex_none()
            .border_t(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .px(t().d(12.))
            .py(t().d(9.))
            .text_size(t().fs(10.))
            .text_color(rgb(muted()))
            .child("仓状态暂时拿不到")
            .into_any_element();
    }
    let Some(status) = probe.status.as_ref() else {
        // 还没拉回来：先不占位（拉到就出来，不闪一个空壳）。
        return div().into_any_element();
    };

    // 仓名：合仓后三个段共用一个仓（`/opt/Nous-Library/Skill`），显示成
    // 「Nous-Library / Skill」—— 只取末段会看成三个独立仓。
    let name = {
        let mut parts = status.root.trim_end_matches('/').rsplit('/');
        let last = parts.next().filter(|s| !s.is_empty());
        let parent = parts.next().unwrap_or_default();
        match last {
            Some(last) if parent.ends_with("Nous-Library") => {
                format!("{parent} / {last}")
            }
            Some(last) => last.to_string(),
            None => repo.label().to_string(),
        }
    };

    let full_branch = status
        .branch
        .clone()
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| "—".to_string());
    let branch_disp = ellipsis_middle(&full_branch, BRANCH_MAX_CHARS);
    let count = probe
        .pending
        .as_ref()
        .map(|p| pending_unit_count(repo, &p.units));

    // 徽标：28 方框 + 16px GitHub mark；脏时右下角一颗白点。
    let mut avatar = div()
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(t().d(28.))
        .rounded(t().r(6.))
        .border(t().d(1.))
        .border_color(rgb(t().p.text).opacity(0.28))
        .bg(rgb(t().p.panel))
        .child(
            Icon::empty()
                .data(GH_MARK)
                .with_size(Size::Size(t().d(16.)))
                .text_color(rgb(t().p.text_2)),
        );
    if status.dirty {
        avatar = avatar.child(
            div()
                .absolute()
                .bottom(t().d(-2.))
                .right(t().d(-2.))
                .flex()
                .items_center()
                .justify_center()
                .size(t().d(9.))
                .rounded_full()
                .bg(rgb(t().p.panel))
                .child(div().size(t().d(5.)).rounded_full().bg(rgb(t().p.text))),
        );
    }

    // 元信息：`分支 · N 处待发布`。分支超宽走中间省略，**完整值进 tooltip**
    // （截断了才挂：没截断的 tooltip 是噪声）。
    let truncated = branch_disp != full_branch;
    let tip = full_branch.clone();
    let mut branch_el = div()
        .id(("res-repo-branch", idx))
        .font_family("JetBrainsMono")
        .text_color(rgb(muted()))
        .child(branch_disp);
    if truncated {
        // `Div::tooltip` 要一个 view builder，不接字符串 —— 这就是 #23 当时没挂上的原因。
        // 走 gpui-component 的 `Tooltip`（它自己是个 view，`build` 直接给 AnyView）。
        branch_el = branch_el.tooltip(move |window, cx| {
            Tooltip::new(tip.clone()).build(window, cx)
        });
    }
    let mut meta = div()
        .flex()
        .items_center()
        .gap(t().d(5.))
        .text_size(t().fs(10.))
        .text_color(rgb(muted()))
        .whitespace_nowrap()
        .child(branch_el);
    if let Some(n) = count {
        meta = meta
            .child(div().text_color(rgb(t().p.text).opacity(0.4)).child("·"))
            .child(
                div()
                    .text_color(rgb(t().p.text_2))
                    .child(format!("{n} 处待发布")),
            );
    }

    let body = div()
        .flex_1()
        .min_w(t().d(0.))
        .flex()
        .flex_col()
        .gap(t().d(3.))
        .child(
            div()
                .truncate()
                .text_size(t().fs(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(text_color()))
                .child(name),
        )
        .child(meta);

    // 点仓片 = 打开仓片抽屉（待发布清单 / 勾选 / 发布）。以前这里什么都不做，
    // 一个长得像按钮的块点下去没反应，发布入口只剩右上角那一个。
    let open_drawer = drawer_open;
    let mut top = div()
        .id("res-repo-plaque")
        .flex()
        .items_center()
        .gap(t().d(11.))
        .px(t().d(12.))
        .pt(t().d(10.))
        .pb(t().d(9.))
        .cursor_pointer()
        .when(open_drawer, |el| el.bg(rgb(t().p.panel_alt)))
        .hover(|el| el.bg(rgb(t().p.panel_alt)))
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            let open = !this.resources.publish.open;
            this.resource_publish_open(open, window, cx);
        }))
        .child(avatar)
        .child(body);
    // 没有 remote 就不画那个 → 圆按钮（不猜、不降级）。有就真能点：系统浏览器打开。
    if let Some(remote) = status.remote.clone().filter(|r| !r.is_empty()) {
        let tip = remote.clone();
        top = top.child(
            div()
                .id("res-repo-open")
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(t().d(26.))
                .rounded_full()
                .border(t().d(1.))
                .border_color(rgb(t().p.text).opacity(0.28))
                .cursor_pointer()
                .hover(|el| el.bg(rgb(t().p.hover)))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                // 点 ↗ 只该开浏览器，不该顺手把抽屉也拉开（外层仓片整块是可点的）。
                .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.stop_propagation()))
                .child(
                    Icon::empty()
                        .data(ARROW_UP_RIGHT)
                        .with_size(Size::Size(t().d(12.)))
                        .text_color(rgb(t().p.text_2)),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_repo_remote(remote.clone(), cx);
                })),
        );
    }

    // 下段路径条：`/opt/Nous-skills` + COPY，一条 14% hairline 隔开。
    let path = status.root.clone();
    let copy_path = path.clone();
    let bar = div()
        .flex()
        .items_center()
        .gap(t().d(6.))
        .pl(t().d(12.))
        .pr(t().d(8.))
        .pt(t().d(5.))
        .pb(t().d(6.))
        .border_t(t().d(1.))
        .border_color(rgb(t().p.text).opacity(0.14))
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .truncate()
                .text_size(t().fs(9.5))
                .font_family("JetBrainsMono")
                .text_color(rgb(muted()))
                .child(path),
        )
        .child(
            div()
                .id("res-repo-copy")
                .flex_none()
                .cursor_pointer()
                .text_size(t().fs(8.5))
                .text_color(rgb(muted()))
                .hover(|el| el.text_color(rgb(text_color())))
                // COPY 同上：只复制，不拉抽屉。
                .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.stop_propagation()))
                .child("COPY")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.copy_repo_path(copy_path.clone(), cx);
                })),
        );

    div()
        .flex_none()
        .flex()
        .flex_col()
        .border_t(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .bg(rgb(t().p.panel))
        .child(top)
        .child(bar)
        .into_any_element()
}

fn render_list(desk: &Desktop, cx: &mut Context<Desktop>, narrow: bool) -> AnyElement {
    let r = &desk.resources;
    let slot = r.slot();
    let cat = r.cat[slot].as_deref();
    // 搜索词的唯一真相是这个 `InputState`，跟左栏会话搜索一个套路 —— 不再另存一份。
    let q = r.search[slot].read(cx).value().trim().to_string();

    let mut list = div()
        .w(t().d(crate::app::TEMPLATE_LIST_W))
        .h_full()
        .flex()
        .flex_col()
        .border_r(t().d(1.))
        .border_color(rgb(line_color()))
        .bg(rgb(t().p.panel));

    // 「+ 新建」跟着当前段走：在技能段建技能、提示词段建提示词、扩展段建扩展。
    let new_kind = match r.section {
        Section::Skills => crate::resource_write::Kind::Skill,
        Section::Prompts => crate::resource_write::Kind::Prompt,
        Section::Extensions => crate::resource_write::Kind::Ext,
    };
    // 筛选器上的数字跟树里那几行**同一口径** —— 一处算（`counts`），不许两处各数一遍。
    let (n_skills, n_prompts, n_ext) = counts(r.skills.as_ref(), r.prompts.as_ref(), r.ext_view());

    // 「+ 新建」跟着当前段走：在技能段建技能、在扩展段建扩展。
    let new_btn = |cx: &mut Context<Desktop>| {
        div()
            .id("res-new")
            .flex()
            .items_center()
            .h(t().d(22.))
            .px(t().d(8.))
            .rounded(t().r(6.))
            .bg(rgb(t().p.accent))
            .text_size(t().fs(11.))
            .text_color(rgb(t().p.on_accent))
            .hover(|el| el.bg(rgb(t().p.accent_hover)))
            .child("+ 新建")
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.resource_new(new_kind, window, cx);
            }))
            .into_any_element()
    };
    // 段工具：扩展段才有一颗 `⋯`（宽窗在标题栏右边，窄窗在第二行右边），
    // 点开是 重载 / 类别词表 / 垃圾站。技能、提示词段没有这一层。
    let tools = |cx: &mut Context<Desktop>| more_btn(r, cx);

    list = list.child(if narrow {
        // 窄窗：段筛选器就待在列表头顶，**不搬进树** —— 搬进树它们就变成层级，
        // 点一下等于把这一列换掉（2026-11-23 被指出的错）。树上只有类别。
        // 三个段一行排开（技能 / 提示词 / 扩展）；第二行左边新建、右边该段的工具。
        div()
            .flex()
            .flex_col()
            .gap(t().d(6.))
            .px(t().d(10.))
            .pt(t().d(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(t().d(4.))
                    .child(
                        div()
                            .id("res-open-tree")
                            .flex()
                            .items_center()
                            .gap(t().d(3.))
                            .h(t().d(22.))
                            .px(t().d(7.))
                            .rounded(t().r(6.))
                            .border(t().d(1.))
                            .border_color(rgb(t().p.line))
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.text_2))
                            .hover(|h| h.bg(rgb(t().p.hover)))
                            .child(Icon::new(IconName::Menu).size(t().d(12.)))
                            .child("类别")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.resources.narrow_col = ResCol::Tree;
                                cx.notify();
                            })),
                    )
                    .child(filter_pill(
                        format!("技能  {n_skills}"),
                        r.section == Section::Skills,
                        "res-seg-skills",
                        Section::Skills,
                        cx,
                    ))
                    .child(filter_pill(
                        format!("提示词  {n_prompts}"),
                        r.section == Section::Prompts,
                        "res-seg-prompts",
                        Section::Prompts,
                        cx,
                    ))
                    .child(filter_pill(
                        format!("扩展  {n_ext}"),
                        r.section == Section::Extensions,
                        "res-seg-ext",
                        Section::Extensions,
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(t().d(4.))
                    .child(new_btn(cx))
                    .when(r.section == Section::Extensions, |el| {
                        el.child(crate::ext_batch::select_button(desk, cx))
                    })
                    .child(div().flex_1())
                    .child(tools(cx)),
            )
            .into_any_element()
    } else {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(t().d(6.))
            .px(t().d(12.))
            .pt(t().d(10.))
            .child(
                div()
                    .text_size(t().fs(12.))
                    .text_color(rgb(text_color()))
                    .child(r.section.label()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(t().d(6.))
                    .when(r.section == Section::Extensions, |el| {
                        el.child(crate::ext_batch::select_button(desk, cx))
                    })
                    .child(tools(cx))
                    .child(new_btn(cx)),
            )
            .into_any_element()
    });

    // 搜索框：三段各一份，切段时词还在。suffix 写命中数（空词写总数），
    // 跟左栏会话搜索同一个样式 —— 一行省下来就是列表的 20px。
    let total = match r.section {
        Section::Skills => r.skills.as_ref().map(|s| s.skills.iter().filter(|x| !x.hidden).count()).unwrap_or(0),
        Section::Prompts => r.prompts.as_ref().map(|p| p.prompts.len()).unwrap_or(0),
        // 老形状（没有 `items`）只有 `catalog`；新形状按段按钮同一口径数。
        Section::Extensions => match r.ext_view() {
            Some(view) if view.exts.items.is_empty() => view.exts.catalog.len(),
            Some(view) => view.exts.items.len() + view.variant_count() + view.archived_count(),
            None => 0,
        },
    };
    // Desk#70：词非空且这一段正文没拉齐 → 「读正文… N/M」+ 细进度条 + 取消。
    // 拉齐之后这一块整块不出现（进度条常驻等于让用户以为一直在读）。
    let progress = if q.is_empty() { None } else { r.bodies[slot].progress_text() };
    let ratio = r.bodies[slot].progress_ratio();
    list = list.child(
        div()
            .px(t().d(10.))
            .pt(t().d(10.))
            .pb(t().d(8.))
            .child(
                Input::new(&r.search[slot])
                    .small()
                    .cleanable(true)
                    .prefix(Icon::new(IconName::Search).text_color(rgb(t().p.faint)).size(t().d(14.)))
                    .suffix(
                        div()
                            .flex_none()
                            .text_size(t().fs(11.))
                            .text_color(rgb(muted()))
                            .child(format!("{total}")),
                    ),
            )
            .when_some(progress, |el, line| {
                el.child(
                    div()
                        .mt(t().d(5.))
                        .flex()
                        .items_center()
                        .gap(t().d(6.))
                        .child(
                            div()
                                .flex_none()
                                .text_size(t().fs(11.))
                                .text_color(rgb(muted()))
                                .child(line),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h(t().d(3.))
                                .rounded(t().r(2.))
                                .overflow_hidden()
                                .bg(rgb(t().p.hover))
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative(ratio.max(0.02)))
                                        .bg(rgb(t().p.accent)),
                                ),
                        )
                        .child(
                            div()
                                .id("res-search-cancel")
                                .flex_none()
                                .cursor_pointer()
                                .text_size(t().fs(11.))
                                .text_color(rgb(muted()))
                                .hover(|el| el.underline())
                                .child("取消")
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.resource_search_cancel(window, cx);
                                })),
                        ),
                )
            }),
    );

    // 上游有变更时的那条带子：**只在有变更时出现**。它不是唯一入口（详情 kv 那行常驻、
    // 树里「上游」那行常驻），所以忽隐忽现不违反「空着也显示」—— 那条规矩针对唯一入口。
    if r.section == Section::Skills
        && let Some((newer, drift)) = desk.upstream.change_counts()
        && newer + drift > 0
    {
        list = list.child(crate::upstream::banner(newer, drift, cx));
    }

    if let Some(e) = &r.error {
        list = list.child(
            div()
                .mx(t().d(10.))
                .mb(t().d(6.))
                .px(t().d(8.))
                .py(t().d(6.))
                .rounded(t().r(6.))
                .bg(rgb(t().p.danger_soft))
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.danger_fg))
                .child(e.clone()),
        );
    }

    let mut body = div().flex().flex_col().flex_1();

    // Desk#70：搜索态。词来自上面那个 `InputState`（唯一真相），正文命中来自这一段的缓存。
    let sv = SearchView { toks: ext_search::tokens(&q), index: &r.bodies[slot] };
    let searching = sv.active();
    // 这一列画了几行 —— 空态只在**一行都没画**时出（否则是「有条目还喊空」）。
    let mut painted = 0usize;
    // 这一趟已经算出来的**可见条目名**（原顺序）。空态与批量候选集都复用它 ——
    // 以前空态每帧再调一次 `desk.visible_names()`（整列重算 + 一次 `Vec<String>` 克隆），
    // 正是「慢得莫名其妙」那一类（评审 B6）。
    let mut visible: Vec<String> = Vec::new();

    match r.section {
        Section::Skills => {
            if let Some(skills) = r.skills.as_ref() {
                if cat == Some("@hidden") {
                    // 隐藏档不搜（那一档本来就只列隐藏的），画了几行就记几行 ——
                    // 否则搜着词切到这一档会冒出「名字、摘要、正文里都没有」。
                    painted = hidden_skills(skills).len();
                    visible.extend(hidden_skills(skills).iter().map(|s| s.name.clone()));
                    for s in hidden_skills(skills) {
                        body = body.child(row_btn(
                            RowArgs {
                                name: s.name.clone(),
                                summary: s.description.clone().unwrap_or_default(),
                                tail: RowTail::plain("隐藏", t().p.muted),
                                sel: Selected::Skill(s.name.clone()),
                                hit: None,
                            },
                            &r.selected,
                            cx,
                        ));
                    }
                } else {
                    // 名字 / 摘要那层照旧（浏览态不受影响），正文命中在它上面**只加预览**：
                    // `merge_rows` 保持原 name 顺序（票面 A 方案），不重排。
                    // 这一趟算出来的**原顺序**也留着：空态那句「扫过 N 条」要用同一份
                    // 可见集合，别在下面再调一次 `visible_names()` 把整列重算一遍（评审 B6）。
                    let base = visible_skills(skills, cat, if searching { "" } else { &q });
                    visible.extend(base.iter().map(|s| s.name.clone()));
                    let rows = ext_search::merge_rows(base, |s| {
                        sv.probe(&[&s.name, s.description.as_deref().unwrap_or("")])
                    });
                    painted = rows.len();
                    for (s, hit) in rows {
                        let bad = !s.loadable();
                        // 一颗 chip，优先级高的赢：加载失败 > 未提交 > 上游有新版 > 本地改过。
                        // 「导入的还没提交」时先说「未提交」—— 先解决「只在这台机器上」，
                        // 再谈升级（decisions.md 2026-12-03）。
                        // 一颗 chip，优先级高的赢：加载失败 > 未提交 > 上游失联 > 上游有新版 > 本地改过。
                        // 「导入的还没提交」时先说「未提交」—— 先解决「只在这台机器上」，
                        // 再谈升级（decisions.md 2026-12-03）。死链排在「有新提交」前：
                        // 远端都没了，再说「上游有新提交」是假情报（Desk#31）。
                        let chip = if bad {
                            "加载失败"
                        } else if s.tracked == Some(false) {
                            "未提交"
                        } else if let Some(foot) = s.upstream.as_deref() {
                            match desk.upstream.story_of_foot(foot) {
                                Some(crate::upstream::Story::Dead) => "上游失联",
                                Some(crate::upstream::Story::Newer) => "上游有新提交",
                                Some(crate::upstream::Story::Drift) => "本地改过",
                                Some(crate::upstream::Story::Orphan) => "源已删除",
                                _ => "",
                            }
                        } else {
                            ""
                        };
                        let chip_color = if bad {
                            t().p.danger
                        } else if chip == "上游失联" {
                            t().p.danger_fg
                        } else {
                            muted()
                        };
                        body = body.child(row_btn(
                            RowArgs {
                                name: s.name.clone(),
                                summary: s.description.clone().unwrap_or_default(),
                                tail: RowTail::plain(chip, chip_color),
                                sel: Selected::Skill(s.name.clone()),
                                hit: hit_row(&hit, &sv, &Selected::Skill(s.name.clone()), cx),
                            },
                            &r.selected,
                            cx,
                        ));
                    }
                }
            } else {
                // 等的是技能清单 —— 以前这里误写成 `RowKind::Prompts`，
                // 于是「技能没拉到」会告诉用户「正在等提示词清单」。
                body = body.child(placeholder(r, RowKind::Skills, &q, cat, cx));
            }
        }
        Section::Prompts => {
            if let Some(prompts) = r.prompts.as_ref() {
                let base = visible_prompts(prompts, cat, if searching { "" } else { &q });
                visible.extend(base.iter().map(|p| p.name.clone()));
                let rows = ext_search::merge_rows(base, |p| {
                    sv.probe(&[
                        &p.name,
                        p.summary.as_deref().or(p.description.as_deref()).unwrap_or(""),
                    ])
                });
                painted = rows.len();
                for (p, hit) in rows {
                    let is_default = prompts.default.as_deref() == Some(p.name.as_str());
                    let chip = if is_default { "默认" } else if p.loadable() { "" } else { "加载失败" };
                    body = body.child(row_btn(
                        RowArgs {
                            name: p.name.clone(),
                            summary: p
                                .summary
                                .clone()
                                .or_else(|| p.description.clone())
                                .unwrap_or_default(),
                            tail: RowTail::plain(
                                chip,
                                if is_default { t().p.accent } else { muted() },
                            ),
                            sel: Selected::Prompt(p.name.clone()),
                            hit: hit_row(&hit, &sv, &Selected::Prompt(p.name.clone()), cx),
                        },
                        &r.selected,
                        cx,
                    ));
                }
            } else {
                body = body.child(placeholder(r, RowKind::Prompts, &q, cat, cx));
            }
        }
        Section::Extensions => {
            if let Some(view) = r.ext_view() {
                let base = ext_rows(view, desk.caps.as_ref(), cat, if searching { "" } else { &q });
                visible.extend(base.iter().map(|row| row.name.clone()));
                let rows = ext_search::merge_rows(base, |row| {
                    sv.probe(&[&row.name, row.summary.as_deref().unwrap_or("")])
                });
                painted = rows.len();
                // Desk#68：选择模式与浏览态是**两套行**。浏览态那套（`row_btn`）点一下进详情；
                // 选择态点一下只勾选 —— 一个元素两种语义最容易误选。
                // 搜索（Desk#70）只管「哪些行留下」，两套行都照它过滤：选择态里也搜得到，
                // 只是勾选框那套行不挂命中预览（勾选是批量动作，预览会挤掉引用数那行）。
                let batch = r.batch.mode;
                for (row, hit) in rows {
                    let (chip, chip_color, chip_danger) = row.chip();
                    if batch {
                        body = body.child(crate::ext_batch::row(
                            &row.name,
                            row.summary.as_deref().unwrap_or(""),
                            (chip, chip_color, chip_danger),
                            &row.category.join(" · "),
                            row.kind,
                            desk,
                            cx,
                        ));
                        continue;
                    }
                    // 9-C：草稿比档位更要紧 —— 同一右对齐槽位二选一，不画两个。
                    let tail = match pending_link_style(row.draft) {
                        Some((label, color)) => RowTail::pending(label, color),
                        None => RowTail::plain(chip, chip_color),
                    };
                    body = body.child(row_btn(
                        RowArgs {
                            name: row.name.clone(),
                            summary: row.summary.clone().unwrap_or_default(),
                            tail,
                            sel: Selected::Ext(row.name.clone()),
                            hit: hit_row(&hit, &sv, &Selected::Ext(row.name.clone()), cx),
                        },
                        &r.selected,
                        cx,
                    ));
                }
            } else {
                body = body.child(placeholder(r, RowKind::Exts, &q, cat, cx));
            }
        }
    }

    // Desk#70 镜头 6：第一次输入、正文还在路上 —— 这一列先给一句「在读什么」，
    // 不让列表空着让人以为「搜不到」。进度条本身在搜索框下面。
    if searching && painted == 0 && let Some(line) = r.bodies[slot].progress_text() {
        body = body.child(crate::states::inline(crate::states::Phase::loading(format!(
            "{line} —— 首屏只等这一趟，之后都从缓存搜"
        ))));
    }

    // Desk#70 空态：扫完了、一条都没命中 —— 必须说清「不是没搜」。
    // 还在读正文时这里不画空态（上面已经有进度条了，两句话一起出等于自相矛盾）。
    // 「不是没搜」这句话只有在**真扫过**时才成立：缓存没拉齐（还在飞 / 引擎没连上 /
    // 清单都还没到）就只画进度那一句，不许把「还没读」说成「读过了没有」。
    if searching
        && painted == 0
        && r.bodies[slot].progress_text().is_none()
        && r.bodies[slot].scanned_all(&visible)
        && !r.loading
        && r.error.is_none()
        && cat != Some("@hidden")
    {
        let (head, why) = ext_search::empty_text(
            &q,
            r.bodies[slot].scanned(),
            r.bodies[slot].files_scanned(),
        );
        body = body.child(crate::states::inline(crate::states::Phase::empty(head, Some(why))));
    }

    // 选择模式的这三块**只在选择模式里出现**：浏览态零污染（票面钉的）。
    if r.section == Section::Extensions {
        // 能勾的那批**要带档位**（`row_selectable` 按 `ExtKind` 判），所以这里仍走
        // `ext_selectable` —— 上面那份 `visible` 只有名字，拿它过滤会把「内置 / 变体
        // 不可勾」判错。空态与批量候选集复用 `visible` 已经省掉了那一份克隆。
        let selectable = ext_selectable(r, desk.caps.as_ref(), cat, &q);
        if r.batch.mode {
            list = list.child(crate::ext_batch::select_bar(desk, selectable, cx));
        }
        // 底部条压在**最底下**（demo 里它盖在仓片上面）：先仓片、后条，顺序反了条就悬在半空。
        return list
            .child(body)
            .child(repo_plaque(r, desk.resources.publish.open, cx))
            .child(crate::resource_write::render_publish_drawer(desk, cx))
            .when(r.batch.mode, |el| el.child(crate::ext_batch::bottom_bar(desk, false, cx)))
            .into_any_element();
    }
    // 仓片 + 它上面那张抽屉（抽屉锚在列表列这一层的 `relative` 上，见 `render` 的根）。
    list.child(body)
        .child(repo_plaque(r, desk.resources.publish.open, cx))
        .child(crate::resource_write::render_publish_drawer(desk, cx))
        .into_any_element()
}

/// 当前筛选下**能勾**的那些名字（全选三态与「全选」按钮共用这一份）。
///
/// 口径跟列表完全一致：先按同一套 `ext_rows` 摊平，再按 `row_selectable` 过滤 ——
/// 另算一遍就会出现「全选勾上的比看得见的多一条」。
pub(crate) fn ext_selectable(
    r: &ResourceState,
    caps: Option<&nous_engine::Capabilities>,
    cat: Option<&str>,
    q: &str,
) -> std::collections::BTreeSet<String> {
    let Some(view) = r.ext_view() else {
        return Default::default();
    };
    ext_rows(view, caps, cat, q)
        .into_iter()
        .filter(|row| crate::ext_batch::row_selectable(&row.name, row.kind))
        .map(|row| row.name)
        .collect()
}

/// 行下那一条预览（A 混排）。`RowHit::NameOnly` 走「名字命中」，`Body` 走预览行。
fn hit_row(
    hit: &RowHit,
    sv: &SearchView<'_>,
    sel: &Selected,
    cx: &mut Context<Desktop>,
) -> Option<AnyElement> {
    // 没在搜就什么都不挂 —— 浏览态的行跟加搜索之前**一字不差**（否则每一行都顶着
    // 一句「名字命中」，那是把「在搜」当成常态）。
    if !sv.active() {
        return None;
    }
    match hit {
        RowHit::NameOnly => Some(
            div()
                .pt(t().d(2.))
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.faint))
                .child("名字命中")
                .into_any_element(),
        ),
        RowHit::Body(hits) => {
            let (path, line) = hits.first()?;
            // 点预览行 = 进详情代码页并定位到这一行（票面「点行进详情代码页并高亮命中行」）。
            // 行本身已经能点进详情，但预览行是**具体的那个位置** —— 点它该落在那一行上。
            let (sel, path_s, line_n) = (sel.clone(), path.to_string(), line.line);
            let mut row = div()
                .id(ElementId::Name(
                    format!("res-hit-{}", sel.name_of()).into(),
                ))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.resource_open_hit(sel.clone(), path_s.clone(), line_n, cx);
                }))
                .mt(t().d(3.))
                .flex()
                .items_center()
                .gap(t().d(6.))
                .min_w(t().d(0.))
                .child(
                    div()
                        .flex_none()
                        .font_family(crate::board_art::mono())
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.accent_fg))
                        .child(format!("{path}:{}", line.line)),
                )
                .child(
                    div()
                        .flex()
                        .min_w(t().d(0.))
                        .overflow_hidden()
                        .font_family(crate::board_art::mono())
                        .text_size(t().fs(10.5))
                        .child(hl_segments(&line.text, sv)),
                );
            // 票面：「其余文件名以『还有 K 个文件命中：…』附在行下」。只报个数不算
            // 交代 —— 用户要知道**是哪几个**才决定要不要点进去（评审 D1）。
            // 最多点 3 个名字，多的用 `…` 收尾（一行放不下就不硬塞）。
            let more = hits.more_files();
            if !more.is_empty() {
                row = row.child(
                    div()
                        .flex_none()
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.faint))
                        .child(ext_search::more_files_text(&more)),
                );
            }
            // 「N 处命中」：这一条总共命中几行（多文件时跟上面那句一起说明「只看了第一条」）。
            row = row.child(
                div()
                    .flex_none()
                    .ml_auto()
                    .text_size(t().fs(10.5))
                    .text_color(rgb(t().p.faint))
                    .child(format!("{} 处命中", hits.total())),
            );
            Some(row.into_any_element())
        }
    }
}

/// 命中行原文，命中词垫底色（`<em>`）。
fn hl_segments(text: &str, sv: &SearchView<'_>) -> AnyElement {
    let mut row = div().flex().min_w(t().d(0.)).overflow_hidden().whitespace_nowrap();
    for (part, hot) in ext_search::highlight(text.trim(), &sv.toks) {
        let mut seg = div().flex_none().whitespace_nowrap();
        if hot {
            seg = seg.bg(rgb(t().p.accent_soft)).text_color(rgb(t().p.accent_fg));
        }
        row = row.child(seg.child(part));
    }
    row.into_any_element()
}

/// 哪一段在画占位（决定「在等什么」那句话）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowKind {
    Skills,
    Prompts,
    Exts,
}

impl RowKind {
    fn waiting(self) -> &'static str {
        match self {
            Self::Skills => "正在等引擎回技能清单",
            Self::Prompts => "正在等引擎回提示词清单",
            Self::Exts => "正在等引擎回扩展清单",
        }
    }
}

/// 这一段没有行可画时的三态。**空 / 在等 / 坏了** 由 [`crate::states`] 统一画，
/// 这里只负责把「为什么」说对：没拉到 ≠ 拉到了但是空的 ≠ 被筛掉。
fn placeholder(
    r: &ResourceState,
    kind: RowKind,
    q: &str,
    cat: Option<&str>,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    // 顺序有讲究：先判失败，再判在等，最后才是空 —— 反了会把「坏了」画成「在等」。
    if let Some(e) = r.error.as_deref() {
        // 失败一定能重拉：没有重试的失败只能靠切走再切回，那是把 bug 当操作习惯。
        return crate::states::view(
            crate::states::Phase::failed(e),
            Some(crate::states::retry_button(
                "resources-retry",
                "重新拉一次",
                cx.listener(|this, _: &ClickEvent, _, cx| this.load_resources(true, cx)),
            )),
        );
    }
    if r.loading {
        return crate::states::inline(crate::states::Phase::loading(kind.waiting()));
    }
    let filtered = !q.is_empty() || cat.is_some();
    if filtered {
        // 有数据但被筛掉了 —— 文案跟「真的一条都没有」必须不一样，否则用户会以为库空了。
        return crate::states::inline(crate::states::Phase::empty(
            "这一筛没有命中",
            Some("把关键字清掉，或者回到「全部」类别"),
        ));
    }
    let (head, why) = match kind {
        RowKind::Skills => (
            "引擎里还没有技能",
            "私库里放一个带 SKILL.md 的目录，重新拉一次就在这里",
        ),
        RowKind::Prompts => ("引擎里还没有提示词", "私库里放一个 .md，重新拉一次就在这里"),
        RowKind::Exts => ("这个引擎没有扩展", "发行版没装 ext 模块时这里一直是空的"),
    };
    crate::states::inline(crate::states::Phase::empty(head, Some(why)))
}

/// 行尾右对齐槽位：状态 chip 与草稿链接**二选一**。用枚举而不是两个可空字段
/// 来表达「要么 chip、要么 pending link」—— 两个都空 / 两个都画成了不可能状态。
enum RowTail {
    Chip { label: String, color: u32 },
    Pending { label: String, color: u32 },
}

impl RowTail {
    fn plain(chip: &str, chip_color: u32) -> Self {
        Self::Chip { label: chip.to_string(), color: chip_color }
    }

    fn pending(label: String, color: u32) -> Self {
        Self::Pending { label, color }
    }
}

/// 一行。搜索时行下多一条 `hit` 预览（Desk#70）；浏览态传 `None`，画出来跟加搜索之前一样。
struct RowArgs {
    name: String,
    summary: String,
    tail: RowTail,
    sel: Selected,
    /// Desk#70：行下那条命中预览（`None` = 没在搜 / 这一行没有预览可画）。
    hit: Option<AnyElement>,
}

fn row_btn(a: RowArgs, current: &Option<Selected>, cx: &mut Context<Desktop>) -> AnyElement {
    let RowArgs { name, summary, tail, sel, hit } = a;
    let (name, summary) = (name.as_str(), summary.as_str());
    let on = current.as_ref() == Some(&sel);
    // 点行尾「N 处待发布 ›」：先选中这一行，再进该条的发布视图（复用既有选中流，
    // 不顺着一整列同名 id 打开一个不属于任何条目的 Publish 页）。
    let pending_sel = sel.clone();
    let (chip, chip_color, pending) = match tail {
        RowTail::Chip { label, color } => (Some(label), color, None),
        RowTail::Pending { label, color } => (None, color, Some(label)),
    };
    div()
        .id(ElementId::Name(format!("res-row-{}", match &sel {
            Selected::Skill(n) | Selected::Prompt(n) | Selected::Ext(n) => n,
        }).into()))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.resource_select(sel.clone(), cx);
        }))
        .px(t().d(12.))
        .py(t().d(8.))
        .border_b(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .bg(rgb(if on { t().p.accent_soft } else { t().p.panel }))
        .hover(|el| el.bg(rgb(t().p.row_hover)))
        .child(
            div()
                .flex()
                .justify_between()
                .child(
                    div()
                        .text_size(t().fs(12.5))
                        .text_color(rgb(text_color()))
                        .child(name.to_string()),
                )
                .when_some(chip, |el, chip| el.child(
                    div()
                        .text_size(t().fs(10.))
                        .text_color(rgb(chip_color))
                        .child(chip),
                ))
                .when_some(pending, |el, pending| el.child(
                    div()
                        .id(ElementId::Name(format!("res-row-pending-{name}").into()))
                        .cursor_pointer()
                        .text_size(t().fs(11.))
                        .text_color(rgb(chip_color))
                        .hover(|el| el.underline())
                        .child(pending)
                        .on_click(|_: &ClickEvent, _, cx: &mut App| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.resource_select(pending_sel.clone(), cx);
                            this.resource_open_publish(cx);
                        })),
                )),
        )
        .child(
            div()
                .pt(t().d(3.))
                .text_size(t().fs(11.))
                .text_color(rgb(muted()))
                .line_height(t().d(16.))
                .child(summary.to_string()),
        )
        .when_some(hit, |el, hit| el.child(hit))
        .into_any_element()
}

fn render_detail(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    use crate::resource_write::{ConfirmAct, Kind};

    let r = &desk.resources;
    let mut body = div()
        .id("res-detail-scroll")
        .flex()
        .flex_col()
        .flex_1()
        .h_full()
        .min_w(t().d(0.))
        .bg(rgb(t().p.panel))
        .px(t().d(22.))
        .py(t().d(18.))
        .gap(t().d(10.));

    let Some(sel) = &r.selected else {
        body = body.child(
            div()
                .text_size(t().fs(12.))
                .text_color(rgb(muted()))
                .child("选一行看详情。新建 / 编辑 / 发布都在这一页，不用切到别的窗口。"),
        );
        return body.into_any_element();
    };

    let kind = sel.kind_of();
    let name = sel.name_of().to_string();
    // Desk#13 返工：等票期间写端点灰着，理由逐字取自 capabilities（capability.rs 单点）。
    if let Some(reason) = desk.endpoint_disabled_reason("POST", &format!("/v1/{}/publish", kind.repo().key())) {
        body = body.child(note_line(&reason));
    }

    // ── 头部：名字 + 状态 + 动作。动作按条目种类分，不是一套按钮硬套。 ──
    let mut head = div()
        .flex()
        .items_start()
        .gap(t().d(12.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(t().d(3.))
                .flex_1()
                .min_w(t().d(0.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(t().d(8.))
                        .child(detail_title(&name))
                        .when(
                            crate::resource_write::is_untracked(kind, &name, desk),
                            |el| {
                                el.child(
                                    div()
                                        .px(t().d(6.))
                                        .py(t().d(1.))
                                        .rounded(t().r(5.))
                                        .bg(rgb(t().p.warn_soft))
                                        .text_size(t().fs(10.5))
                                        .text_color(rgb(t().p.warn))
                                        .child("未发布"),
                                )
                            },
                        ),
                )
                .child(
                    div()
                        .text_size(t().fs(11.5))
                        .text_color(rgb(muted()))
                        .child(format!("{}:{}", kind.label(), name)),
                ),
        );

    // 扩展的五类各有各的动作：已归档给「恢复 / 真删」，在册的给「卸载 / 安装」+「归档」。
    // 「编辑」和「发布」走的是**文件面**（`/v1/{kind}/file`），只对源码根里真有的目录成立 ——
    // 已归档（在 `.archive/`）和旧 JS 插件点进去只会 404，所以先算档位再决定挂不挂。
    let ext_row = if kind == Kind::Ext {
        r.ext_view()
            .and_then(|v| ext_rows(v, desk.caps.as_ref(), None, "").into_iter().find(|x| x.name == name))
    } else {
        None
    };
    let ext_kind = ext_row.as_ref().map(|x| x.kind);
    // 「改类别」要把现值填进表单：类别是清单里那一行字符串（`items[].category`）。
    let ext_cat = ext_row
        .as_ref()
        .map(|x| x.category.join(" · "))
        .unwrap_or_default();
    // `None` = 不是扩展段，照旧全给（技能 / 提示词没有这些档位）。
    let file_backed = file_backed(ext_kind);

    let mut acts = div().flex().items_center().gap(t().d(6.));
    if file_backed {
        acts = acts.child(
        div()
            .id("res-act-edit")
            .flex()
            .items_center()
            .justify_center()
            .h(t().d(28.))
            .px(t().d(12.))
            .rounded(t().r(7.))
            .bg(rgb(t().p.accent))
            .text_size(t().fs(11.5))
            .text_color(rgb(t().p.on_accent))
            .hover(|el| el.bg(rgb(t().p.accent_hover)))
            .child("编辑")
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.resource_open_edit(window, cx);
            })),
        );
    }
    if ext_kind == Some(ExtKind::Variant) {
        // 变体自己的三个动作（`/v1/repos/extend/variants/*`）：发布 / 解绑 / 清理。
        // 它不在源码根里，所以没有「编辑 / 卸载」，也没有 git 之外的路子。
        // 「改分支」要填新分支名，走表单不走确认层。
        acts = acts.child(
            div()
                .id("res-act-vbranch")
                .flex()
                .items_center()
                .justify_center()
                .h(t().d(28.))
                .px(t().d(10.))
                .rounded(t().r(7.))
                .bg(rgb(t().p.surface))
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.text_2))
                .hover(|el| el.opacity(0.85))
                .child("改分支")
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    let name = this.resources.selected_name();
                    this.resource_open_variant(
                        crate::resource_write::VariantMode::Branch,
                        name,
                        window,
                        cx,
                    );
                })),
        );
        for (id, label, act, danger) in [
            ("res-act-vpub", "发布变体", ConfirmAct::PublishVariant, false),
            ("res-act-vunbind", "解绑", ConfirmAct::Unbind, false),
            ("res-act-vprune", "清理", ConfirmAct::Prune, true),
        ] {
            let (bg, fg) = if danger {
                (t().p.danger_soft, t().p.danger)
            } else {
                (t().p.surface, t().p.text_2)
            };
            acts = acts.child(
                div()
                    .id(id)
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(t().d(28.))
                    .px(t().d(10.))
                    .rounded(t().r(7.))
                    .bg(rgb(bg))
                    .text_size(t().fs(11.5))
                    .text_color(rgb(fg))
                    .hover(|el| el.opacity(0.85))
                    .child(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.resource_ask_confirm(act, cx);
                    })),
            );
        }
    }
    if ext_kind == Some(ExtKind::Archived) {
        acts = acts.child(
            div()
                .id("res-act-restore")
                .flex()
                .items_center()
                .justify_center()
                .h(t().d(28.))
                .px(t().d(10.))
                .rounded(t().r(7.))
                .border(t().d(1.))
                .border_color(rgb(t().p.line))
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.text_2))
                .hover(|el| el.bg(rgb(t().p.hover)))
                .child("恢复")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.resource_ask_confirm(ConfirmAct::Restore, cx);
                })),
        );
        acts = acts.child(
            div()
                .id("res-act-purge")
                .flex()
                .items_center()
                .justify_center()
                .h(t().d(28.))
                .px(t().d(10.))
                .rounded(t().r(7.))
                .bg(rgb(t().p.danger_soft))
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.danger))
                .hover(|el| el.bg(rgb(t().p.danger_soft)).opacity(0.85))
                .child("真删")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.resource_ask_confirm(ConfirmAct::Purge, cx);
                })),
        );
    } else {
        // 装 / 卸 / 归档都认源码根里的目录名。变体是另一棵 worktree、已归档在
        // `.archive/`、旧 JS 的连清单都不合法 —— 三档给了按钮也是 404，
        // 而 404 看着像「没有这个扩展」。它们各有各的入口（见上面的分支）。
        if let Some(k) = ext_kind
            && k != ExtKind::Builtin
            && k != ExtKind::Legacy
            && k != ExtKind::Variant
            && k != ExtKind::Archived
        {
            // 改类别走清单（`POST /v1/extensions/category`），不需要 git，
            // 所以源码根里的档位都给，包括本机没装的（它的清单还在仓库里）。
            let cat_now = if ext_cat.is_empty() { None } else { Some(ext_cat.clone()) };
            acts = acts.child(
                div()
                    .id("res-act-category")
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(t().d(28.))
                    .px(t().d(10.))
                    .rounded(t().r(7.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .text_size(t().fs(11.5))
                    .text_color(rgb(t().p.text_2))
                    .hover(|el| el.bg(rgb(t().p.hover)))
                    .child("改类别")
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        let name = this.resources.selected_name();
                        this.resource_open_category(name, cat_now.clone(), window, cx);
                    })),
            );
            let installed = k != ExtKind::Off;
            acts = acts.child(
                div()
                    .id("res-act-toggle")
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(t().d(28.))
                    .px(t().d(10.))
                    .rounded(t().r(7.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .text_size(t().fs(11.5))
                    .text_color(rgb(t().p.text_2))
                    .hover(|el| el.bg(rgb(t().p.hover)))
                    .child(if installed { "卸载" } else { "安装" })
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.resource_ext_toggle(!installed, window, cx);
                    })),
            );
        }
        // 归档认的也是源码根里的目录名：变体 / 已归档 / 旧 JS / 核心四条都不该给这个按钮
        // （核心归档了引擎自己就少一块，变体与归档区的名字 git mv 也找不到）。
        let can_archive = match ext_kind {
            None => true,
            Some(k) => k == ExtKind::On,
        };
        if can_archive {
        acts = acts.child(
            div()
                .id("res-act-archive")
            .flex()
            .items_center()
            .justify_center()
            .h(t().d(28.))
            .px(t().d(10.))
            .rounded(t().r(7.))
            .border(t().d(1.))
            .border_color(rgb(t().p.line))
            .text_size(t().fs(11.5))
            .text_color(rgb(t().p.text_2))
            .hover(|el| el.bg(rgb(t().p.hover)))
            .child("归档")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.resource_ask_confirm(ConfirmAct::Archive, cx);
            })),
        );
        }
    }
    if kind == Kind::Ext && file_backed {
        acts = acts.child(
            div()
                .id("res-act-variant")
                .flex()
                .items_center()
                .justify_center()
                .h(t().d(28.))
                .px(t().d(10.))
                .rounded(t().r(7.))
                .border(t().d(1.))
                .border_color(rgb(t().p.line))
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.text_2))
                .hover(|el| el.bg(rgb(t().p.hover)))
                .child("开变体")
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    let name = this.resources.selected_name();
                    this.resource_open_variant(
                        crate::resource_write::VariantMode::Bind,
                        name,
                        window,
                        cx,
                    );
                })),
        );
    }
    if file_backed {
    acts = acts.child(
        div()
            .id("res-act-publish")
            .flex()
            .items_center()
            .justify_center()
            .h(t().d(28.))
            .px(t().d(10.))
            .rounded(t().r(7.))
            .border(t().d(1.))
            .border_color(rgb(t().p.line))
            .text_size(t().fs(11.5))
            .text_color(rgb(t().p.text_2))
            .hover(|el| el.bg(rgb(t().p.hover)))
            .child("发布")
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                // 右上角只管这一条：开小表单，不跳整页、不动别处的勾选。
                this.resource_publish_one_open(window, cx);
            })),
    );
    }
    // 复制：三种条目共用（源码根里真有目录的档位）。方案 C：纯图标按钮，28px，
    // 排在「发布」之后；语义靠 tooltip / aria 兜（图标是 IconName::Copy）。
    if file_backed {
        acts = acts.child(
            div()
                .id("res-act-duplicate")
                .flex()
                .items_center()
                .justify_center()
                .w(t().d(28.))
                .h(t().d(28.))
                .flex_shrink_0()
                .rounded(t().r(7.))
                .border(t().d(1.))
                .border_color(rgb(t().p.line))
                .text_color(rgb(t().p.text_2))
                .hover(|el| el.bg(rgb(t().p.hover)))
                .child(Icon::new(IconName::Copy).size(t().d(15.)))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.resource_duplicate(window, cx);
                })),
        );
    }
    head = head.child(acts);
    body = body.child(head);

    // 右上角「发布」开的那一层：只管当前这一条的小表单（与仓片抽屉不是一回事）。
    if desk.resources.publish.one {
        body = body.child(crate::resource_write::render_publish_one(desk, cx));
    }

    // Desk#70：从命中行点进来的，详情正文最上面先给代码页（行号 + 命中行高亮）。
    // 只有这一条的缓存里有那个文件才画 —— 没拉过就不假装「文件是空的」。
    if let Some(focus) = r.focus_hit.as_ref().filter(|f| f.name == name)
        && let Some(block) = hit_code_page(desk, &name, focus, cx)
    {
        body = body.child(block);
    }

    // 9-C：草稿横幅在头部按钮行**下方**、详情正文上方；点「去发布」复用既有入口。
    // ext_row 由同一份 ext_rows() 归一得来，跟行尾链接的 N 永远是同一个数。
    // Desk#67：回滚后的蓝横幅压在 amber 那条之前 —— 刚做过回滚这件事比
    // 「有改动没发布」更该先说，两条同时挂着时蓝色在上（两种颜色，两件事）。
    // 只在扩展段画：`rolled` 是扩展的回滚后态，别把蓝横幅挂到技能 / 提示词的详情上。
    let roll_banner = if desk.resources.section == Section::Extensions {
        crate::ext_history::render_roll_banner(desk, cx)
    } else {
        None
    };
    let banner_draft = ext_row.as_ref().and_then(|row| row.draft);
    if let Some(banner) = roll_banner {
        body = body.child(banner);
    } else if let Some(text) = pending_banner(banner_draft) {
        body = body.child(
            div()
                .mt(t().d(2.))
                .px(t().d(12.))
                .py(t().d(9.))
                .rounded(t().r(8.))
                .bg(rgb(t().p.warn_soft))
                .flex()
                .items_center()
                .gap(t().d(8.))
                .text_size(t().fs(12.))
                .text_color(rgb(pending_link_color()))
                .child(text)
                .child(
                    div()
                        .id("res-detail-pending")
                        .cursor_pointer()
                        .font_weight(FontWeight::SEMIBOLD)
                        .underline()
                        .child("去发布 ›")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.resource_open_publish(cx);
                        })),
                ),
        );
    }

    match sel {
        Selected::Skill(name) => {
            if let Some(skill) = r.skills.as_ref().and_then(|s| s.skills.iter().find(|x| &x.name == name)) {
                body = body
                    .child(detail_kv("描述", skill.description.as_deref().unwrap_or("—")))
                    .child({
                        let cats = if skill.category.is_empty() { "未分类".to_string() } else { skill.category.join(" · ") };
                        detail_kv("类别", &cats)
                    })
                    .child(detail_kv("状态", if skill.loadable() { "可加载" } else { "加载失败" }))
                    .child(detail_kv("出处", match skill.tracked {
                        Some(true) => "仓库里（已提交）",
                        Some(false) => "未提交",
                        None => "未知（引擎暂不查 git）",
                    }));
                // 第五行「上游」：和「描述 / 类别 / 状态 / 出处」同一列 ——
                // 来源是这条技能自己的属性，不是列表头的工具。
                body = body.child(crate::upstream::detail_row(desk, skill, cx));
                let hint = desk.upstream.detail_hint(&skill.name);
                if !hint.is_empty() {
                    body = body.child(note_line(hint));
                }
                if skill.hidden {
                    body = body.child(note_line("隐藏：模型看不见它，勾上也不进提示词。"));
                }
                if skill.tracked == Some(false) {
                    body = body.child(note_line("还没提交 —— 只在这台机器上看得见。点「发布」才会进别人的视野。"));
                }
            }
        }
        Selected::Prompt(name) => {
            if let Some(p) = r.prompts.as_ref().and_then(|p| p.prompts.iter().find(|x| &x.name == name)) {
                let untracked = p.tracked == Some(false);
                body = body
                    .child(detail_kv("摘要", p.summary.as_deref().or(p.description.as_deref()).unwrap_or("—")))
                    .child({
                        let cats = if p.category.is_empty() { "未分类".to_string() } else { p.category.join(" · ") };
                        detail_kv("类别", &cats)
                    })
                    .child(detail_kv("状态", if p.loadable() { "可加载" } else { "加载失败" }));
                if r.prompts.as_ref().and_then(|p| p.default.as_deref()) == Some(name.as_str()) {
                    body = body.child(note_line("这是仓库默认值（`settings.json` 的 `default`）—— 只用来预勾，不是「用户选的那条」。"));
                }
                if untracked {
                    body = body.child(note_line("还没提交 —— 只在这台机器上看得见。点「发布」才会进别人的视野。"));
                }
            }
        }
        Selected::Ext(name) => {
            // 行与清单条目一起取：能力块要同时用行（state / pid）与条目
            // （protocol 判定走 capability.rs 单点，条目是它的入参）。
            let found = r.ext_view().and_then(|view| {
                let item = view.exts.items.iter().find(|x| &x.name == name)?;
                let row = ext_rows(view, desk.caps.as_ref(), None, "")
                    .into_iter()
                    .find(|x| &x.name == name)?;
                Some((row, item.clone()))
            });
            if let Some((e, item)) = found {
                let cats = if e.category.is_empty() {
                    "未分类".to_string()
                } else {
                    e.category.join(" · ")
                };
                body = body
                    .child(detail_kv("类别", &cats))
                    // 归属 = 档位（启用中 / 内置 / 变体 / 已归档）。以前这一格写成「类别」，
                    // 于是「类别 启用中」—— 类别是清单里的分类，档位是盘上的状态，两回事。
                    .child(detail_kv("归属", e.kind.label()))
                    .child(detail_kv("摘要", e.summary.as_deref().unwrap_or("—")));
                // Desk-A9（demo/ext-registry 方案 A）：能力 / 协议块 —— 进程层（state / pid）
                // 与定义层（protocol / 兼容）并排，判据 2：不拿「进程活着」冒充「定义已发布且兼容」。
                body = body.child(ext_capability_block(&e, &item, desk.caps.as_ref()));
                // 装 / 卸 / 归档是三件不同的事，按钮分开摆；核心三条卸载会被引擎 403 挡回来。
                if e.kind == ExtKind::Archived {
                    body = body.child(note_line("在 .archive/ 里 —— 别人也看不见。「恢复」把它搬回仓库并提交，「真删」会一起提交删掉。"));
                } else if e.kind == ExtKind::Variant {
                    body = body.child(note_line(
                        "变体是另一棵工作树（`/v1/repos/extend/variants`）：路径与分支看上面的摘要。\
                         上面四个按钮是「改分支 / 发布变体 / 解绑 / 清理」：\
                         改分支要填新分支名（表单），其余三条是一句话确认。",
                    ));
                } else if e.legacy && e.kind == ExtKind::Builtin {
                    body = body
                        .child(note_line("核心扩展（nous / skills / prompts）引擎自己要跑 —— 卸载会被 403 挡回来；它们在仓库里，改得动，删不得。"))
                        .child(note_line("但它现在装的是 TS 时代的 JS 插件（index.js + defineExtension）：新运行时只 spawn 原生进程扩展，`index.js` 没有解释器，改清单也跑不起来，需按 nous-ext-sdk 重写。"));
                } else if e.kind == ExtKind::Builtin {
                    body = body.child(note_line("核心扩展（nous / skills / prompts）引擎自己要跑 —— 卸载会被 403 挡回来；它们在仓库里，改得动，删不得。"));
                } else if e.legacy {
                    // 这一档不是「装 / 卸」能治的：新运行时只 spawn 原生产物（协议握手 +
                    // artifacts），`index.js` 没有解释器。说清楚该干什么，别让人反复点重装。
                    body = body.child(note_line("TS 时代的 JS 插件（index.js + defineExtension）—— 新运行时只装载原生进程扩展，改清单也跑不起来；需按 nous-ext-sdk 重写。"));
                } else {
                    body = body.child(note_line("装 / 卸 / 归档是三件不同的事；核心三条（nous / skills / prompts）卸载会被引擎 403 挡回来。"));
                }
                // 照 demo 的详情段序：引用段在前，探针卡在后。
                let legacy = e.legacy;
                let can_run = e.kind == ExtKind::On;

                // Desk#67：发布历史段（demo 的入口 A：常驻最近 3 版 + 「全部 N 版 ›」）。
                // 段序照 demo：历史段在引用段之前（demo 镜头 1 的 `d-body`：摘要 → 历史 → 引用）。
                // 只对 `kind == on` 画历史行；其余三档段里一句话说明（见 `render_section`）。
                body = body.child(crate::ext_history::render_section(
                    desk,
                    crate::ext_history::kind_has_history(e.kind),
                    cx,
                ));

                // Desk#42：常驻引用段 —— 404 / 未拉到时 r.ext_refs.for_selection 为 None，
                // 整段不出现（不画红）；空数组是明确没人用，画一句话；有引用就逐行 chip + 名字 + detail。
                if let Some(block) = render_ext_refs(r, name, cx) {
                    body = body.child(block);
                }

                // Desk#43：legacy 档不画卡 —— 探针对它无意义，画了就是让人重试。
                // 其余档位卡常驻，但只有「启用中」挂跑按钮：本机没装 / 已归档没对象。
                if !legacy {
                    body = body.child(render_ext_probe_card(
                        desk,
                        name.as_str(),
                        can_run,
                        cx,
                    ));
                }
            }
        }
    }
    body.into_any_element()
}

/// Desk#70：详情里的代码页（从命中预览点进来时）。行号 + 命中行垫底 + `<em>` 高亮。
///
/// 内容来自**已经拉好的正文缓存**（`BodyIndex`）—— 不为看一眼再打一趟 `file`。
/// 缓存里没有这个文件（还没拉齐 / 拉失败）就整块不画，别画一个空代码页冒充「文件是空的」。
fn hit_code_page(
    desk: &Desktop,
    name: &str,
    focus: &HitFocus,
    cx: &mut Context<Desktop>,
) -> Option<AnyElement> {
    let r = &desk.resources;
    let slot = r.section.slot();
    let body = r.bodies[slot].cached(name)?;
    let file = body.files.get(&focus.path)?;
    let toks = ext_search::tokens(r.search[slot].read(cx).value().trim());
    // 高亮跟着**当前搜索词**走：改了词但定位还停在旧行时，只那一行垫底、不再加词底。
    let line_hits: std::collections::HashSet<u32> =
        ext_search::file_hits(&file.text, &toks).into_iter().map(|h| h.line).collect();

    let mut code = div()
        .flex()
        .flex_col()
        .gap(t().d(1.))
        .py(t().d(4.))
        .rounded(t().r(8.))
        .border(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .font_family(crate::board_art::mono())
        .text_size(t().fs(11.5));
    // 上限 400 行：代码页是「看一眼命中上下文」，不是编辑器；几十 MB 的文件在这里
    // 铺开会把首帧拖死（`files` 端点已经跳过 >512KB，但 400 行是渲染侧自己的闸）。
    const MAX_LINES: usize = 400;
    let lines: Vec<&str> = file.text.lines().collect();
    let focus_at = focus.line as usize;
    // 命中行在很后面时从它前面几行开始画，别让用户自己滚 300 行找。
    let start = focus_at.saturating_sub(6).min(lines.len());
    let end = (start + MAX_LINES).min(lines.len());
    for (i, text) in lines.iter().enumerate().skip(start).take(end - start) {
        let n = (i + 1) as u32;
        let hot_line = line_hits.contains(&n);
        let at_focus = n == focus.line;
        let mut row = div()
            .flex()
            .gap(t().d(12.))
            .px(t().d(10.))
            .when(hot_line || at_focus, |el| el.bg(rgb(t().p.warn_soft)))
            .child(
                div()
                    .flex_none()
                    .w(t().d(28.))
                    .text_color(rgb(if at_focus { t().p.accent_fg } else { t().p.faint }))
                    .child(format!("{n}")),
            );
        let mut tx = div().flex().min_w(t().d(0.)).overflow_hidden().whitespace_nowrap();
        for (part, hot) in ext_search::highlight(text, &toks) {
            let mut seg = div().flex_none().whitespace_nowrap();
            if hot {
                seg = seg.bg(rgb(t().p.accent_soft)).text_color(rgb(t().p.accent_fg));
            }
            tx = tx.child(seg.child(part));
        }
        row = row.child(tx);
        code = code.child(row);
    }
    if end < lines.len() {
        code = code.child(
            div()
                .px(t().d(10.))
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.faint))
                .child(format!("… 还有 {} 行（这里只画 {MAX_LINES} 行）", lines.len() - end)),
        );
    }
    Some(
        div()
            .flex()
            .flex_col()
            .gap(t().d(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(t().d(8.))
                    .child(
                        div()
                            .font_family(crate::board_art::mono())
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.accent_fg))
                            .child(format!("{}:{}", focus.path, focus.line)),
                    )
                    .child(
                        div()
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.faint))
                            .child("命中行"),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("res-hit-clear")
                            .cursor_pointer()
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.muted))
                            .hover(|el| el.underline())
                            .child("收起")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.resources.focus_hit = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(code)
            .into_any_element(),
    )
}

/// Desk#43：详情末尾那张只读探针卡（照 `demo/ext-health/preview.html` 的 2-A）。
///
/// 跑中只有转圈 + 已用秒数：引擎一次回话，不摆逐帧进度。结果是原文逐行画，
/// 末行红 / 绿合计；非 2xx（比如 409 同名在跑）只画一句红字原文。
/// 引擎 `state` 字面量 → 人话。认不出的**原样显示**（熔断这类引擎自造词不该被客户端吞掉）。
fn ext_state_label(state: Option<&str>) -> String {
    match state {
        Some("running") => "运行中".to_string(),
        Some("crashed") => "已崩溃".to_string(),
        Some("disabled") => "已停止".to_string(),
        // 认不出的原样：客户端不编词，引擎说什么显示什么。
        Some(other) => other.to_string(),
        None => "—".to_string(),
    }
}

/// 引擎出错原话的那一行（Desk-A9 判据 3：crashed 错误原文照登）。
///
/// 摘要已经就是这句错误（清单不合法时 `summary` 拿 error 垫底）就不重复画；
/// 旧 JS 有自己那句「需重写」，也不掺进来看上去像另一条故障。
pub(crate) fn ext_error_line(row: &ExtRow) -> Option<String> {
    // 只在**真故障 / 需重编**两档画：启用中的扩展就算清单里还挂着上次的错误
    // （引擎没清 `error`），也不能把它当「现状」摆出来 —— 那是在替引擎说它坏了。
    if !matches!(row.kind, ExtKind::Failed | ExtKind::Rebuild) {
        return None;
    }
    let err = row.error.as_deref()?;
    if row.legacy || row.summary.as_deref() == Some(err) {
        return None;
    }
    Some(format!("引擎原话：{err}"))
}

/// 详情里那句结论横幅（demo/ext-registry 参考版四种）。纯函数：
/// [`ext_capability_block`] 只负责把它画成 `note_line`。
///
/// 四种结论，各说各的（不混成一句「所有功能不可用」—— gate 扩展 fail-closed
/// 只影响工具、section 扩展只影响段，判据 6）：
///
/// - **需重编**：协议差在哪要**用行上与内核声明的真版本**说出来（不写死 3 / 4）；
/// - **进程故障**：`state == "crashed"` 就说「进程已崩溃」，引擎给了别的状态
///   （`disabled` 带 error 这种）就说「进程层故障」，不替引擎编词；错误原文若已经
///   单独画了一行，这里指向那行，而不是让人去清单里找 `error` 字段；
/// - **已停止**：手动停止不是故障；
/// - **启用中**：定义已发布且兼容 + 进程在跑。
///
/// 其余档位（内置 / 本机没装 / 变体 / 已归档 / 旧 JS）不出结论 —— 它们各有一句
/// 档位说明（`render_detail` 里那几条 `note_line`），再叠一句结论只是同一件事说两遍。
pub(crate) fn ext_verdict(
    e: &ExtRow,
    caps: Option<&nous_engine::Capabilities>,
) -> Option<String> {
    match e.kind {
        ExtKind::Rebuild => {
            // 判成需重编的前提就是两边都声明了版本（`extension_protocol_compatible`
            // 只在两边都有值时才判）—— 仍然不把数字写死：内核声明换代后这句话自己跟上。
            let diff = match (
                e.protocol,
                caps.and_then(crate::capability::extension_protocol),
            ) {
                (Some(declared), Some(kernel)) => {
                    format!("这条扩展声明 PROTOCOL {declared}、内核只支持 {kernel}")
                }
                // 走不到；真走到了也不编数字。
                _ => "这条扩展声明的协议版本与内核不同代".to_string(),
            };
            Some(format!(
                "协议不兼容：{diff} —— hooks / tasks / sections 不会生效，装得再好也跑不了。\
                 按 nous-ext-sdk 重编后重载注册表（capabilities 重探，不重启 Desk）。"
            ))
        }
        ExtKind::Failed if e.state.is_some() && e.loaded && !e.legacy => {
            let head = if e.state.as_deref() == Some("crashed") {
                "进程已崩溃"
            } else {
                "进程层故障"
            };
            // 错误原文照登在块里（`ext_error_line`）时别再让人去翻清单字段。
            let tail = if ext_error_line(e).is_some() {
                "错误原文照登在上面。"
            } else {
                "错误原文见清单 error。"
            };
            Some(format!(
                "{head}：定义已发布且协议兼容，但这一轮没跑起来 —— gate 类扩展 \
                 fail-closed 拦工具，section 类只影响段，不拖死整轮。{tail}"
            ))
        }
        ExtKind::Stopped => Some(
            "手动停止：定义已发布、协议兼容，进程没跑 —— 不是故障（不是你误以为的「加载失败」）。\
             Desk 这边只观测进程（state / pid），不自己起停；要它重新跑走引擎的装载路径\
             （⋯ → 重载注册表）。"
                .to_string(),
        ),
        ExtKind::On => {
            Some("定义已发布且兼容：进程运行中 —— hooks / sections 按声明生效。".to_string())
        }
        _ => None,
    }
}

/// Desk-A9 判据 2/3：详情里的「能力 / 协议」块（demo/ext-registry 方案 A 定稿）。
///
/// 两块事实并排，谁也不冒充谁：
/// - **进程层**：`state` / pid（引擎 `items[]` 的运行时观测）；
/// - **定义层**：协议版本 + 兼容结论（判定只在 capability.rs 单点，这里只渲染）。
///
/// 结论横幅的文案在 [`ext_verdict`]（纯函数，单测直接钉文案）。
fn ext_capability_block(
    e: &ExtRow,
    item: &ExtItem,
    caps: Option<&nous_engine::Capabilities>,
) -> AnyElement {
    let skin = t();
    let kernel = caps.and_then(crate::capability::extension_protocol);
    let compat = caps.and_then(|c| crate::capability::extension_protocol_compatible(c, item));
    let protocol = e
        .protocol
        .map(|p| format!("PROTOCOL {p}"))
        .unwrap_or_else(|| "未声明".to_string());
    let kernel = match kernel {
        Some(k) => format!("PROTOCOL {k}"),
        None => "未声明".to_string(),
    };
    let compat_text = match compat {
        Some(true) => "同代".to_string(),
        Some(false) => "不兼容 —— 需重编".to_string(),
        // 有一边没声明：不猜，不写结论（demo 与判据 1 同口径）。
        None => "—（引擎没声明，不猜）".to_string(),
    };
    let rows: Vec<(&str, String)> = vec![
        ("协议", format!("{protocol}（内核 {kernel}）")),
        ("兼容", compat_text.clone()),
        ("状态", ext_state_label(e.state.as_deref())),
        (
            "进程",
            match e.pid {
                Some(pid) => format!("pid {pid}（活着）"),
                None => "无 pid（没跑起来）".to_string(),
            },
        ),
        (
            "装载",
            if e.loaded { "清单已装载".to_string() } else { "没装载".to_string() },
        ),
    ];
    let mut element = div()
        .flex()
        .flex_col()
        .gap(skin.d(3.))
        .child(
            div()
                .text_size(skin.fs(9.5))
                .text_color(rgb(skin.p.muted))
                .child("能力 / 协议"),
        );
    for (k, v) in &rows {
        element = element.child(detail_kv(k, v));
    }
    // 错误原文先画：它是事实，不藏在结论里（crashed 的引擎原话照登）。
    if let Some(err) = ext_error_line(e) {
        element = element.child(note_line(&err));
    }
    // 结论横幅：各档说各的（文案的单一出口是 `ext_verdict`）。
    match ext_verdict(e, caps) {
        Some(line) => element.child(note_line(&line)).into_any_element(),
        None => element.into_any_element(),
    }
}

fn render_ext_probe_card(
    desk: &Desktop,
    name: &str,
    can_run: bool,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    use gpui_kit::component::spinner::Spinner;

    let state = &desk.resources.ext_probe;
    // 这一卡的结果/忙态只属于当前选中的扩展；算一次，别在四个分支各写一遍。
    let is_current = state.name.as_deref() == Some(name);
    let mut log = div()
        .mt(t().d(6.))
        .px(t().d(12.))
        .py(t().d(8.))
        .rounded(t().r(7.))
        .border(t().d(1.))
        .border_color(rgb(line_color()))
        .font_family("JetBrainsMono")
        .text_size(t().fs(11.))
        .line_height(t().d(18.))
        .text_color(rgb(text_color()))
        .min_h(t().d(56.));

    if is_current && state.busy {
        let secs = state
            .started_at
            .map(|s| s.elapsed().as_secs())
            .unwrap_or(0);
        log = log.child(
            div()
                .flex()
                .items_center()
                .gap(t().d(8.))
                .child(Spinner::new().with_size(Size::Small).color(rgb(t().p.accent).into()))
                .child(format!("已用 {secs}s — 等引擎一次回话")),
        );
    } else if is_current && state.error.is_some() {
        let text = probe_error_line(state.error.as_deref().unwrap_or_default());
        log = log.child(div().text_color(rgb(t().p.danger)).child(text));
    } else if state.visible_for(name) {
        if let Some(out) = state.out.as_ref() {
            for s in &out.steps {
                let color = if s.ok { t().p.accent } else { t().p.danger };
                log = log.child(div().text_color(rgb(color)).child(probe_step_line(s)));
            }
            let (summary, ok) = probe_summary(out);
            let color = if ok { t().p.accent } else { t().p.danger };
            log = log.child(div().text_color(rgb(color)).child(summary));
        }
    } else {
        log = log.child(
            div()
                .text_color(rgb(muted()))
                .child("— 还没跑过。发布前点一下：起不来就不用猜为什么。"),
        );
    }

    let mut head = div()
        .flex()
        .items_center()
        .gap(t().d(8.))
        .text_size(t().fs(12.))
        .text_color(rgb(text_color()))
        .child("探针（ext-probe，只读 · 不进会话记录）");
    // 灰掉 = 不挂点击：理由只从 capability.rs 取，按钮这时根本不画。
    let gate_reason = desk.endpoint_disabled_reason("POST", "/v1/extensions/probe");
    if can_run && gate_reason.is_none() {
        let label = if is_current {
            "重跑"
        } else {
            "跑一次"
        };
        head = head.child(
            div()
                .id("res-probe-run")
                .ml(t().d(8.))
                .flex()
                .items_center()
                .justify_center()
                .h(t().d(22.))
                .px(t().d(10.))
                .rounded(t().r(6.))
                .bg(rgb(t().p.accent))
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.on_accent))
                .hover(|el| el.bg(rgb(t().p.accent_hover)))
                .child(label)
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.resource_ext_probe(window, cx);
                })),
        );
    } else if let Some(reason) = gate_reason {
        head = head.child(
            div()
                .ml(t().d(8.))
                .text_size(t().fs(10.5))
                .text_color(rgb(muted()))
                .child(reason),
        );
    }

    div()
        .mt(t().d(14.))
        .rounded(t().r(9.))
        .border(t().d(1.))
        .border_color(rgb(line_color()))
        .bg(rgb(t().p.surface))
        .px(t().d(12.))
        .py(t().d(9.))
        .child(head)
        .child(log)
        .into_any_element()
}

/// 扩展详情的「引用 · N 处」段。`None` = 整段不出现（没拉到 / 404 / 选中不匹配）。
fn render_ext_refs(r: &ResourceState, name: &str, cx: &mut Context<Desktop>) -> Option<AnyElement> {
    let refs = r.ext_refs.for_selection(name)?;
    let (title, empty) = ext_refs_heading(refs.refs.len());
    let mut block = div()
        .mt(t().d(4.))
        .pt(t().d(11.))
        .border_t(t().d(1.))
        .border_color(rgb(line_color()))
        .flex()
        .flex_col()
        .gap(t().d(6.))
        .child(
            div()
                .text_size(t().fs(12.))
                .text_color(rgb(text_color()))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(title),
        );
    if refs.refs.is_empty() {
        return Some(
            block
                .child(
                    div()
                        .text_size(t().fs(11.5))
                        .text_color(rgb(muted()))
                        .child(empty.to_string()),
                )
                .into_any_element(),
        );
    }
    for reference in &refs.refs {
        let chip = ext_ref_chip(&reference.kind);
        let color = chip.color;
        let label = chip.label;
        let link = chip.link;
        let ref_name = reference.name.clone();
        let ref_id = ElementId::Name(format!("ext-ref-{ref_name}").into());
        let detail = reference.detail.clone();
        let ref_kind = reference.kind.clone();
        let mut row = div()
            .flex()
            .items_center()
            .gap(t().d(8.))
            .text_size(t().fs(11.5))
            .child(
                div()
                    .px(t().d(6.))
                    .py(t().d(1.))
                    .rounded(t().r(5.))
                    .bg(rgb(color))
                    .text_size(t().fs(10.))
                    .text_color(rgb(0xffffff))
                    .child(label),
            );
        let session_name = ref_name.clone();
        let trigger_name = ref_name.clone();
        row = if link {
            row.child(
                div()
                    .id(ref_id.clone())
                    .text_color(rgb(t().p.link))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open_ext_ref("session", session_name.clone(), cx);
                    }))
                    .child(ref_name.clone()),
            )
        } else {
            row.child(
                div()
                    .id(ref_id.clone())
                    .text_color(rgb(text_color()))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open_ext_ref(&ref_kind, trigger_name.clone(), cx);
                    }))
                    .child(ref_name.clone()),
            )
        };
        block = block.child(
            row.child(
                div()
                    .ml_auto()
                    .text_size(t().fs(10.5))
                    .text_color(rgb(muted()))
                    .child(detail),
            ),
        );
    }
    Some(block.into_any_element())
}

fn detail_title(name: &str) -> AnyElement {
    div()
        .text_size(t().fs(17.))
        .text_color(rgb(text_color()))
        .child(name.to_string())
        .into_any_element()
}

fn detail_kv(k: &str, v: &str) -> AnyElement {
    div()
        .flex()
        .min_w(t().d(0.))
        .gap(t().d(12.))
        .text_size(t().fs(12.))
        .child(
            div()
                .w(t().d(56.))
                .text_color(rgb(muted()))
                .child(k.to_string()),
        )
        .child(
            // 长串（引擎的报错原文）要能在标签后面折行，不能把整行撑出窗口。
            div()
                .flex_1()
                .min_w(t().d(0.))
                .text_color(rgb(text_color()))
                .child(v.to_string()),
        )
        .into_any_element()
}

fn note_line(text: &str) -> AnyElement {
    div()
        .mt(t().d(8.))
        .px(t().d(10.))
        .py(t().d(8.))
        .rounded(t().r(6.))
        .bg(rgb(t().p.hover))
        .text_size(t().fs(11.))
        .text_color(rgb(muted()))
        .child(text.to_string())
        .into_any_element()
}

