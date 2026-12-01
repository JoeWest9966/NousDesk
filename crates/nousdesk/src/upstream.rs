//! `View::Upstream`：GitHub 上游的**一个**工作台（浏览 / 挑选 / 治理 三态）。
//!
//! 为什么是一个 View 三态而不是三个 View：三态共用同一份订阅表、同一份镜像、同一批
//! 候选目录。拆成三页就要把「哪些源 / 哪个源有几条」画三遍，然后三份各自漂移
//! （`decisions.md` 2026-12-03「02/03/04 是一套东西」）。
//!
//! 存储的真相全在引擎的**技能私库**里：`sources.json` 在仓根、脚标写进每条技能自己的
//! `nous.json`、镜像在 `data/upstream/`。这一层**不存任何订阅状态** —— 每次打开都问
//! 一次 `/v1/repos/skills/{sources,upstream}`，坏处是多一个往返，好处是永远不会和
//! 引擎说两套话（置顶那张表就是这么定的）。
//!
//! 三件事刻意分开，不许合并：
//! - `refresh` = 拉镜像（看货）
//! - `pin` = 认这一版（决定了「比谁」）
//! - `sync` = 拉 + 认最新（一步两件事，所以必须是一个显式按钮）

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::StatefulInteractiveElement as _;
use gpui_kit::*;
use nous_engine::upstream::{
    Compared, ComparedFile, Preview, Source, TreeItem, UpstreamClient, UpstreamError,
    UpstreamOverview, UpstreamStatus,
};
use nous_engine::Elements;

use crate::app::{Desktop, NoticeKind};

fn t() -> crate::theme::Skin {
    crate::theme::cur()
}

fn muted() -> u32 {
    t().p.muted
}

fn text_color() -> u32 {
    t().p.text
}

/// 工作台的态。**不是三个 View** —— 同一页换主区，订阅列与脚标都留着。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum UpMode {
    /// 浏览：一个源里有哪些技能，挑单条导入。
    #[default]
    Browse,
    /// 挑选：同一个源，一次勾多条，串行 adopt（引擎没有批量端点）。
    Pick,
    /// 治理：哪些变了（上游新版 / 本地改过 / 没镜像）。
    Govern,
}

/// 导入确认层（A2）。照 `render_confirm` 的形状：420 宽、scrim、右对齐两颗粒。
pub(crate) struct AdoptConfirm {
    pub(crate) source: String,
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) files: Vec<String>,
    /// #35：这个源上游的协议判定（概览行透传）。`None` = 旧引擎 / 老数据没判过
    /// → 确认层少这一行，一切照旧（能力判定走「字段有没有」，不猜）。
    pub(crate) license: Option<String>,
    /// #38：这条技能的导入历史（tree 回包透传，最近在前）。空 / 老引擎没字段
    /// → 确认层少这一行（只是提醒不是警告，防重复导入不自知）。
    pub(crate) history: Vec<nous_engine::upstream::AdoptHistoryRow>,
    /// #38：adopt 回包里缺的邻居（`present:false`）。`None` = 还没 adopt / 全在 /
    /// 老引擎没字段 → 邻居段不出现，零打扰。有值时确认层**不关**：第一条已落仓，
    /// 追加「引用的邻居」段 + 「一起导入（N）」。
    pub(crate) neighbors: Option<Vec<nous_engine::upstream::AdoptNeighbor>>,
    /// 「一起导入」的逐条结果（复用 B2 逐条各自成败的口径）。
    pub(crate) batch: Vec<BatchRow>,
    /// 「一起导入」跑着中（按钮文案变「导入中…」且不可再点）。
    pub(crate) batch_running: bool,
    pub(crate) busy: bool,
    pub(crate) err: Option<String>,
}

/// #35：adopt 确认层的协议一行长什么样。只说、不拦、不弹窗。
#[derive(Debug, Clone, PartialEq, Eq)]
enum LicenseLine {
    /// 认出的协议（值原样透传，如 `MIT`）—— 尾注「声明已随包拷入」。
    Known(String),
    /// `custom`：有声明但非标准。
    Custom,
    /// `none`：判过、上游无 LICENSE —— 黄字一行，不整框。
    Warn,
}

/// #38：确认层邻居滚动区的可见高度上限（逻辑像素）。抽成常量是为了让策略
/// 可单测：渲染层的 `max_h(t().d(…))` 从这里取值，缩放随皮走，策略不变。
pub(crate) const ADOPT_NEIGHBORS_MAX_H: f32 = 240.;

/// #38：确认层的历史一行（kv 的键 + 值文案）。
/// 键固定「上次」，值如「11-02 adopt · 11-20 删除」—— muted 色，不黄不红
/// （只是提醒不是警告，防重复导入不自知）。纯文案函数，不碰样式。
fn adopt_history_copy(history: &[nous_engine::upstream::AdoptHistoryRow]) -> Option<(&'static str, String)> {
    let first = history.first()?;
    // 内核口径：最近在前。这里只负责把第一行翻译成一句中文，不猜不排序。
    fn short(iso: &str) -> &str {
        iso.get(..10).unwrap_or(iso).get(5..).unwrap_or(iso)
    }
    let mut text = format!("{} adopt", short(&first.adopted_at));
    if let Some(removed) = first.removed_at.as_deref() {
        text.push_str(&format!(" · {} 删除", short(removed)));
    }
    Some(("上次", text))
}

/// #38：确认层邻居段的判定：只列 `present:false` 的（在的不列）；
/// 空 / 全在 / 老引擎没字段 → `None`（段不出现，零打扰）。
fn missing_neighbors(
    neighbors: &[nous_engine::upstream::AdoptNeighbor],
) -> Option<Vec<nous_engine::upstream::AdoptNeighbor>> {
    let miss: Vec<_> = neighbors
        .iter()
        .filter(|n| !n.present)
        .cloned()
        .collect();
    (!miss.is_empty()).then_some(miss)
}

/// `license` 字段 → 确认层那一行。字段没有（旧引擎 / 没判过）→ 不画。
fn license_line(license: Option<&str>) -> Option<LicenseLine> {
    match license? {
        "none" => Some(LicenseLine::Warn),
        "custom" => Some(LicenseLine::Custom),
        other => Some(LicenseLine::Known(other.to_string())),
    }
}

/// 批量导入的一条结果（B2 结果单）。
#[derive(Debug, Clone)]
pub(crate) struct BatchRow {
    pub(crate) home: String,
    /// `ok` / `skip` / `fail`。
    pub(crate) state: &'static str,
    pub(crate) detail: String,
}

pub(crate) struct BatchReport {
    pub(crate) rows: Vec<BatchRow>,
    /// 失败那些还能单独重来 —— 成功的不用再导一次。
    pub(crate) retryable: Vec<String>,
    pub(crate) running: bool,
}

/// 删除订阅的确认层（单条 420 / 批量 460）。**删除 UI 只有一份** ——
/// #29 的 `⋯` 菜单、多选批量，和 #31 死链详情的「删除」都走它；这里只按源名算影响。
///
/// 「不可逆多走一步」：这里写**影响**（连镜像一起删 / 摘几条脚标 / 正文不删），
/// 不写「确定吗」。默认勾上「连镜像一起删」—— 留着没有任何用：下次重订同名源，
/// `refresh` 见 `.git` 就 fetch，你以为「早拉过」。
pub(crate) struct DeleteConfirm {
    /// 要删的源名（`sources.json` 的 `name`），按列表顺序。
    pub(crate) names: Vec<String>,
    pub(crate) keep_mirror: bool,
    pub(crate) busy: bool,
    pub(crate) err: Option<String>,
}

/// 添加订阅（E2）：**先看货再订**。地址 → 解析 → 预览条数 / 体积 → 订阅。
///
/// Nous#33：多一格「凭证」—— 引用元素页里一颗 `kind:"credential"` 的包
/// （`selected: None` = 匿名）。**没有输入框**：不在订阅页造第二个填 token 的地方，
/// 值的家在元素页 + 内核的 0600 文件。下拉里过期 / 缺值的包露出来但灰掉；
/// 想要新的去元素页「新建」（下拉尾行跳元素页）。
pub(crate) struct AddForm {
    pub(crate) url: Entity<InputState>,
    pub(crate) name: Entity<InputState>,
    pub(crate) branch: Entity<InputState>,
    pub(crate) prefix: Entity<InputState>,
    /// 选中的凭证包 id；`None` = 匿名（默认）。不存状态副本 —— 灰不灰每次照引擎现算。
    pub(crate) credential: Option<String>,
    pub(crate) preview: Option<Preview>,
    pub(crate) busy: bool,
    pub(crate) err: Option<String>,
}

/// 导出（F1）：把订阅表变成一段可复制的文本，格式**就是** sources.json。
pub(crate) struct ExportView {
    pub(crate) text: String,
    /// 只读文本框（选中 / 复制交给它，不靠 div 里的字选）。
    pub(crate) boxed: Entity<TextareaState>,
}

/// 导入（F2）：粘贴 → 解析 → 预览 → 确认。只加不改。
pub(crate) struct ImportView {
    pub(crate) text: Entity<TextareaState>,
    /// 解析出来的预览计划（None = 还没解析）。
    pub(crate) plan: Option<MergePlan>,
    pub(crate) err: Option<String>,
    pub(crate) busy: bool,
    /// 预览之后的第二道确认（整份 write_sources 是替换写，不可逆 —— 多走一步）。
    pub(crate) confirming: bool,
}

/// #39：上游页空态的起步推荐 —— 硬编码在客户端（就是营销文案，不查不验），
/// 将来换列表改这里即可。描述与 license 字样**写死**，内核不掺和。
/// 「＋ 添加自己的…」不在表里：它是既有「添加订阅」入口的兑底，永远排在推荐块下面。
pub(crate) struct Recommended {
    pub(crate) name: &'static str,
    pub(crate) url: &'static str,
    pub(crate) desc: &'static str,
}

pub(crate) const RECOMMENDED: &[Recommended] = &[
    Recommended {
        name: "anthropics/skills",
        url: "https://github.com/anthropics/skills",
        desc: "Anthropic 官方技能仓（pdf-extract 等） · MIT",
    },
    Recommended {
        name: "obra/superpowers",
        url: "https://github.com/obra/superpowers",
        desc: "严格 TDD / codemode 一路（tdd、wizard 等） · MIT",
    },
    Recommended {
        name: "mattpocock/skills",
        url: "https://github.com/mattpocock/skills",
        desc: "调研 / 拷问 / 写作（research、grilling 等） · MIT",
    },
];

/// 推荐行的行内状态：闲 → 忙 → 成（✓）/ 败（留话可重试）。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RecRow {
    Idle,
    Busy,
    Done,
    Failed(String),
}

/// 推荐行按钮 id（`ghost` 要 `&'static str`，按索引取，不每次渲染泄露一个）。
const REC_IDS: [&str; 3] = ["rec-0", "rec-1", "rec-2"];

// ── #30：订阅源头像 ──────────────────────────────────────────────

/// 一个 owner 的头像状态机：**占位先行，图到只换内容不重排**。
/// `Pending` / `Fail` / 没这条 → 首字母方块；`Ok` → 真图。永远没有「空格」。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum AvatarCell {
    /// 代理请求在路上（渲染上 = 首字母方块，尺寸一样所以不跳）。
    Pending,
    /// 解好的 BGRA 帧。
    Ok(Arc<RenderImage>),
    /// 取不到 / 解不动：会话内不再重试，永远首字母方块。
    Fail,
}

/// 订阅表单里那份「凭证下拉」的一行（Nous#103 → Desk#33）。
/// `id` 是元素库里 credential 包的 id；匿名那行不在表里 —— 它是缺省态，单独画。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CredentialPick {
    /// 匿名（默认）。引擎那边就是「不写 `credential` 键」。
    Anonymous,
    /// 一颗现成的凭证包（灰不灰由 `usable` 说，但**露出来**：过期/缺值的也要看得见）。
    Package {
        id: String,
        /// `package_kind()` 那套映射翻出来的中文类型（HTTPS token / SSH key / …）。
        label: String,
        /// 引擎现算的就绪状态；老引擎没回 `credential` 块 = `None`（不猜，不灰）。
        state: Option<String>,
        /// 有值（`ready`）才可选；过期 / 缺值 / 未知状态 → 灰（露出但不挂点）。
        usable: bool,
    },
}

/// 订阅表单里那个凭证下拉的候选项：匿名永远是第一项，之后是元素库里全部
/// `kind:"credential"` 的包（顺序照引擎回包，不重排）。
///
/// 纯函数，不碰 `Desktop` —— 元素页数据没拉到 / 引擎不带 credential 时表里只有匿名，
/// 一切照旧（票面验收 1：faux 引擎不带 credential 时一切照旧）。
pub(crate) fn credential_picks(data: Option<&Elements>) -> Vec<CredentialPick> {
    let mut picks = vec![CredentialPick::Anonymous];
    if let Some(data) = data {
        for e in &data.packages {
            if !e.is_credential() {
                continue;
            }
            let state = e.credential().map(|c| c.state().to_string());
            picks.push(CredentialPick::Package {
                id: e.id.clone(),
                label: credential_kind_label(e.ckind()),
                usable: e.credential().is_some_and(|c| c.is_ready()),
                state,
            });
        }
    }
    picks
}

/// 凭证类型的中文标签：行尾那一格 / 下拉里那一行共用一份映射
/// （票面：`HTTPS token` / `SSH key` / `用户+密码` / `API key`，未知 `ckind` 照实透传）。
pub(crate) fn credential_kind_label(ckind: Option<&str>) -> String {
    match ckind {
        Some("token") => "HTTPS token".into(),
        Some("ssh-key") => "SSH key".into(),
        Some("userpass") => "用户+密码".into(),
        Some("api-key") => "API key".into(),
        Some(other) => other.to_string(),
        None => "凭证".into(),
    }
}

/// 地址的域（订阅表单里「为这个域建组」的那句提示用）：
/// `https://git.acme.local/scm/x.git` → `git.acme.local`。
/// ssh / 裸路径 → `None`（提示不弹，不猜域）。
pub(crate) fn host_of_url(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    let port = parsed.port();
    Some(match port {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    })
}

/// owner 只从 http(s) 地址的**第一段**取；ssh 内网仓 / 裸路径 / 空路径 → `None`
/// （意味着「不打代理端、直接首字母方块」，不是错误）。
pub(crate) fn owner_of(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let seg = parsed.path_segments()?.next()?.trim();
    if seg.is_empty() { None } else { Some(seg.to_string()) }
}

/// PNG 字节 → `RenderImage`（RGBA→BGRA，GPUI 要的字节序）。
/// 解不动出 `None` —— 落首字母方块是调用方的事，这里不 panic。
fn decode_png(bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    let mut rgba = image::load_from_memory(&bytes).ok()?.to_rgba8();
    rgba.pixels_mut().for_each(|p| p.0.swap(0, 2));
    let frame = image::Frame::new(rgba);
    Some(Arc::new(RenderImage::new(smallvec::SmallVec::from_elem(
        frame, 1,
    ))))
}

/// 头像格（#30）：占位和真图**同尺寸同 flex-basis** —— 图到那一刻不许跳 24px。
/// 圆角不写死，跟 `t().r()` 走（mono 皮 0 = 方图，ModelS 等皮自动变圆）。
fn avatar_tile(desk: &Desktop, owner: Option<&str>, size: f32) -> AnyElement {
    if let Some(AvatarCell::Ok(image)) =
        owner.and_then(|o| desk.upstream.avatars.get(o))
    {
        return img(ImageSource::Render(image.clone()))
            .w(t().d(size))
            .h(t().d(size))
            .flex_none()
            .rounded(t().r(6.))
            .into_any_element();
    }
    // 占位 = 首字母方块（accent_soft 底、1px 边），和真图同尺寸同 flex-basis。
    let letter = owner
        .and_then(|o| o.chars().next())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    div()
        .w(t().d(size))
        .h(t().d(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(t().r(6.))
        .bg(rgb(t().p.accent_soft))
        .border(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .text_size(t().fs(size * 0.45))
        .text_color(rgb(t().p.text_2))
        .child(letter)
        .into_any_element()
}

/// 一键订阅的那条订阅：**既有 write_sources 腿 + 默认配置**（不选分支、不选子目录），
/// 名字从地址取、撞表自动退让 —— 和「添加订阅」同一套取名规则，不另造。
pub(crate) fn recommended_source(idx: usize, taken: &[String]) -> Option<Source> {
    let rec = RECOMMENDED.get(idx)?;
    Some(Source::new(derive_name(rec.url, taken), rec.url, None, None))
}

/// 换地址（Desk#31）：只改 `sources.json` 那一行的 `url`。
///
/// 名字 / 分支 / 子目录 / 认的版本（`version`）**都不动** —— 它们是「这条订阅是什么」，
/// 不是「它在哪」。所以这里只有一格输入，不复制「添加订阅」那四个框。
/// 换完要**真出一次网**（`check`）才算数：不出网就宣布「修好了」是在猜。
pub(crate) struct UrlForm {
    pub(crate) name: String,
    pub(crate) url: Entity<InputState>,
    /// 原来的地址（没改就提示「地址没变」，不发第二次写）。
    pub(crate) old: String,
    pub(crate) busy: bool,
    pub(crate) err: Option<String>,
}

/// 换凭证包（Desk#33 review）：auth-failed 死链的第三个出口改成换**已有**的包。
/// 候选照订阅表单的 `credential_picks`（含过期/缺值灰显），选完走既有
/// write_sources 腿改那一行的 `credential` —— 不跳元素页，不造新调用。
pub(crate) struct SwitchCredForm {
    /// 哪个源（`sources.json` 里的 `name`）。
    pub(crate) name: String,
    /// 选中的包 id；`None` = 匿名（把那行的 `credential` 摘掉）。
    pub(crate) picked: Option<String>,
    pub(crate) busy: bool,
    pub(crate) err: Option<String>,
}

/// #34：版本选择器弹层（形式②）。打开时问一次 `GET …/upstream/:id/tags`。
/// 无 tag 仓（`tags` 空）退化成「提交历史」提示 + 快照行，切换仍走同一条 pin 腿
/// （钉 commit，只是没有门面）。
pub(crate) struct VersionPicker {
    /// 哪个源的选择器。
    pub(crate) name: String,
    /// tags 清单（tags 回包；`None` = 还在路上）。
    pub(crate) tags: Option<Vec<PickerRow>>,
    /// tags 端点挂了（老引擎 404 = 没这条腿，弹层退回「版本管理要新内核」提示）。
    pub(crate) err: Option<String>,
    /// 搜索框（纯本地过滤，敲字不发请求）。
    pub(crate) query: Entity<InputState>,
}

/// Desk#75：确认层「真 diff」那一块的状态。
///
/// **开确认层就发请求**（`upstream_pick_version`），pin 不等它 —— 两条腿各跑各的。
/// 端点 400 / 404 / 网络失败都只影响**摘要那一行**，不影响「切过去」。
#[derive(Debug, Clone, Default)]
pub(crate) enum DiffState {
    /// 还没回来（刚发请求 / 重试中）。渲染成一行占位骨架，不跳高度。
    #[default]
    Loading,
    /// 拿到了内核回包（`from/to/summary/files/truncated` 原样透传）。
    /// `Box` 是为了不把整个枚举撑到 368 字节（`Loading` / `Failed` 也被拖胖）。
    Ready(Box<nous_engine::upstream::DiffReport>),
    /// 版本差异算不出来（老引擎 404 / ref 解析不出 400 / 网络）：一行小字。
    Failed(String),
    /// 还没钉过一版（没有旧锚），**没有可比的基准** —— 这是正常态，不是错误：
    /// 中性色一行小字，不染红、不写「算不出来」。
    NoBase,
}

/// 摘要行要画什么（纯文案模型 —— 渲染层不再自己算数字 / 拼话）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DiffLine {
    /// `正在比对…`（一行骨架，占住那一行的高）。
    Loading,
    /// `+340 −88 · 12 个文件`：三个数字全照回包，**不自己加和**。
    Numbers { added: u64, deleted: u64, files: usize },
    /// `版本差异算不出来：<引擎回的 error>`。
    Failed(String),
    /// `还没有可比的基准版本`（还没钉过一版）：中性文案，跟真失败分开。
    NoBase,
}

impl DiffLine {
    pub(crate) fn text(&self) -> String {
        match self {
            // 一行、不带进度条：骨架本身说明「在等」，这句话是给人的兜底。
            DiffLine::Loading => String::from("正在比对…"),
            DiffLine::Numbers { added, deleted, files } => {
                format!("+{added} −{deleted} · {files} 个文件")
            }
            DiffLine::Failed(msg) => format!("版本差异算不出来：{msg}"),
            DiffLine::NoBase => String::from("还没有可比的基准版本"),
        }
    }

    /// 只有失败那行按错误色画；数字 / 加载中 / 无基准都是 muted。
    pub(crate) fn is_error(&self) -> bool {
        matches!(self, DiffLine::Failed(_))
    }
}

pub(crate) fn diff_line(state: &DiffState) -> DiffLine {
    match state {
        DiffState::Loading => DiffLine::Loading,
        DiffState::Ready(report) => DiffLine::Numbers {
            added: report.summary.added,
            deleted: report.summary.deleted,
            // 总数取 `summary.files`：`files` 被截到 500 条时它不是总数。
            files: report.summary.files,
        },
        DiffState::Failed(msg) => DiffLine::Failed(msg.clone()),
        DiffState::NoBase => DiffLine::NoBase,
    }
}

/// 清单一行的标记（点色只看 `state`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiffMark {
    Added,
    Deleted,
    Modified,
}

/// 清单一行要画什么（点 / 路径 / 两个行数 / 二进制标签）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiffRow {
    pub(crate) mark: DiffMark,
    /// `renamed` 时是 `旧 → 新`，其余就是 `path`。
    pub(crate) path: String,
    pub(crate) added: Option<String>,
    pub(crate) deleted: Option<String>,
    /// `binary:true` 时是 `二进制`（**不带行数** —— 内核没给，不编成 0）。
    pub(crate) binary_label: Option<&'static str>,
}

pub(crate) fn diff_row(file: &nous_engine::upstream::DiffFile) -> DiffRow {
    let mark = match file.state.as_str() {
        "added" => DiffMark::Added,
        "deleted" => DiffMark::Deleted,
        // `renamed` 与其它未知值都按「改过」画：点色是提示，不该因为一个新 state 就消失。
        _ => DiffMark::Modified,
    };
    let path = match (file.state.as_str(), file.from_path.as_deref()) {
        ("renamed", Some(from)) => format!("{from} → {}", file.path),
        _ => file.path.clone(),
    };
    // 二进制没有行数：`None` 就是没有，不补 0。
    let (added, deleted) = if file.binary {
        (None, None)
    } else {
        (
            file.added.map(|n| format!("+{n}")),
            file.deleted.map(|n| format!("−{n}")),
        )
    };
    DiffRow {
        mark,
        path,
        added,
        deleted,
        binary_label: file.binary.then_some("二进制"),
    }
}

/// 内核截到 500 条时清单底部的那一行（票面原文）。
pub(crate) const DIFF_TRUNCATED_NOTE: &str = "只列了前 500 个改动文件";

pub(crate) fn diff_footer(report: &nous_engine::upstream::DiffReport) -> Option<&'static str> {
    report.truncated.then_some(DIFF_TRUNCATED_NOTE)
}

/// 确认层整层不超过视口的这个比例（同 `#38` 的 `adopt_overlay` 口径）。
pub(crate) const SWITCH_DIALOG_VIEWPORT_FRAC: f32 = 0.86;
/// 除文件清单外的固定部分（标题 / 说明 / 门面锚两行 / 摘要行 / 三条影响 / 按钮）
/// 的估算高（逻辑像素）。**只用于限高策略**，不是布局常量 —— 渲染仍然由内容撑开。
pub(crate) const SWITCH_CHROME_H: f32 = 320.;
/// 一行文件清单的估算高（`py` + 11px 行）。只给限高策略的单测用。
#[cfg(test)]
pub(crate) const DIFF_ROW_H: f32 = 24.;
/// 文件清单可见高度上限（内部滚动；同 `#38` 邻居段的量级）。
pub(crate) const DIFF_LIST_MAX_H: f32 = 240.;

/// 文件清单的 `max_h`：整层预算（视口 86%）减掉固定部分，再压到上限。
/// 行数不参与 —— 500 条和 26 条占一样高，多的滚。
pub(crate) fn diff_list_max_h(viewport_h: f32) -> f32 {
    let budget = viewport_h * SWITCH_DIALOG_VIEWPORT_FRAC - SWITCH_CHROME_H;
    budget.clamp(0., DIFF_LIST_MAX_H)
}

/// 展开后估算的整层高（固定部分 + 清单：清单最多吃到 `diff_list_max_h`）。
/// 判据 4 用它断言「26 个文件展开后整层不超出窗口」。只给单测用。
#[cfg(test)]
pub(crate) fn switch_dialog_est_h(rows: usize, viewport_h: f32) -> f32 {
    let list = (rows as f32 * DIFF_ROW_H).min(diff_list_max_h(viewport_h));
    SWITCH_CHROME_H + list
}

/// 「看完整 diff」按钮：拿到了非空清单才给 —— 点了没反应比不画更差。
pub(crate) fn diff_toggle_visible(confirm: &SwitchConfirm) -> bool {
    matches!(&confirm.diff, DiffState::Ready(report) if !report.files.is_empty())
}

/// 「切过去」能不能点：**只看 pin 在不在路上**，diff 失败不挡（切版本不需要它）。
pub(crate) fn switch_go_enabled(confirm: &SwitchConfirm) -> bool {
    !confirm.busy
}

/// pin 失败：只落 `err`、松 `busy`；**展开态与清单原样留着**
/// （同一 `requestId` 重试只重发 pin，不重新算 diff —— 否则重试一次就闪一次骨架）。
pub(crate) fn switch_pin_failed(confirm: &mut SwitchConfirm, err: String) {
    confirm.busy = false;
    confirm.err = Some(err);
}

/// diff 请求腿刚起步就断连（`up_client()` 拿不到）：把摘要落成一行失败行，
/// **不是空 return 把摘要永久停在骨架**。抽成函数是为了能脱离 `Desktop` 单测。
pub(crate) fn switch_diff_unavailable(confirm: &mut SwitchConfirm) {
    confirm.diff = DiffState::Failed(String::from("未连接引擎"));
}

/// #34：切版本确认层。**不可逆动作多走一步** —— 写影响不写「确定吗」。
/// 影响三条都是本地推导：已导入不动 / 本地改过只标不覆盖 / 锚从旧换新。
/// 400 BadTag 时 `bad_tags` 携带引擎回的现有清单，就地展示。
pub(crate) struct SwitchConfirm {
    pub(crate) source: String,
    /// 目标门面 tag（无 tag 仓 = commit 短哈希展示）。
    pub(crate) tag: String,
    /// 目标锚（tags 清单里的 sha；无 tag 仓时是镜像里的 commit）。
    pub(crate) pin: String,
    /// 当前门面（可能没有）。
    pub(crate) cur_tag: Option<String>,
    /// 当前锚（可能没有）。
    pub(crate) cur_sha: Option<String>,
    pub(crate) busy: bool,
    pub(crate) err: Option<String>,
    /// 400 BadTag 的现有 tag 清单（就地展示，让人重选）。
    pub(crate) bad_tags: Option<Vec<PickerRow>>,
    /// Desk#75：两个版本之间的真 diff（开确认层就发，pin 不等它）。
    pub(crate) diff: DiffState,
    /// Desk#75：「看完整 diff」是否展开。失败（pin 400 / diff 失败）都不清它。
    pub(crate) diff_open: bool,
}

pub(crate) struct UpstreamState {
    pub(crate) mode: UpMode,
    pub(crate) sources: Option<Vec<Source>>,
    pub(crate) overview: Option<UpstreamOverview>,
    /// 当前看的源（`sources.json` 里的 `name`）。
    pub(crate) sub: Option<String>,
    /// 当前看的候选目录（仓内相对路径，含 prefix）。
    pub(crate) node: Option<String>,
    tree: Option<Vec<TreeItem>>,
    text: Option<String>,
    /// 挑选篮（只存 home 名字 —— 订阅名是 `sub`，两者一起才定位一条）。
    pub(crate) picked: Vec<String>,
    /// 治理里选中的那一条（`<源>/<home>`）。
    pub(crate) inbox: Option<String>,
    compared: Option<Vec<ComparedFile>>,
    /// 导入这条技能之前的逐文件比对（A2 的确认层要列文件）。
    pub(crate) adopt: Option<AdoptConfirm>,
    pub(crate) batch: Option<BatchReport>,
    pub(crate) add: Option<AddForm>,
    pub(crate) export: Option<ExportView>,
    pub(crate) import: Option<ImportView>,
    /// 换地址（#31）：只改 url 一格。
    pub(crate) change_url: Option<UrlForm>,
    /// 换凭证包（Desk#33 review）：auth-failed 死链的「换一个凭证包…」出口 ——
    /// 从现有的 credential 包里挑一颗，选中后走既有 write_sources 腿改
    /// `sources.json` 那行的 `credential`。`None` = 浮层关着。
    pub(crate) switch_cred: Option<SwitchCredForm>,
    /// 多选态（M1）：左栏头变「已选 N · 全选 · 取消」，每行前长出方框。
    pub(crate) sel_mode: bool,
    pub(crate) sel: HashSet<String>,
    /// 删除确认层（单条 / 批量共用一份；#31 的死链详情也走它）。
    pub(crate) delete: Option<DeleteConfirm>,
    /// 逐条状态（`upstream/states`）：列表行 chip 的唯一依据。
    pub(crate) states: Option<Vec<nous_engine::upstream::SkillState>>,
    /// #39：空态推荐块的行内状态（与 `RECOMMENDED` 等长），闲/忙/✓/败。
    pub(crate) rec: Vec<RecRow>,
    /// #30：owner → 头像状态（内存缓存，会话内不重复拉）。
    pub(crate) avatars: HashMap<String, AvatarCell>,
    /// #34：版本选择器弹层（形式②）。打开时拉一次 tags 清单。
    pub(crate) picker: Option<VersionPicker>,
    /// #34：切版本确认层（不可逆动作多走一步）。
    pub(crate) switch_confirm: Option<SwitchConfirm>,
    /// #34：「稍后」过的（源, 版本）—— 内存态，下次 check 再提。
    pub(crate) dismissed: Vec<(String, String)>,
    /// #34：跳过表（本地状态，不进内核）。启动时读一次。
    pub(crate) skip: serde_json::Map<String, serde_json::Value>,
    /// #34：定时 check 腿在跑（防重复点火；关页退出）。
    pub(crate) check_loop_on: bool,
    pub(crate) loading: bool,
    pub(crate) busy: Option<String>,
    pub(crate) error: Option<String>,
}

impl UpstreamState {
    pub(crate) fn new() -> Self {
        Self {
            mode: UpMode::Browse,
            sources: None,
            overview: None,
            sub: None,
            node: None,
            tree: None,
            text: None,
            picked: Vec::new(),
            inbox: None,
            compared: None,
            adopt: None,
            batch: None,
            add: None,
            export: None,
            import: None,
            change_url: None,
            switch_cred: None,
            sel_mode: false,
            sel: HashSet::new(),
            delete: None,
            states: None,
            rec: RECOMMENDED.iter().map(|_| RecRow::Idle).collect(),
            avatars: HashMap::new(),
            picker: None,
            switch_confirm: None,
            dismissed: Vec::new(),
            skip: serde_json::Map::new(),
            check_loop_on: false,
            loading: false,
            busy: None,
            error: None,
        }
    }

    /// 概览里当前源那一行（`bytes` / `entries` / 三版本都在它上面）。
    pub(crate) fn row(&self) -> Option<&UpstreamStatus> {
        let sub = self.sub.as_deref()?;
        self.overview
            .as_ref()?
            .sources
            .iter()
            .find(|s| s.name == sub)
    }

    /// 概览里某个源那一行（不限当前选中的）。
    pub(crate) fn row_of(&self, name: &str) -> Option<&UpstreamStatus> {
        self.overview.as_ref()?.sources.iter().find(|s| s.name == name)
    }

    /// 这个源判死了没。**只读内核给的 `dead`**：老内核没有这个键就是没死，
    /// 客户端不从 `errors[]` 的文本里认字（那就是猜）。
    pub(crate) fn is_dead(&self, source: &str) -> bool {
        self.row_of(source).is_some_and(|r| r.dead)
    }

    /// 脚标指向这个源的、已导入的技能名（`states` 现成那份；删除确认层要用）。
    pub(crate) fn skills_of(&self, source: &str) -> Vec<String> {
        self.states
            .as_ref()
            .map(|v| {
                v.iter()
                    .filter(|s| s.source == source)
                    .map(|s| s.name.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 订阅了几个源（树上那行「上游 N 个源」用）。
    pub(crate) fn sources_len(&self) -> usize {
        self.sources.as_ref().map(|s| s.len()).unwrap_or(0)
    }

    pub(crate) fn candidates(&self) -> &[TreeItem] {
        self.tree.as_deref().unwrap_or(&[])
    }

    /// 当前源里含 `SKILL.md` 的目录（候选技能），去掉文件名那一层。
    fn homes(&self) -> Vec<(String, usize)> {
        let Some(row) = self.row() else { return Vec::new() };
        let prefix = row.prefix.clone().unwrap_or_default();
        let strip = |path: &str| -> String {
            let rel = if prefix.is_empty() {
                path.to_string()
            } else {
                path.strip_prefix(&format!("{prefix}/")).unwrap_or(path).to_string()
            };
            rel.trim_end_matches("SKILL.md").trim_end_matches('/').to_string()
        };
        let mut homes: Vec<(String, usize)> = Vec::new();
        for item in self.candidates() {
            if !item.path.ends_with("SKILL.md") {
                continue;
            }
            let home = strip(&item.path);
            if home.is_empty() {
                continue;
            }
            let files = self
                .candidates()
                .iter()
                .filter(|i| {
                    let rel = if prefix.is_empty() {
                        i.path.clone()
                    } else {
                        i.path.strip_prefix(&format!("{prefix}/")).unwrap_or(&i.path).to_string()
                    };
                    rel.starts_with(&format!("{home}/"))
                })
                .count();
            homes.push((home, files));
        }
        homes.sort();
        homes.dedup_by(|a, b| a.0 == b.0);
        homes
    }
}

impl Desktop {
    fn up_client(&self) -> Option<UpstreamClient> {
        let url = self.conn.host.clone();
        let token = self.conn.resolve_token();
        match UpstreamClient::with_token(&url, std::time::Duration::from_secs(20), token.as_deref()) {
            Ok(c) => Some(c),
            Err(e) => {
                log::warn!("上游客户端建不起来：{e}");
                None
            }
        }
    }

    /// 打开工作台：读订阅表 + 概览（**只读盘，不联网**）。没有订阅时停在一个空态，
    /// 不是错误 —— 「一个源都没订」是正常起点。
    pub(crate) fn upstream_open(&mut self, mode: UpMode, cx: &mut Context<Self>) {
        self.resources.view = crate::resource_write::View::Upstream;
        self.upstream.mode = mode;
        // #34：跳过表（本地）读一次 + 定时 check 腿起一圈（每 6 分钟，逐源只查不拉）。
        if self.upstream.skip.is_empty() {
            self.upstream.skip = SkipFile { path: skip_file_path() }.load();
        }
        self.upstream_start_check_loop(cx);
        self.upstream_load(cx);
    }

    pub(crate) fn upstream_close(&mut self, cx: &mut Context<Self>) {
        self.resources.view = crate::resource_write::View::Browse;
        // #34：定时腿跟着页走（页关了就别再问远端）。
        self.upstream_stop_check_loop(cx);
        cx.notify();
    }

    pub(crate) fn upstream_load(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.up_client() else {
            self.upstream.error = Some("还没连上引擎".into());
            cx.notify();
            return;
        };
        self.upstream.loading = true;
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let sources = {
                let c = client.clone();
                handle.spawn(async move { c.sources().await }).await
            };
            let overview = {
                let c = client.clone();
                handle.spawn(async move { c.overview().await }).await
            };
            let _ = this.update(cx, |this, cx| {
                this.upstream.loading = false;
                match sources {
                    Ok(Ok(sources)) => {
                        // 选中的源：偏好当前这个，其次第一个（列表顺序 = sources.json 顺序）。
                        let names: Vec<&str> = sources.sources.iter().map(|s| s.name.as_str()).collect();
                        let keep = this
                            .upstream
                            .sub
                            .as_deref()
                            .filter(|n| names.contains(n))
                            .map(str::to_string)
                            .or_else(|| names.first().map(|n| (*n).to_string()));
                        this.upstream.sub = keep;
                        this.upstream.sources = Some(sources.sources);
                        this.upstream.error = None;
                    }
                    Ok(Err(e)) => this.upstream.error = Some(format!("订阅表读不到：{e}")),
                    Err(e) => this.upstream.error = Some(format!("订阅表任务挂了：{e}")),
                }
                match overview {
                    Ok(Ok(o)) => this.upstream.overview = Some(o),
                    Ok(Err(e)) => log::info!("上游概览读不到：{e}"),
                    Err(e) => log::info!("上游概览任务挂了：{e}"),
                }
                // #30：概览一到就把头像都拉上（渲染层只读缓存，不发请求）。
                this.upstream_prefetch_avatars(cx);
                let sub = this.upstream.sub.clone();
                if let Some(sub) = sub {
                    this.upstream_load_tree(sub, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 读一个源的镜像清单（`upstream/tree?path=`）：候选目录 + 已导入的对齐。
    pub(crate) fn upstream_load_tree(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(client) = self.up_client() else { return };
        let prefix = self
            .upstream
            .overview
            .as_ref()
            .and_then(|o| o.sources.iter().find(|s| s.name == name))
            .and_then(|s| s.prefix.clone())
            .unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let tree = {
                let c = client.clone();
                let name = name.clone();
                let prefix = prefix.clone();
                handle.spawn(async move { c.tree(&name, &prefix).await }).await
            };
            let _ = this.update(cx, |this, cx| match tree {
                Ok(Ok(tree)) => {
                    this.upstream.tree = Some(tree.items);
                    // 默认选中第一条候选（有镜像时列表不该是空的选中态）。
                    if this.upstream.node.is_none()
                        && let Some(first) = this.upstream.homes().first()
                    {
                        let home = first.0.clone();
                        this.upstream_pick_node(home, cx);
                        return;
                    }
                    cx.notify();
                }
                // 镜像还没拉（`missing`）是**正常状态**，不是错误：提示「先 refresh」。
                Ok(Err(e)) => {
                    log::info!("清单读不到（可能没拉镜像）：{e}");
                    this.upstream.tree = Some(Vec::new());
                    cx.notify();
                }
                Err(e) => log::info!("清单任务挂了：{e}"),
            });
        })
        .detach();
    }

    pub(crate) fn upstream_select_source(&mut self, name: String, cx: &mut Context<Self>) {
        if self.upstream.sub.as_deref() == Some(name.as_str()) {
            return;
        }
        self.upstream.sub = Some(name.clone());
        self.upstream.node = None;
        self.upstream.tree = None;
        self.upstream.text = None;
        self.upstream.picked.clear();
        self.upstream_load_tree(name, cx);
        cx.notify();
    }

    /// 选中一条候选，读它的 `SKILL.md`（正文要在预览列里看得见 —— 导入的是给模型执行的指令）。
    pub(crate) fn upstream_pick_node(&mut self, home: String, cx: &mut Context<Self>) {
        let (Some(sub), Some(row)) = (self.upstream.sub.clone(), self.upstream.row().cloned()) else {
            return;
        };
        let prefix = row.prefix.clone().unwrap_or_default();
        let path = if prefix.is_empty() {
            format!("{home}/SKILL.md")
        } else {
            format!("{prefix}/{home}/SKILL.md")
        };
        self.upstream.node = Some(home);
        let Some(client) = self.up_client() else { return };
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let file = {
                let c = client.clone();
                handle.spawn(async move { c.file(&sub, &path).await }).await
            };
            let _ = this.update(cx, |this, cx| match file {
                Ok(Ok(f)) => {
                    this.upstream.text = Some(f.text);
                    cx.notify();
                }
                Ok(Err(e)) => log::info!("正文读不到：{e}"),
                Err(e) => log::info!("正文任务挂了：{e}"),
            });
        })
        .detach();
    }

    /// #30：拉一个 owner 的头像（内核代理 + 缓存）。**只拉一次**：
    /// 状态机先记 `Pending`（渲染上已是首字母方块），回来才换 `Ok` / `Fail`，
    /// `cx.notify()` 一次 —— 换的是内容不是布局，行高不动。
    pub(crate) fn upstream_ensure_avatar(&mut self, owner: String, cx: &mut Context<Self>) {
        if self.upstream.avatars.contains_key(&owner) {
            return;
        }
        let Some(client) = self.up_client() else { return };
        self.upstream.avatars.insert(owner.clone(), AvatarCell::Pending);
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = {
                let c = client.clone();
                let o = owner.clone();
                handle.spawn(async move { c.avatar(&o).await }).await
            };
            let _ = this.update(cx, |this, cx| {
                let cell = match res {
                    Ok(Ok(bytes)) => match decode_png(bytes) {
                        Some(image) => AvatarCell::Ok(image),
                        // 解不动也兑底：不 panic、不弹窗，方块继续顶。
                        None => {
                            log::info!("头像解不动（落首字母方块）：{owner}");
                            AvatarCell::Fail
                        }
                    },
                    Ok(Err(e)) => {
                        log::info!("头像取不到（落首字母方块）：{owner} {e}");
                        AvatarCell::Fail
                    }
                    Err(e) => {
                        log::info!("头像任务挂了：{owner} {e}");
                        AvatarCell::Fail
                    }
                };
                this.upstream.avatars.insert(owner, cell);
                cx.notify();
            });
        })
        .detach();
    }

    /// #30：把当前知道的 owner 都过一遍 `ensure`：左栏 24、详情 40、技能页「上游」
    /// 行 16 的图全靠它 —— 渲染层只读缓存，不在渲染里发请求。
    pub(crate) fn upstream_prefetch_avatars(&mut self, cx: &mut Context<Self>) {
        let mut owners: Vec<String> = self
            .upstream
            .overview
            .as_ref()
            .map(|o| o.sources.iter().filter_map(|s| owner_of(&s.url)))
            .into_iter()
            .flatten()
            .collect();
        // 技能详情「上游」行的 owner：脚标里的源名 → 概览行 → url 第一段。
        // 概览没来 / 源已删 → 那行就永远是首字母方块（不是错误）。
        if let Some(states) = self.upstream.states.as_ref() {
            for state in states {
                if let Some(row) = self.upstream.row_of(&state.source)
                    && let Some(owner) = owner_of(&row.url)
                {
                    owners.push(owner);
                }
            }
        }
        owners.sort();
        owners.dedup();
        for owner in owners {
            self.upstream_ensure_avatar(owner, cx);
        }
    }

    pub(crate) fn upstream_check(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.up_client() else { return };
        self.upstream.busy = Some("正在问远端…".into());
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = handle.spawn(async move { client.check(None).await }).await;
            let _ = this.update(cx, |this, cx| {
                this.upstream.busy = None;
                match res {
                    Ok(Ok(_)) => {
                        this.notify("检查完了", NoticeKind::Info, cx);
                        this.upstream_refresh_overview(cx);
                        this.upstream_refresh_states(cx);
                    }
                    Ok(Err(e)) => this.notify(format!("{e}"), NoticeKind::Error, cx),
                    Err(e) => this.notify(format!("任务挂了：{e}"), NoticeKind::Error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 只重读逐条状态（`upstream/states`）。技能页的 chip、banner 的「几条变了」都读它。
    pub(crate) fn upstream_refresh_states(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.up_client() else { return };
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = handle.spawn(async move { client.states().await }).await;
            let _ = this.update(cx, |this, cx| match res {
                Ok(Ok(states)) => {
                    this.upstream.states = Some(states.skills);
                    // #30：技能详情「上游」行的 16px 头像靠这份口径补拉。
                    this.upstream_prefetch_avatars(cx);
                    cx.notify();
                }
                // 没订阅 / 没导入过 → 空表就是正确答案；读不到也别把技能页染红。
                Ok(Err(e)) => log::info!("逐条状态读不到：{e}"),
                Err(e) => log::info!("逐条状态任务挂了：{e}"),
            });
        })
        .detach();
    }

    /// 只重读概览（refresh / pin / sync 之后三版本都变了），顺手把订阅表补齐
    /// —— 技能页树上那行「上游 N 个源」读的是 `sources`，它不该等到打开工作台才有数。
    pub(crate) fn upstream_refresh_overview(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.up_client() else { return };
        let need_sources = self.upstream.sources.is_none();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let sources = if need_sources {
                let c = client.clone();
                handle.spawn(async move { c.sources().await }).await.ok().and_then(|r| r.ok())
            } else {
                None
            };
            let res = handle.spawn(async move { client.overview().await }).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(sources) = sources {
                    this.upstream.sources = Some(sources.sources);
                }
                if let Ok(Ok(o)) = res {
                    this.upstream.overview = Some(o);
                }
                this.upstream_prefetch_avatars(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 三个显式动作：refresh / pin / sync。名字不同、端点不同、后果不同 —— 不合并。
    pub(crate) fn upstream_op(&mut self, op: &'static str, cx: &mut Context<Self>) {
        let Some(name) = self.upstream.sub.clone() else { return };
        self.upstream_op_named(name, op, cx);
    }

    /// 同上，但显式点名一个源 —— 行尾菜单可以对**非当前选中**的那一行动手。
    pub(crate) fn upstream_op_named(
        &mut self,
        name: String,
        op: &'static str,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.up_client() else { return };
        let label = match op {
            "refresh" => "拉镜像",
            "pin" => "钉住",
            "sync" => "同步并重钉",
            _ => return,
        };
        self.upstream.busy = Some(format!("{label}…"));
        // 死链但镜像还在：refresh 注定失败，但本地库存还能用 —— 失败时的 toast 要说清。
        let soft_dead = self
            .upstream
            .row_of(&name)
            .is_some_and(|r| r.dead && r.mirror == "ready");
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = {
                let c = client.clone();
                let n = name.clone();
                handle
                    .spawn(async move {
                        match op {
                            "refresh" => c.refresh(&n).await.map(|_| ()),
                            "pin" => c.pin(&n, None).await.map(|_| ()),
                            _ => c.sync(&n).await.map(|_| ()),
                        }
                    })
                    .await
            };
            let _ = this.update(cx, |this, cx| {
                this.upstream.busy = None;
                match res {
                    Ok(Ok(())) => {
                        this.notify(format!("{label}完成"), NoticeKind::Info, cx);
                        this.upstream_refresh_overview(cx);
                        this.upstream_refresh_states(cx);
                        if this.upstream.sub.as_deref() == Some(name.as_str()) {
                            this.upstream_load_tree(name.clone(), cx);
                        }
                    }
                    Ok(Err(e)) => {
                        let msg = if op == "refresh" && soft_dead {
                            format!("{e}（上游失联，本地镜像还能用）")
                        } else {
                            format!("{e}")
                        };
                        this.notify(msg, NoticeKind::Error, cx);
                        // 失败本身也是证据：重读概览，让左栏红字当场出现，不必再手动刷。
                        this.upstream_refresh_overview(cx);
                        this.upstream_refresh_states(cx);
                    }
                    Err(e) => this.notify(format!("任务挂了：{e}"), NoticeKind::Error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 单条「检查更新」（行尾菜单）：只问这一个源，不动镜像。
    pub(crate) fn upstream_check_named(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(client) = self.up_client() else { return };
        self.upstream.busy = Some(String::from("正在问远端…"));
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = handle.spawn(async move { client.check(Some(&name)).await }).await;
            let _ = this.update(cx, |this, cx| {
                this.upstream.busy = None;
                match res {
                    Ok(Ok(_)) => {
                        this.notify("检查完了", NoticeKind::Info, cx);
                        this.upstream_refresh_overview(cx);
                        this.upstream_refresh_states(cx);
                    }
                    Ok(Err(e)) => this.notify(format!("{e}"), NoticeKind::Error, cx),
                    Err(e) => this.notify(format!("任务挂了：{e}"), NoticeKind::Error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ── #34：版本管理（胶囊+选择器 / 切换确认 / 通知 / 定时 check 腿）──────────

    /// 打开版本选择器（形式②）：问一次 `GET …/upstream/:id/tags`。
    /// 要 `window`（`InputState::new`）。
    pub(crate) fn upstream_open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.upstream.sub.clone() else { return };
        let Some(client) = self.up_client() else { return };
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("搜版本号 / 说明"));
        // 敲字要重画（搜索是纯本地过滤，不发请求）。
        cx.subscribe_in(&query, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        self.upstream.picker = Some(VersionPicker {
            name: name.clone(),
            tags: None,
            err: None,
            query,
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = handle.spawn(async move { client.tags(&name).await }).await;
            let _ = this.update(cx, |this, cx| {
                let Some(picker) = this.upstream.picker.as_mut() else { return };
                match res {
                    Ok(Ok(list)) => {
                        picker.tags = Some(
                            list.tags
                                .iter()
                                .map(|t| PickerRow {
                                    t: t.t.clone(),
                                    sha: t.sha.clone(),
                                    date: t.date.clone(),
                                    note: None,
                                    kind: Some(if t.t.contains("-rc") || t.t.contains("-beta") {
                                        String::from("pre")
                                    } else {
                                        String::from("stable")
                                    }),
                                })
                                .collect(),
                        );
                    }
                    Ok(Err(e)) => picker.err = Some(format!("{e}")),
                    Err(e) => picker.err = Some(format!("任务挂了：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn upstream_close_picker(&mut self, cx: &mut Context<Self>) {
        self.upstream.picker = None;
        cx.notify();
    }

    /// 选择器里选一行（tag + sha）→ 开确认层。当前行（`cur == t`）不进 —— 那行点不动。
    pub(crate) fn upstream_pick_version(
        &mut self,
        t: String,
        sha: String,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.upstream.row().cloned() else { return };
        // 已在这版上：不进确认层（那是在浪费一次点击）。
        if row.cur.as_deref() == Some(t.as_str()) {
            self.notify("已经钉在这版上", NoticeKind::Info, cx);
            return;
        }
        self.upstream.picker = None;
        let diff_from = row.cur_sha.clone();
        self.upstream.switch_confirm = Some(SwitchConfirm {
            source: row.name.clone(),
            tag: t.clone(),
            pin: sha.clone(),
            cur_tag: row.cur.clone(),
            cur_sha: row.cur_sha.clone(),
            busy: false,
            err: None,
            bad_tags: None,
            // 没有旧锚（还没钉过一版）就没有可比的基准：中性一行小字，照旧能切。
            diff: if diff_from.is_some() {
                DiffState::Loading
            } else {
                DiffState::NoBase
            },
            diff_open: false,
        });
        // #75：diff 与 pin **并行** —— 开确认层就发，pin 只在点「切过去」时发，两条腿互不 await。
        if let Some(from) = diff_from {
            self.upstream_start_diff(row.name.clone(), from, sha, cx);
        }
        cx.notify();
    }

    /// #75：`GET …/upstream/diff` 的请求腿。失败只换摘要那一行，不碰 pin / 不关确认层。
    /// 回包落地前核对「还是同一个目标」：确认层被关掉 / 目标被换成别的 tag 就丢弃这一次。
    pub(crate) fn upstream_start_diff(
        &mut self,
        source: String,
        from: String,
        to: String,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.up_client() else {
            // 断连时不能干 return 把摘要永远停在骨架：落成失败行，照旧能切。
            if let Some(confirm) = self.upstream.switch_confirm.as_mut() {
                switch_diff_unavailable(confirm);
            }
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = {
                let c = client.clone();
                let (s, f, t) = (source.clone(), from.clone(), to.clone());
                handle.spawn(async move { c.diff(&s, &f, Some(&t)).await }).await
            };
            let _ = this.update(cx, |this, cx| {
                let Some(confirm) = this.upstream.switch_confirm.as_mut() else { return };
                // 同一个确认层 → 同一个目标才对得上（bad_tags 就地重选会换 pin）。
                if confirm.source != source || confirm.pin != to {
                    return;
                }
                match res {
                    Ok(Ok(report)) => confirm.diff = DiffState::Ready(Box::new(report)),
                    Ok(Err(e)) => confirm.diff = DiffState::Failed(format!("{e}")),
                    Err(e) => confirm.diff = DiffState::Failed(format!("任务挂了：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn upstream_cancel_switch(&mut self, cx: &mut Context<Self>) {
        self.upstream.switch_confirm = None;
        cx.notify();
    }

    /// 确认了就切：`POST …/pin`（带 `pin` + `tag` + `requestId`）。
    /// requestId = 同一目标态同锚（回包丢了再点一次不落第二条提交）。
    pub(crate) fn upstream_do_switch(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = self.upstream.switch_confirm.as_ref() else { return };
        if confirm.busy {
            return;
        }
        let (source, pin, tag) = (confirm.source.clone(), confirm.pin.clone(), confirm.tag.clone());
        let request_id = switch_request_id(&source, &pin);
        let Some(client) = self.up_client() else { return };
        if let Some(confirm) = self.upstream.switch_confirm.as_mut() {
            confirm.busy = true;
            confirm.err = None;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = {
                let c = client.clone();
                let (source, pin, tag, request_id) = (
                    source.clone(),
                    pin.clone(),
                    tag.clone(),
                    request_id.clone(),
                );
                handle
                    .spawn(async move {
                        c.pin_version(&source, Some(&pin), Some(&tag), Some(&request_id)).await
                    })
                    .await
            };
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(Ok(receipt)) => {
                        this.upstream.switch_confirm = None;
                        let anchor = receipt.pin.as_deref().unwrap_or(&pin);
                        this.notify(
                            format!("切到 {tag} · 锚 {anchor}（镜像已 checkout）"),
                            NoticeKind::Info,
                            cx,
                        );
                        // 切完刷新该行：cur/cur_sha/behind 都变了。
                        this.upstream_refresh_overview(cx);
                        this.upstream_refresh_states(cx);
                        if this.upstream.sub.as_deref() == Some(source.as_str()) {
                            this.upstream_load_tree(source.clone(), cx);
                        }
                        // 已导入技能不重拉（它们没动）。
                    }
                    Ok(Err(UpstreamError::BadTag { message, tags })) => {
                        if let Some(confirm) = this.upstream.switch_confirm.as_mut() {
                            // #75：失败只落 err，展开态与清单原样留着（重试不重算 diff）。
                            switch_pin_failed(confirm, format!("{message}（引擎回了现有清单）"));
                            confirm.bad_tags = Some(
                                tags.iter()
                                    .map(|t| PickerRow {
                                        t: t.t.clone(),
                                        sha: t.sha.clone(),
                                        date: t.date.clone(),
                                        note: None,
                                        kind: None,
                                    })
                                    .collect(),
                            );
                        }
                    }
                    Ok(Err(e)) => {
                        if let Some(confirm) = this.upstream.switch_confirm.as_mut() {
                            switch_pin_failed(confirm, format!("{e}"));
                        }
                    }
                    Err(e) => {
                        if let Some(confirm) = this.upstream.switch_confirm.as_mut() {
                            switch_pin_failed(confirm, format!("任务挂了：{e}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 横幅三出口之一「跳过此版」：这个版本不再提醒，下个版本再说。
    /// **Desk 本地状态**（不进内核）—— 写 `~/.config/nousdesk/upstream-skip.json`。
    pub(crate) fn upstream_skip_version(&mut self, cx: &mut Context<Self>) {
        let Some(overview) = self.upstream.overview.as_ref() else { return };
        let Some((source, latest, _)) =
            pick_banner(&overview.sources, &self.upstream.skip, &self.upstream.dismissed)
        else {
            return;
        };
        let mut table = self.upstream.skip.clone();
        let now = chrono::Local::now().format("%Y-%m-%d").to_string();
        table.insert(
            source.clone(),
            serde_json::json!({ "version": latest, "at": now }),
        );
        let store = SkipFile { path: skip_file_path() };
        if let Err(e) = store.save(&table) {
            // 写不进也提示，但内存态照改（本次会话别再磨人）。
            log::warn!("跳过表写不进：{e}");
            self.notify(format!("跳过表写不进：{e}"), NoticeKind::Error, cx);
        }
        self.upstream.skip = table;
        self.notify(format!("{source} 的 {latest} 不再提醒（下个版本再说）"), NoticeKind::Info, cx);
        cx.notify();
    }

    /// 横幅三出口之二「稍后」：关横幅，下次 check 再提（内存态，不落盘）。
    pub(crate) fn upstream_later_version(&mut self, cx: &mut Context<Self>) {
        let Some(overview) = self.upstream.overview.as_ref() else { return };
        let Some((source, latest, _)) =
            pick_banner(&overview.sources, &self.upstream.skip, &self.upstream.dismissed)
        else {
            return;
        };
        self.upstream
            .dismissed
            .push((source.clone(), latest.clone()));
        cx.notify();
    }

    /// #34 定时 check 腿：进上游工作台起一圈 + 每 6 分钟一圈，`GET …/:id/check`
    /// **逐源**问（只查不拉）。回来了刷新概览（cur/behind 都在行里）。
    /// unreachable → 静默（死链口径归 #31/#102，这票不抢）。
    /// 与 SSE 合帧同款规矩：一个循环跑到底，不每秒重建。
    pub(crate) fn upstream_start_check_loop(&mut self, cx: &mut Context<Self>) {
        if self.upstream.check_loop_on {
            return;
        }
        self.upstream.check_loop_on = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                let alive = this
                    .update(cx, |this, _| this.upstream.check_loop_on)
                    .unwrap_or(false);
                if !alive {
                    break;
                }
                let sources: Vec<String> = this
                    .update(cx, |this, _| {
                        this.upstream
                            .overview
                            .as_ref()
                            .map(|o| o.sources.iter().map(|s| s.name.clone()).collect())
                            .unwrap_or_default()
                    })
                    .unwrap_or_default();
                for name in sources {
                    let client = this
                        .update(cx, |this, _| this.up_client())
                        .ok()
                        .flatten();
                    let Some(client) = client else { break };
                    let res = {
                        let Some(handle) = crate::TOKIO.get().cloned() else { break };
                        let n = name.clone();
                        handle
                            .spawn(async move { client.check_latest(&n).await })
                            .await
                    };
                    let still = this
                        .update(cx, |this, _| this.upstream.check_loop_on)
                        .unwrap_or(false);
                    if !still {
                        break;
                    }
                    match res {
                        Ok(Ok(check)) => {
                            if check.unreachable != Some(true) {
                                let _ = this.update(cx, |this, cx| {
                                    this.upstream_refresh_overview(cx);
                                    cx.notify();
                                });
                            }
                        }
                        Ok(Err(e)) => log::info!("版本 check 腿失败（{name}）：{e}"),
                        Err(e) => log::info!("版本 check 腿任务挂了（{name}）：{e}"),
                    }
                    // 圈内歇 2s，别把引擎连着打。
                    smol::Timer::after(std::time::Duration::from_secs(2)).await;
                }
                // 一圈 6 分钟（对齐 demo「跟拉镜像同一条腿」的节奏）。
                smol::Timer::after(std::time::Duration::from_secs(360)).await;
            }
        })
        .detach();
    }

    pub(crate) fn upstream_stop_check_loop(&mut self, cx: &mut Context<Self>) {
        self.upstream.check_loop_on = false;
        cx.notify();
    }

    /// 进入 / 退出多选态（M1）。进去时清空篮子，出去时也清 ——
    /// 半截选择不该跨过一次退出活着。
    pub(crate) fn upstream_set_sel_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        self.upstream.sel_mode = on;
        self.upstream.sel.clear();
        cx.notify();
    }

    pub(crate) fn upstream_toggle_sel(&mut self, name: String, cx: &mut Context<Self>) {
        if !self.upstream.sel.insert(name.clone()) {
            self.upstream.sel.remove(&name);
        }
        cx.notify();
    }

    /// 全选 / 全不选。全选只选**当前列表里真有的**那些源。
    pub(crate) fn upstream_toggle_all_sel(&mut self, cx: &mut Context<Self>) {
        let all: Vec<String> = self
            .upstream
            .overview
            .as_ref()
            .map(|o| o.sources.iter().map(|s| s.name.clone()).collect())
            .unwrap_or_default();
        if all.iter().all(|n| self.upstream.sel.contains(n)) {
            self.upstream.sel.clear();
        } else {
            self.upstream.sel = all.into_iter().collect();
        }
        cx.notify();
    }

    /// 死链详情（#31）的「删除」：对当前选中的源开同一个确认层。
    pub(crate) fn upstream_ask_delete(&mut self, cx: &mut Context<Self>) {
        if let Some(name) = self.upstream.sub.clone() {
            self.upstream_ask_delete_named(name, cx);
        }
    }

    /// A：行尾 ⋯ → 菜单 → 「删除这份订阅…」：先开确认层，不直接动手。
    pub(crate) fn upstream_ask_delete_named(&mut self, name: String, cx: &mut Context<Self>) {
        self.upstream.delete = Some(DeleteConfirm {
            names: vec![name],
            keep_mirror: true,
            busy: false,
            err: None,
        });
        cx.notify();
    }

    /// M1 的出口：把勾上的那几条一起交给确认层（顺序照订阅表）。
    pub(crate) fn upstream_ask_delete_selected(&mut self, cx: &mut Context<Self>) {
        let names: Vec<String> = self
            .upstream
            .overview
            .as_ref()
            .map(|o| {
                o.sources
                    .iter()
                    .filter(|s| self.upstream.sel.contains(&s.name))
                    .map(|s| s.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        if names.is_empty() {
            return;
        }
        self.upstream.delete = Some(DeleteConfirm {
            names,
            keep_mirror: true,
            busy: false,
            err: None,
        });
        cx.notify();
    }

    pub(crate) fn upstream_toggle_keep_mirror(&mut self, cx: &mut Context<Self>) {
        if let Some(conf) = self.upstream.delete.as_mut() {
            conf.keep_mirror = !conf.keep_mirror;
        }
        cx.notify();
    }

    pub(crate) fn upstream_cancel_delete(&mut self, cx: &mut Context<Self>) {
        self.upstream.delete = None;
        cx.notify();
    }

    /// 执行删除：**逐条 purge**（失败该条记进结果、不回滚已删的）→
    /// **一次** `write_sources` 整份替换 → **逐条**摘脚标（写 `nous.json`）。
    /// 批量不造假事务：每一项各自成败，最后一张账单说清楚。
    pub(crate) fn upstream_do_delete(&mut self, cx: &mut Context<Self>) {
        let Some(conf) = self.upstream.delete.as_ref() else { return };
        if conf.busy {
            return;
        }
        let names = conf.names.clone();
        let keep_mirror = conf.keep_mirror;
        let Some(sources) = self.upstream.sources.clone() else {
            if let Some(conf) = self.upstream.delete.as_mut() {
                conf.err = Some(String::from("订阅表还没读到 —— 不敢写回半张表。"));
            }
            cx.notify();
            return;
        };
        let drop: HashSet<String> = names.iter().cloned().collect();
        let remaining = remaining_sources(&sources, &drop);
        let skills = self
            .resources
            .skills
            .as_ref()
            .map(|s| s.skills.clone())
            .unwrap_or_default();
        // 技能清单还没拉到（还在加载）就退到 `states` 的同一份口径 —— 确认层里点名的
        // 那几条脚标不能因为一次慢请求就漏摘。
        let mut targets = feet_to_strip(&skills, &drop);
        if targets.is_empty()
            && let Some(states) = self.upstream.states.as_ref()
        {
            targets.extend(
                states
                    .iter()
                    .filter(|s| drop.contains(&s.source))
                    .map(|s| s.name.clone()),
            );
            targets.sort();
            targets.dedup();
        }
        let Some(client) = self.up_client() else {
            if let Some(conf) = self.upstream.delete.as_mut() {
                conf.err = Some(String::from("还没连上引擎"));
            }
            cx.notify();
            return;
        };
        let engine = self.engine.clone();
        if let Some(conf) = self.upstream.delete.as_mut() {
            conf.busy = true;
            conf.err = None;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let mut failures: Vec<String> = Vec::new();
            // ① 镜像：勾了才删；不是删订阅的前提（失败留着镜子也不回滚订阅表）。
            if keep_mirror {
                for name in &names {
                    let c = client.clone();
                    let n = name.clone();
                    match handle.spawn(async move { c.purge(&n).await }).await {
                        Ok(Ok(_)) => {}
                        Ok(Err(e)) => failures.push(format!("{name} 镜像：{e}")),
                        Err(e) => failures.push(format!("{name} 镜像任务挂了：{e}")),
                    }
                }
            }
            // ② 订阅表：整份替换。挂了就**不**摘脚标 —— 表没变，脚标还要能接回。
            let c = client.clone();
            let next = remaining.clone();
            let written = handle.spawn(async move { c.write_sources(&next).await }).await;
            let write_ok = match written {
                Ok(Ok(_)) => true,
                Ok(Err(e)) => {
                    failures.push(format!("订阅表：{e}"));
                    false
                }
                Err(e) => {
                    failures.push(format!("订阅表任务挂了：{e}"));
                    false
                }
            };
            // ③ 脚标：逐条读 `nous.json`、去掉 `upstream`、带 base 写回（没这个键就跳过）。
            let mut stripped = 0usize;
            match engine {
                Some(engine) if write_ok => for name in &targets {
                    let e = engine.clone();
                    let n = name.clone();
                    let read = handle
                        .spawn(async move { e.resource_file_read("skills", &n, "nous.json").await })
                        .await;
                    let (text, base) = match read {
                        Ok(Ok(f)) => (f.text, f.etag),
                        Ok(Err(e)) => {
                            failures.push(format!("{name} 脚标读不到：{e}"));
                            continue;
                        }
                        Err(e) => {
                            failures.push(format!("{name} 脚标任务挂了：{e}"));
                            continue;
                        }
                    };
                    let Some(next_text) = strip_upstream(&text) else {
                        continue;
                    };
                    let e = engine.clone();
                    let n = name.clone();
                    let save = handle
                        .spawn(async move {
                            let file = nous_engine::resource::SaveFile {
                                name: &n,
                                path: "nous.json",
                                text: &next_text,
                                base: Some(&base),
                            };
                            e.resource_save("skills", &file).await
                        })
                        .await;
                    match save {
                        Ok(Ok(_)) => stripped += 1,
                        Ok(Err(e)) => failures.push(format!("{name} 脚标写回失败：{e}")),
                        Err(e) => failures.push(format!("{name} 脚标任务挂了：{e}")),
                    }
                },
                None if write_ok && !targets.is_empty() => {
                    failures.push(String::from("技能脚标：引擎客户端不在，一条都没摘"));
                }
                _ => {}
            }
            let _ = this.update(cx, |this, cx| {
                this.upstream.delete = None;
                if write_ok {
                    this.upstream.sources = Some(remaining);
                    this.upstream.overview = None;
                    this.upstream.sel.clear();
                    this.upstream.sel_mode = false;
                    this.upstream.node = None;
                    this.upstream.tree = None;
                    this.upstream.text = None;
                    this.upstream_load(cx);
                    this.upstream_refresh_states(cx);
                }
                let done = format!("删了 {} 份订阅，摘了 {stripped} 条脚标", names.len());
                if failures.is_empty() {
                    this.notify(done, NoticeKind::Info, cx);
                } else {
                    log::warn!("删订阅有没做完的部分：{failures:?}");
                    this.notify(
                        format!("{done}；{} 项没成：{}", failures.len(), failures.join("；")),
                        NoticeKind::Error,
                        cx,
                    );
                }
                if !write_ok {
                    // 表没变：让确认层留着，可以再点一次（镜像已删的那几个 purge 是幂等的）。
                    this.upstream.delete = Some(DeleteConfirm {
                        names,
                        keep_mirror,
                        busy: false,
                        err: Some(failures.join("；")),
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A2：点「导入并追踪」先问一句。文件清单是当场问 `upstream/files` 拿的 ——
    /// 确认层里说的「会落几个文件」必须是真的，不能是猜的。
    pub(crate) fn upstream_ask_adopt(&mut self, cx: &mut Context<Self>) {
        let (Some(sub), Some(home)) = (self.upstream.sub.clone(), self.upstream.node.clone()) else {
            return;
        };
        let prefix = self
            .upstream
            .row()
            .and_then(|r| r.prefix.clone())
            .unwrap_or_default();
        let license = self
            .upstream
            .row()
            .and_then(|r| r.license.clone());
        let path = if prefix.is_empty() {
            home.clone()
        } else {
            format!("{prefix}/{home}")
        };
        let Some(client) = self.up_client() else { return };
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let files = {
                let c = client.clone();
                let sub = sub.clone();
                let path = path.clone();
                handle.spawn(async move { c.tree(&sub, &path).await }).await
            };
            let _ = this.update(cx, |this, cx| {
                // #38：tree 回包顺手带回导入历史（内核 #106），确认层多一行；
                // 老引擎没字段 = 空历史 = 那行不画。取不到 tree 时历史也拿不到，
                // 文件清单都是「没拿到照样能导」的口径，这里同样不猜。
                let history = match &files {
                    Ok(Ok(t)) => t.history.clone(),
                    _ => Vec::new(),
                };
                let list: Vec<String> = match &files {
                    Ok(Ok(t)) => t
                        .items
                        .iter()
                        .map(|i| {
                            i.path
                                .rsplit_once('/')
                                .map(|(_, name)| name.to_string())
                                .unwrap_or_else(|| i.path.clone())
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                this.upstream.adopt = Some(AdoptConfirm {
                    source: sub.clone(),
                    path: path.clone(),
                    name: home.rsplit('/').next().unwrap_or(&home).to_string(),
                    files: list,
                    license,
                    history,
                    neighbors: None,
                    batch: Vec::new(),
                    batch_running: false,
                    busy: false,
                    err: None,
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn upstream_cancel_adopt(&mut self, cx: &mut Context<Self>) {
        // #38：邻居段出现过 = 第一条已落仓（adopt 成功后才亮段）。「只导这条」/
        // 「一起导入」结束时得说一句，别让人以为没导成；列表也要重拉才看得见它。
        // 票面：批量跑完仍可用「只导这条」关闭 —— 邻居段的按钮走的就是这里。
        let Some(confirm) = self.upstream.adopt.take() else {
            cx.notify();
            return;
        };
        if confirm.neighbors.is_some() {
            let oked = confirm
                .batch
                .iter()
                .filter(|r| r.state == "ok" || r.state == "skip")
                .count();
            let failed = confirm.batch.iter().filter(|r| r.state == "fail").count();
            let text = if confirm.batch.is_empty() {
                format!("导入了 {} · 停在未发布", confirm.name)
            } else if failed == 0 {
                format!("导入了 {} + {oked} 个邻居 · 停在未发布", confirm.name)
            } else {
                format!("导入了 {} · 邻居 {failed} 个没成（确认层里看哪条）", confirm.name)
            };
            self.notify(text, NoticeKind::Info, cx);
            self.load_resources(true, cx);
            self.upstream_refresh_overview(cx);
            self.upstream_refresh_states(cx);
        }
        cx.notify();
    }

    /// 确认了就落盘：`upstream/adopt` 写 `upstream` 脚标，落在技能仓根，**停在未发布**。
    /// #38：回包里缺邻居（`present:false`）时确认层**不关** —— 第一条已落仓，
    /// 追加「引用的邻居」段 + 「一起导入（N）」；全在 / 老引擎没字段 → 照旧关层。
    pub(crate) fn upstream_do_adopt(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = self.upstream.adopt.as_mut() else { return };
        confirm.busy = true;
        let (source, path) = (confirm.source.clone(), confirm.path.clone());
        let Some(client) = self.up_client() else { return };
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = handle.spawn(async move { client.adopt(&source, &path, None).await }).await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(Ok(r)) => {
                        let foot = r.foot.unwrap_or_default();
                        // #38：只报缺的那些（在的不列）；没有缺的 / 老引擎没字段 →
                        // 一切照旧：关层 + 通知。
                        match missing_neighbors(&r.neighbors) {
                            Some(miss) => {
                                if let Some(c) = this.upstream.adopt.as_mut() {
                                    c.busy = false;
                                    c.err = None;
                                    c.neighbors = Some(miss);
                                    c.batch = Vec::new();
                                }
                                cx.notify();
                            }
                            None => {
                                this.upstream.adopt = None;
                                this.notify(
                                    if foot.is_empty() {
                                        format!("导入了 {}", r.name)
                                    } else {
                                        format!("导入了 {} · 脚标 {}", r.name, foot)
                                    },
                                    NoticeKind::Info,
                                    cx,
                                );
                                // 落地后停在未发布：技能页要重拉一次才看得见它。
                                this.load_resources(true, cx);
                                this.upstream_refresh_overview(cx);
                                this.upstream_refresh_states(cx);
                            }
                        }
                    }
                    Ok(Err(e)) => {
                        if let Some(c) = this.upstream.adopt.as_mut() {
                            c.busy = false;
                            c.err = Some(format!("{e}"));
                        }
                    }
                    Err(e) => {
                        if let Some(c) = this.upstream.adopt.as_mut() {
                            c.busy = false;
                            c.err = Some(format!("任务挂了：{e}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// #38：「一起导入（N）」：串行 adopt 缺的邻居（引擎没有批量端点，逐条走既有腿）。
    /// 每条各自成败（复用 B2 的口径）：失败只标那一条，不整段回滚。
    pub(crate) fn upstream_adopt_neighbors(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = self.upstream.adopt.as_mut() else { return };
        if confirm.batch_running {
            return;
        }
        let Some(miss) = confirm.neighbors.clone() else { return };
        if miss.is_empty() {
            return;
        }
        confirm.batch = miss
            .iter()
            .map(|n| BatchRow {
                home: n.skill.clone(),
                state: "wait",
                detail: String::from("等前面回来"),
            })
            .collect();
        confirm.batch_running = true;
        let source = confirm.source.clone();
        let Some(client) = self.up_client() else { return };
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            for (index, neighbor) in miss.iter().enumerate() {
                let _ = this.update(cx, |this, cx| {
                    if let Some(c) = this.upstream.adopt.as_mut()
                        && let Some(row) = c.batch.get_mut(index)
                    {
                        row.state = "now";
                        row.detail = String::from("adopt 中…");
                    }
                    cx.notify();
                });
                let path = neighbor.skill.clone();
                let res = {
                    let c = client.clone();
                    let sub = source.clone();
                    handle
                        .spawn(async move { c.adopt(&sub, &path, None).await })
                        .await
                };
                let _ = this.update(cx, |this, cx| {
                    if let Some(c) = this.upstream.adopt.as_mut() {
                        let outcome = match &res {
                            Ok(Ok(r)) => ("ok", format!("已导入 {} · 未发布", r.name)),
                            // 409 = 目标目录已经在了：是「跳过」，不是失败（B2 同款口径）。
                            Ok(Err(UpstreamError::Engine { status: 409, .. })) => {
                                ("skip", String::from("已经在了 · 没动它"))
                            }
                            Ok(Err(e)) => ("fail", format!("{e}")),
                            Err(e) => ("fail", format!("任务挂了：{e}")),
                        };
                        if let Some(row) = c.batch.get_mut(index) {
                            row.state = outcome.0;
                            row.detail = outcome.1;
                        }
                    }
                    cx.notify();
                });
            }
            let _ = this.update(cx, |this, cx| {
                if let Some(c) = this.upstream.adopt.as_mut() {
                    c.batch_running = false;
                }
                // 逐条结果就在确认层里（batch_line）；列表重拉让新技能进仓可见。
                this.load_resources(true, cx);
                this.upstream_refresh_overview(cx);
                this.upstream_refresh_states(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// F3 的「另存一份」：**copy 成一条新技能**（`<home>-upstream/`），原技能一个字节不动。
    ///
    /// 为什么不是同目录落 `SKILL.upstream.md`：文件面有白名单，多一个文件名要动内核；
    /// 而「一条技能一份正文」更干净 —— 两份正文并存在一个目录里，谁也说不清模型读哪份。
    pub(crate) fn upstream_save_alongside(&mut self, source: String, path: String, cx: &mut Context<Self>) {
        let Some(client) = self.up_client() else { return };
        let to = format!(
            "{}-upstream",
            path.rsplit('/').next().unwrap_or("skill")
        );
        self.upstream.busy = Some(format!("另存为 {to}…"));
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = {
                let c = client.clone();
                let (source, path, to) = (source.clone(), path.clone(), to.clone());
                handle.spawn(async move { c.copy(&source, &path, Some(&to)).await }).await
            };
            let _ = this.update(cx, |this, cx| {
                this.upstream.busy = None;
                match res {
                    Ok(Ok(r)) => {
                        this.notify(
                            format!("另存为 {}（原技能没动）", r.name),
                            NoticeKind::Info,
                            cx,
                        );
                        this.load_resources(true, cx);
                    }
                    Ok(Err(e)) => this.notify(format!("{e}"), NoticeKind::Error, cx),
                    Err(e) => this.notify(format!("任务挂了：{e}"), NoticeKind::Error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// B2：批量导入 = **串行 adopt**。引擎没有批量端点，所以一条一条来，
    /// 每条各自成败；失败只记那一条，其余照进（不做假事务）。
    pub(crate) fn upstream_run_batch(&mut self, cx: &mut Context<Self>) {
        let Some(sub) = self.upstream.sub.clone() else { return };
        let prefix = self
            .upstream
            .row()
            .and_then(|r| r.prefix.clone())
            .unwrap_or_default();
        let homes: Vec<String> = self.upstream.picked.clone();
        if homes.is_empty() {
            return;
        }
        let Some(client) = self.up_client() else { return };
        self.upstream.batch = Some(BatchReport {
            rows: homes
                .iter()
                .map(|h| BatchRow {
                    home: h.clone(),
                    state: "wait",
                    detail: String::from("等前面回来"),
                })
                .collect(),
            retryable: Vec::new(),
            running: true,
        });
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            for (index, home) in homes.iter().enumerate() {
                let path = if prefix.is_empty() {
                    home.clone()
                } else {
                    format!("{prefix}/{home}")
                };
                let _ = this.update(cx, |this, cx| {
                    if let Some(batch) = this.upstream.batch.as_mut()
                        && let Some(row) = batch.rows.get_mut(index)
                    {
                        row.state = "now";
                        row.detail = String::from("adopt 中…");
                    }
                    cx.notify();
                });
                let res = {
                    let c = client.clone();
                    let (sub, path) = (sub.clone(), path.clone());
                    handle
                        .spawn(async move { c.adopt(&sub, &path, None).await })
                        .await
                };
                let _ = this.update(cx, |this, cx| {
                    if let Some(batch) = this.upstream.batch.as_mut() {
                        let outcome = match &res {
                            Ok(Ok(_)) => ("ok", String::from("已导入 · 未发布")),
                            // 409 = 目标目录已经在了：是「跳过」，不是失败。
                            Ok(Err(UpstreamError::Engine { status: 409, .. })) => {
                                ("skip", String::from("已经在了 · 没动它"))
                            }
                            Ok(Err(e)) => ("fail", format!("{e}")),
                            Err(e) => ("fail", format!("任务挂了：{e}")),
                        };
                        if let Some(row) = batch.rows.get_mut(index) {
                            row.state = outcome.0;
                            row.detail = outcome.1;
                        }
                        if outcome.0 == "fail" {
                            batch.retryable.push(home.clone());
                        }
                    }
                    cx.notify();
                });
            }
            let _ = this.update(cx, |this, cx| {
                if let Some(batch) = this.upstream.batch.as_mut() {
                    batch.running = false;
                }
                this.load_resources(true, cx);
                this.upstream_refresh_overview(cx);
                this.upstream_refresh_states(cx);
                cx.notify();
            });
        })
        .detach();
    }


    pub(crate) fn upstream_toggle_pick(&mut self, home: String, cx: &mut Context<Self>) {
        if let Some(pos) = self.upstream.picked.iter().position(|h| *h == home) {
            self.upstream.picked.remove(pos);
        } else {
            self.upstream.picked.push(home);
        }
        cx.notify();
    }

    /// 治理里选中一条：问一次逐文件三态（`upstream/files`）。
    pub(crate) fn upstream_pick_inbox(&mut self, source: String, path: String, cx: &mut Context<Self>) {
        self.upstream.inbox = Some(format!("{source}/{path}"));
        self.upstream.compared = None;
        let Some(client) = self.up_client() else { return };
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = handle.spawn(async move { client.files(&source, &path).await }).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(Ok(Compared { files, .. })) = res {
                    this.upstream.compared = Some(files);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// E2：添加订阅的「先看货」—— 不订阅、不写仓、不留盘。
    ///
    /// 顺带把「名字」从地址里取出来填进框里：名字是订阅的主键（`sources.json` 里那一列），
    /// 人不该为了填它先被内核骂一次「名字不合法」。
    pub(crate) fn upstream_preview_add(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.upstream.add.as_ref() else { return };
        let url = form.url.read(cx).value().trim().to_string();
        let branch = form.branch.read(cx).value().trim().to_string();
        let prefix = form.prefix.read(cx).value().trim().to_string();
        if url.is_empty() {
            if let Some(form) = self.upstream.add.as_mut() {
                form.err = Some("先填仓库地址".into());
            }
            cx.notify();
            return;
        }
        let taken: Vec<String> = self
            .upstream
            .sources
            .as_ref()
            .map(|v| v.iter().map(|s| s.name.clone()).collect())
            .unwrap_or_default();
        let Some(client) = self.up_client() else { return };
        if let Some(form) = self.upstream.add.as_mut() {
            form.busy = true;
            form.err = None;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = {
                let c = client.clone();
                let url = url.clone();
                let branch2 = branch.clone();
                let prefix2 = prefix.clone();
                handle
                    .spawn(async move {
                        c.preview(
                            &url,
                            (!branch2.is_empty()).then_some(branch2.as_str()),
                            (!prefix2.is_empty()).then_some(prefix2.as_str()),
                        )
                        .await
                    })
                    .await
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let mut fill: Option<String> = None;
                if let Some(form) = this.upstream.add.as_mut() {
                    form.busy = false;
                    match res {
                        Ok(Ok(p)) => {
                            // 名字空着才填 —— 已经填了的（哪怕是手写的）不覆盖。
                            let cur = form.name.read(cx).value().trim().to_string();
                            if cur.is_empty() {
                                fill = Some(derive_name(&form.url.read(cx).value(), &taken));
                            }
                            form.preview = Some(p);
                            // #30：看货区那颗 40 头像 —— 订之前就认出这是谁的仓。
                            if let Some(owner) = owner_of(&url) {
                                this.upstream_ensure_avatar(owner, cx);
                            }
                        }
                        Ok(Err(e)) => form.err = Some(format!("{e}")),
                        Err(e) => form.err = Some(format!("任务挂了：{e}")),
                    }
                }
                if let (Some(name), Some(form)) = (fill, this.upstream.add.as_ref()) {
                    form.name.update(cx, |input, cx| input.set_value(name, window, cx));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// E2 的第二半：看完货才写 `sources.json`。**整份替换** —— 所以带上已有的那些。
    pub(crate) fn upstream_do_add(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.upstream.add.as_ref() else { return };
        let url = form.url.read(cx).value().trim().to_string();
        let name = form.name.read(cx).value().trim().to_string();
        let branch = form.branch.read(cx).value().trim().to_string();
        let prefix = form.prefix.read(cx).value().trim().to_string();
        if url.is_empty() {
            if let Some(form) = self.upstream.add.as_mut() {
                form.err = Some("先填仓库地址".into());
            }
            cx.notify();
            return;
        }
        if let Some(why) = name_problem(&name) {
            if let Some(form) = self.upstream.add.as_mut() {
                form.err = Some(why);
            }
            cx.notify();
            return;
        }
        if self.upstream.add.as_ref().is_some_and(|f| f.preview.is_none()) {
            if let Some(form) = self.upstream.add.as_mut() {
                form.err = Some("先点「先看货」——确认条数、名字对不对，再订".into());
            }
            cx.notify();
            return;
        }
        if self
            .upstream
            .sources
            .as_ref()
            .is_some_and(|v| v.iter().any(|s| s.name == name))
        {
            if let Some(form) = self.upstream.add.as_mut() {
                form.err = Some(format!("已经有叫「{name}」的源了 —— 换个名字"));
            }
            cx.notify();
            return;
        }
        let mut all: Vec<Source> = self.upstream.sources.clone().unwrap_or_default();
        let credential = form.credential.clone();
        let source = Source::new(
            name.clone(),
            url,
            (!branch.is_empty()).then_some(branch.as_str()),
            (!prefix.is_empty()).then_some(prefix.as_str()),
        )
        .with_credential(credential.as_deref());
        all.push(source);
        let Some(client) = self.up_client() else { return };
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = handle.spawn(async move { client.write_sources(&all).await }).await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(Ok(_)) => {
                        this.upstream.add = None;
                        this.upstream.sub = Some(name.clone());
                        this.notify(format!("订上了 {name} —— 还没拉镜像"), NoticeKind::Info, cx);
                        this.upstream_load(cx);
                    }
                    Ok(Err(e)) => {
                        if let Some(form) = this.upstream.add.as_mut() {
                            form.err = Some(format!("{e}"));
                        }
                    }
                    Err(e) => {
                        if let Some(form) = this.upstream.add.as_mut() {
                            form.err = Some(format!("任务挂了：{e}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// #39：空态推荐块的一键订阅 —— **既有 write_sources 腿 + 默认配置**，不造新调用、
    /// 不开浮层、不看货（推荐源是我们自己选的，条数/体积不用先问）。整份替换，带上已有的那些；
    /// 成功后行内变 ✓，重新拉列表 —— 列表非空了，推荐块自然消失。
    pub(crate) fn upstream_subscribe_recommended(&mut self, idx: usize, cx: &mut Context<Self>) {
        if matches!(self.upstream.rec.get(idx), Some(RecRow::Busy)) {
            return;
        }
        let taken: Vec<String> = self
            .upstream
            .sources
            .as_ref()
            .map(|v| v.iter().map(|s| s.name.clone()).collect())
            .unwrap_or_default();
        let Some(source) = recommended_source(idx, &taken) else { return };
        let name = source.name.clone();
        // 同一名字已在表里：不允许写第二次（write_sources 是替换写，重复名内核也不收）。
        if self
            .upstream
            .sources
            .as_ref()
            .is_some_and(|v| v.iter().any(|s| s.name == name))
        {
            if let Some(row) = self.upstream.rec.get_mut(idx) {
                *row = RecRow::Failed(format!("已经有叫「{name}」的源了"));
            }
            cx.notify();
            return;
        }
        let mut all: Vec<Source> = self.upstream.sources.clone().unwrap_or_default();
        all.push(source);
        let Some(client) = self.up_client() else { return };
        if let Some(row) = self.upstream.rec.get_mut(idx) {
            *row = RecRow::Busy;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = handle.spawn(async move { client.write_sources(&all).await }).await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(Ok(_)) => {
                        if let Some(row) = this.upstream.rec.get_mut(idx) {
                            *row = RecRow::Done;
                        }
                        this.upstream.sub = Some(name.clone());
                        this.notify(format!("订上了 {name} —— 还没拉镜像"), NoticeKind::Info, cx);
                        this.upstream_load(cx);
                    }
                    Ok(Err(e)) => {
                        if let Some(row) = this.upstream.rec.get_mut(idx) {
                            *row = RecRow::Failed(format!("{e}"));
                        }
                    }
                    Err(e) => {
                        if let Some(row) = this.upstream.rec.get_mut(idx) {
                            *row = RecRow::Failed(format!("任务挂了：{e}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ── 导入 / 导出（F1 / F2）：一段文本同步全部订阅（含 pin 版本）──

    /// F1：导出 = 把当前订阅表变成一段可复制的文本（格式就是 sources.json）。
    /// 直接写进剪贴板（菜单点击是真实输入事件，Wayland 上拿得到 serial），
    /// 同时开一个只读文本框让人看见、也能再点「复制」。
    pub(crate) fn upstream_open_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sources = self.upstream.sources.clone().unwrap_or_default();
        let text = export_text(&sources);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
        let boxed = cx.new(|cx| TextareaState::new(window, cx));
        boxed.update(cx, |state, cx| state.set_value(&text, window, cx));
        self.upstream.export = Some(ExportView { text, boxed });
        cx.notify();
    }

    pub(crate) fn upstream_close_export(&mut self, cx: &mut Context<Self>) {
        self.upstream.export = None;
        cx.notify();
    }

    pub(crate) fn upstream_copy_export(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.upstream.export.as_ref() else { return };
        let text = view.text.clone();
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.notify("已复制到剪贴板", NoticeKind::Info, cx);
        cx.notify();
    }

    /// F2：导入 = 粘贴 → 解析 → 预览 → 确认。开一个空的多行粘贴框。
    pub(crate) fn upstream_open_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.upstream.import.is_some() {
            return;
        }
        let text = cx.new(|cx| TextareaState::new(window, cx));
        self.upstream.import = Some(ImportView {
            text,
            plan: None,
            err: None,
            busy: false,
            confirming: false,
        });
        cx.notify();
    }

    pub(crate) fn upstream_close_import(&mut self, cx: &mut Context<Self>) {
        self.upstream.import = None;
        cx.notify();
    }

    /// 解析粘贴的文本：成功出预览（不写盘），失败说清哪一条 / 哪一行。
    pub(crate) fn upstream_parse_import(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.upstream.import.as_ref() else { return };
        let text = view.text.read(cx).value().to_string();
        let existing = self.upstream.sources.clone().unwrap_or_default();
        match parse_import(&text) {
            Ok(list) => {
                let plan = plan_import(&existing, list);
                if let Some(v) = self.upstream.import.as_mut() {
                    v.plan = Some(plan);
                    v.err = None;
                }
            }
            Err(e) => {
                if let Some(v) = self.upstream.import.as_mut() {
                    v.err = Some(e);
                    v.plan = None;
                }
            }
        }
        cx.notify();
    }

    /// 预览后点「导入」：先多走一步确认（整份 write_sources 是替换写，不可逆）。
    pub(crate) fn upstream_ask_import(&mut self, cx: &mut Context<Self>) {
        if let Some(v) = self.upstream.import.as_mut()
            && v.plan.as_ref().is_some_and(|p| p.add > 0)
        {
            v.confirming = true;
            cx.notify();
        }
    }

    pub(crate) fn upstream_cancel_import_confirm(&mut self, cx: &mut Context<Self>) {
        if let Some(v) = self.upstream.import.as_mut() {
            v.confirming = false;
        }
        cx.notify();
    }

    /// 确认导入：读当前 sources（这期间可能有人改过）→ 合并去重 → 一次整份写回。
    pub(crate) fn upstream_do_import(&mut self, cx: &mut Context<Self>) {
        let Some(plan) = self.upstream.import.as_ref().and_then(|v| v.plan.clone()) else {
            return;
        };
        if plan.add == 0 {
            return;
        }
        let Some(client) = self.up_client() else { return };
        if let Some(v) = self.upstream.import.as_mut() {
            v.busy = true;
            v.err = None;
            v.confirming = false;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            // 读当前表（拿最新基线，免得拿过期快照把别人刚加的整份覆盖掉）。
            let current = {
                let c = client.clone();
                handle.spawn(async move { c.sources().await }).await
            };
            let current = match current {
                Ok(Ok(s)) => s.sources,
                Ok(Err(e)) => {
                    let _ = this.update(cx, |this, cx| this.import_fail(format!("{e}"), cx));
                    return;
                }
                Err(e) => {
                    let _ = this.update(cx, |this, cx| this.import_fail(format!("任务挂了：{e}"), cx));
                    return;
                }
            };
            let before = current.len();
            let all = merge_sources(&current, &plan);
            let added = all.len() - before;
            if added == 0 {
                let _ = this.update(cx, |this, cx| {
                    this.upstream.import = None;
                    this.notify("没有可导入的源（名字都已被占用）", NoticeKind::Info, cx);
                    cx.notify();
                });
                return;
            }
            let res = {
                let c = client.clone();
                handle.spawn(async move { c.write_sources(&all).await }).await
            };
            let _ = this.update(cx, |this, cx| match res {
                Ok(Ok(_)) => {
                    this.upstream.import = None;
                    let skipped = plan.skip;
                    this.notify(
                        if skipped > 0 {
                            format!("导入了 {added} 个订阅 · 跳过 {skipped} 个 —— 还没拉镜像")
                        } else {
                            format!("导入了 {added} 个订阅 —— 还没拉镜像")
                        },
                        NoticeKind::Info,
                        cx,
                    );
                    // 不自动拉镜像：新源是「没镜像」状态，主按钮仍是「拉镜像」。
                    this.upstream_load(cx);
                }
                Ok(Err(e)) => this.import_fail(format!("{e}"), cx),
                Err(e) => this.import_fail(format!("任务挂了：{e}"), cx),
            });
        })
        .detach();
    }

    fn import_fail(&mut self, msg: String, cx: &mut Context<Self>) {
        if let Some(v) = self.upstream.import.as_mut() {
            v.busy = false;
            v.err = Some(msg);
        }
        cx.notify();
    }
}

// ── 渲染 ────────────────────────────────────────────────────────────────

fn crumb(label: &str, id: &'static str, cx: &mut Context<Desktop>, back: bool) -> AnyElement {
    let mut el = div()
        .id(ElementId::Name(format!("up-crumb-{id}").into()))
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
        .hover(|h| h.bg(rgb(t().p.hover)));
    if back {
        el = el.child(Icon::new(IconName::ChevronLeft).size(t().d(12.)));
    }
    el.child(label.to_string())
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.upstream_close(cx);
        }))
        .into_any_element()
}

fn ghost(id: &'static str, label: &str, cx: &mut Context<Desktop>, act: impl Fn(&mut Desktop, &mut Context<Desktop>) + 'static) -> AnyElement {
    div()
        .id(ElementId::Name(format!("up-{id}").into()))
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
        .hover(|h| h.bg(rgb(t().p.hover)))
        .child(label.to_string())
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| act(this, cx)))
        .into_any_element()
}

fn pri(id: &'static str, label: &str, cx: &mut Context<Desktop>, act: impl Fn(&mut Desktop, &mut Context<Desktop>) + 'static) -> AnyElement {
    div()
        .id(ElementId::Name(format!("up-{id}").into()))
        .flex()
        .items_center()
        .justify_center()
        .h(t().d(28.))
        .px(t().d(12.))
        .rounded(t().r(7.))
        .bg(rgb(t().p.accent))
        .text_size(t().fs(11.5))
        .text_color(rgb(t().p.on_accent))
        .hover(|h| h.bg(rgb(t().p.accent_hover)))
        .child(label.to_string())
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| act(this, cx)))
        .into_any_element()
}

/// 灰掉的主按钮：**不挂点击**（照「灰掉 = 不挂点击」那条规矩），形状和 `pri` 一样。
fn pri_off(id: &'static str, label: &str) -> AnyElement {
    div()
        .id(ElementId::Name(format!("up-{id}").into()))
        .flex()
        .items_center()
        .justify_center()
        .h(t().d(28.))
        .px(t().d(12.))
        .rounded(t().r(7.))
        .bg(rgb(t().p.hover))
        .text_size(t().fs(11.5))
        .text_color(rgb(t().p.faint))
        .child(label.to_string())
        .into_any_element()
}

/// 危险动作的幽灵按钮（红字红框）：确认层的「删除这份订阅」用。
fn danger_ghost(
    id: &'static str,
    label: &str,
    cx: &mut Context<Desktop>,
    act: impl Fn(&mut Desktop, &mut Context<Desktop>) + 'static,
) -> AnyElement {
    div()
        .id(ElementId::Name(format!("up-{id}").into()))
        .flex()
        .items_center()
        .justify_center()
        .h(t().d(28.))
        .px(t().d(10.))
        .rounded(t().r(7.))
        .border(t().d(1.))
        .border_color(rgb(t().p.danger))
        .text_size(t().fs(11.5))
        .text_color(rgb(t().p.danger_fg))
        .hover(|h| h.bg(rgb(t().p.danger_soft)))
        .child(label.to_string())
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| act(this, cx)))
        .into_any_element()
}

fn note(text: &str) -> AnyElement {
    div()
        .px(t().d(10.))
        .py(t().d(8.))
        .rounded(t().r(6.))
        .bg(rgb(t().p.hover))
        .text_size(t().fs(11.))
        .line_height(t().d(17.))
        .text_color(rgb(t().p.muted))
        .child(text.to_string())
        .into_any_element()
}

fn code_block(text: &str) -> AnyElement {
    div()
        .p(t().d(10.))
        .rounded(t().r(7.))
        .bg(rgb(t().p.code_bg))
        .border(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .text_size(t().fs(11.))
        .line_height(t().d(17.))
        .font_family("JetBrainsMono")
        .text_color(rgb(t().p.text_2))
        .child(text.to_string())
        .into_any_element()
}

fn kv(k: &str, v: &str) -> AnyElement {
    div()
        .flex()
        .gap(t().d(12.))
        .text_size(t().fs(12.))
        .child(
            div()
                .w(t().d(56.))
                .flex_none()
                .text_color(rgb(muted()))
                .child(k.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .text_color(rgb(text_color()))
                .child(v.to_string()),
        )
        .into_any_element()
}

/// #35：确认层的协议一行。有协议 → kv（值 mono）+ 尾注「声明已随包拷入」；
/// 无协议 → 同 warnbox 文案色的黄字一行，不整框。字段没有时根本不会到这（不猜）。
fn license_row(line: &LicenseLine) -> AnyElement {
    match line {
        LicenseLine::Known(kind) => license_kv(kind.clone()),
        LicenseLine::Custom => license_kv(String::from("有协议声明（非标准）")),
        LicenseLine::Warn => div()
            .text_size(t().fs(11.5))
            .text_color(rgb(t().p.warn))
            .child(String::from("上游无 LICENSE · 再分发前自行确认"))
            .into_any_element(),
    }
}

/// 协议 kv：键同 `kv`，值走 mono（和文件清单一个字体），后面跟淡色尾注。
fn license_kv(value: String) -> AnyElement {
    div()
        .flex()
        .gap(t().d(12.))
        .text_size(t().fs(12.))
        .child(
            div()
                .w(t().d(56.))
                .flex_none()
                .text_color(rgb(muted()))
                .child(String::from("协议")),
        )
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .flex()
                .items_center()
                .gap(t().d(8.))
                .child(
                    div()
                        .font_family("JetBrainsMono")
                        .text_size(t().fs(11.))
                        .text_color(rgb(text_color()))
                        .child(value),
                )
                .child(
                    div()
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.faint))
                        .child(String::from("声明已随包拷入（LICENSE.upstream）")),
                ),
        )
        .into_any_element()
}

/// 订阅列头的 `⋯`：导出 / 导入全部订阅（同一段文本的两个方向）。
/// Esc / 点外面 / 翻边都交给 gpui-kit 的 DropdownMenu，本文件不另造浮层。
fn source_more_btn(cx: &mut Context<Desktop>) -> AnyElement {
    let this = cx.entity().downgrade();
    Button::new("up-src-more")
        .ghost()
        .small()
        .compact()
        .icon(Icon::new(IconName::Ellipsis).size(t().d(15.)))
        .tooltip("订阅的更多动作")
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _window, _cx| {
            let to_export = this.clone();
            let to_import = this.clone();
            menu.min_w(t().d(158.))
                .item(PopupMenuItem::new("导出订阅").on_click(
                    move |_: &ClickEvent, window, cx: &mut App| {
                        let _ = to_export
                            .update(cx, |this, cx| this.upstream_open_export(window, cx));
                    },
                ))
                .item(PopupMenuItem::new("导入订阅").on_click(
                    move |_: &ClickEvent, window, cx: &mut App| {
                        let _ = to_import
                            .update(cx, |this, cx| this.upstream_open_import(window, cx));
                    },
                ))
        })
        .into_any_element()
}

/// 左栏行尾那一格。死链的文案压过「有新版 / 漂移 / 没镜像 / N 条」—— 常驻红标，
/// 不是一闪而过的 toast（Desk#31）。镜像还在只说「远端失联」：死的是远端更新，
/// 本地库存和导入不受影响。
/// #34：有版本字段（cur/cur_sha）时优先显示 `v2.3.0 ↑1`（落后黄 / 最新灰 / 无tag 灰）
/// —— 那比「有新版」多一层「钉在哪」的信息。死链仍压过一切。
fn source_tail(row: &UpstreamStatus) -> String {
    if row.dead {
        return if row.mirror == "ready" { "远端失联" } else { "上游失联" }.to_string();
    }
    if let Some((text, _)) = row_tail_version(row) {
        return text;
    }
    if row.mirror != "ready" {
        "没镜像".to_string()
    } else if row.newer {
        "有新版".to_string()
    } else if row.drift {
        "漂移".to_string()
    } else if row.entries > 0 {
        format!("{} 条", row.entries)
    } else {
        String::new()
    }
}

/// 行尾颜色：死链一律用 `danger_fg`（同技能 chip 那套文字红）。镜像还在只把**文案**
/// 降一档（「远端失联」），颜色不跟着变浅 —— 常驻红标就是常驻，别让人以为没红。
/// #34：版本行尾两档 —— 落后用 `warn`（黄），最新 / 无tag 用 faint（灰）；
/// 没版本字段时照旧（选中 accent / 灰）。
fn source_tail_color(row: &UpstreamStatus, on: bool) -> u32 {
    if row.dead {
        t().p.danger_fg
    } else if let Some((_, kind)) = row_tail_version(row) {
        match kind {
            TailVer::Behind => t().p.warn,
            TailVer::Current | TailVer::NoTag => t().p.faint,
        }
    } else if on {
        t().p.accent_fg
    } else {
        t().p.faint
    }
}

/// 悬停 / 常驻红标那一句：`dead_reason` 是内核的封闭枚举，翻译成人话；不认识的按「失联」告，
/// 不猜具体原因。镜像还在时补一句「本地还能用什么」。
fn dead_copy(reason: Option<&str>, mirror_ready: bool) -> (String, String) {
    let why = match reason {
        Some("repo-gone") => "仓库没了或改私有",
        Some("auth-failed") => "这个仓要凭证",
        Some("unreachable") => "连不上远端（连续 3 次才判死）",
        Some("moved") => "仓库搬走了，或变成了空仓",
        Some(_) => "上游失联（内核给了个新原因）",
        None => "上游失联",
    };
    let what = if mirror_ready {
        "本地镜像还能用：候选列表和导入照常；红的只是「远端更新」。"
    } else {
        "镜像也没了：换一个地址，或直接删掉这份订阅。"
    };
    (why.to_string(), what.to_string())
}

/// 订阅行的菜单（A 的 ⋯ 和 B 的右键**共用这一份**）：
/// 拉镜像 / 检查更新 / ─── / 删除这份订阅…（红）。
///
/// 动作只点名那一个源 —— 菜单可以对非当前选中的行开，不该顺手动别人。
fn source_row_menu(menu: PopupMenu, name: String, this: gpui::WeakEntity<Desktop>) -> PopupMenu {
    let (to_refresh, to_check, to_delete) = (this.clone(), this.clone(), this);
    let (n_refresh, n_check, n_delete) = (name.clone(), name.clone(), name);
    menu.min_w(t().d(186.))
        .item(PopupMenuItem::new("拉镜像").on_click(
            move |_: &ClickEvent, _window, cx: &mut App| {
                let _ = to_refresh.update(cx, |this, cx| {
                    this.upstream_op_named(n_refresh.clone(), "refresh", cx)
                });
            },
        ))
        .item(PopupMenuItem::new("检查更新").on_click(
            move |_: &ClickEvent, _window, cx: &mut App| {
                let _ = to_check.update(cx, |this, cx| {
                    this.upstream_check_named(n_check.clone(), cx)
                });
            },
        ))
        .separator()
        .item(
            PopupMenuItem::element(move |_window, _cx| {
                div()
                    .text_size(t().fs(11.5))
                    .text_color(rgb(t().p.danger_fg))
                    .child("删除这份订阅…")
            })
            .on_click(move |_: &ClickEvent, _window, cx: &mut App| {
                let _ = to_delete
                    .update(cx, |this, cx| this.upstream_ask_delete_named(n_delete.clone(), cx));
            }),
        )
}

// ── #34：版本管理四块 UI 的纯逻辑（好测，不碰 gpui、不碰 HTTP）────────────

/// 胶囊文案（形式②：详情头一颗 `v2.3.0 ↓`）。`behind` = 落后（黄点 ↑N）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Capsule {
    pub(crate) text: String,
    pub(crate) behind: bool,
}

/// 概览行 → 胶囊文案。`None` = 老内核没版本字段，胶囊不显示（一切照旧）。
/// 无 tag 仓退化成 commit 短哈希（前 7 位）；`tag_orphan` 降级「上游已移除」。
pub(crate) fn capsule_copy(row: &UpstreamStatus) -> Option<Capsule> {
    if row.tag_orphan {
        // 门面还在但上游删了：降级显示，锚（cur_sha）没丢。
        return row.cur.clone().map(|cur| Capsule {
            text: format!("{cur}（上游已移除）"),
            behind: false,
        });
    }
    match (&row.cur, &row.cur_sha) {
        (Some(cur), _) => Some(Capsule {
            text: cur.clone(),
            behind: row.behind > 0,
        }),
        // 无 tag 仓：cur 没有、只有 cur_sha → commit 短哈希。
        (None, Some(sha)) => Some(Capsule {
            text: sha.chars().take(7).collect(),
            behind: false,
        }),
        // 老内核两个键都没有：不画。
        (None, None) => None,
    }
}

/// 左列行尾版本的档位（决定颜色：落后黄 / 最新灰 / 无tag 灰）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TailVer {
    Behind,
    Current,
    NoTag,
}

/// 概览行 → 左列行尾 `v2.3.0 ↑1`。`None` = 没有版本字段（行尾照旧显示那套旧文案）。
/// 无 tag 仓 = 灰「无tag」；`tag_orphan` = 黄（门面失效了得让人看见，`↯`）。
/// 未钉 tag（cur=null 但镜像有 HEAD）且上游有 latest → 灰显示那个 tag（Current 档），
/// 别把「没钉」误报成「上游没有 tag」。
pub(crate) fn row_tail_version(row: &UpstreamStatus) -> Option<(String, TailVer)> {
    if row.tag_orphan {
        return row.cur.clone().map(|cur| (format!("{cur} ↯"), TailVer::Behind));
    }
    match (&row.cur, &row.cur_sha) {
        (Some(cur), _) => Some((
            if row.behind > 0 {
                format!("{cur} ↑{}", row.behind)
            } else {
                cur.clone()
            },
            if row.behind > 0 { TailVer::Behind } else { TailVer::Current },
        )),
        // 未钉 tag：镜像有 HEAD（cur_sha）但门面还没钉。上游有 latest 就灰显示它，
        // 别误导成「无tag」；latest 也空才是真·无 tag 仓。
        (None, Some(_)) => match &row.latest {
            Some(l) => Some((l.clone(), TailVer::Current)),
            None => Some((String::from("无tag"), TailVer::NoTag)),
        },
        (None, None) => None,
    }
}

/// 左列头部角标 = 有新版的源数（behind>0 且有门面/锚）。死链不算 ——
/// 远端都问不着了，`behind` 是假情报。
pub(crate) fn badge_count(rows: &[UpstreamStatus]) -> usize {
    rows.iter()
        .filter(|r| !r.dead && r.behind > 0 && (r.cur.is_some() || r.cur_sha.is_some()))
        .count()
}

/// 胶囊按钮（形式②）：`v2.3.0 ↓`，落后时带黄点。点开版本选择器弹层
/// （要 `window` 建 InputState，所以在 listener 里调 `upstream_open_picker`）。
/// 胶囊是普通 div（有 hover / on_click），不是 gpui-kit Button —— 它的形状是
/// 「标签」不是「按钮」，demo 里也是胶囊。
fn version_capsule_btn(cap: Capsule, cx: &mut Context<Desktop>) -> AnyElement {
    div()
        .id("up-version-capsule")
        .flex()
        .items_center()
        .gap(t().d(4.))
        .flex_none()
        .px(t().d(7.))
        .h(t().d(18.))
        .rounded(t().r(9.))
        .border(t().d(1.))
        .border_color(rgb(if cap.behind { t().p.warn } else { t().p.line }))
        .bg(rgb(if cap.behind { t().p.warn_soft } else { t().p.panel }))
        .text_size(t().fs(10.5))
        .text_color(rgb(if cap.behind { t().p.warn } else { t().p.text_2 }))
        .font_family("JetBrainsMono")
        .hover(|el| el.border_color(rgb(t().p.line_strong)))
        .child(cap.text)
        .when(cap.behind, |el| {
            el.child(
                div()
                    .w(t().d(5.))
                    .h(t().d(5.))
                    .rounded(t().r(2.5))
                    .bg(rgb(t().p.warn))
                    .flex_none(),
            )
        })
        .child(
            div()
                .text_size(t().fs(8.))
                .text_color(rgb(t().p.faint))
                .child("▾"),
        )
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.upstream_open_picker(window, cx);
        }))
        .into_any_element()
}

/// 「跳过此版」的本地表：`~/.config/nousdesk/upstream-skip.json`。
/// **不进内核**（票面：Desk 本地状态）—— 源名 → `{version, at}`。
/// 任何失败都静默兑底（读不到 = 空表，写不进 = 提示但不阻塞）。
pub(crate) struct SkipFile {
    pub(crate) path: std::path::PathBuf,
}

impl SkipFile {
    pub(crate) fn load(&self) -> serde_json::Map<String, serde_json::Value> {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return serde_json::Map::new();
        };
        serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    }

    pub(crate) fn save(&self, table: &serde_json::Map<String, serde_json::Value>) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&self.path, serde_json::to_string_pretty(table).unwrap_or_else(|_| "{}".into()))
    }
}

/// 跳过表在哪儿：`~/.config/nousdesk/upstream-skip.json`（跟 theme.toml / sound.toml
/// 同一个目录，不进 desktop.toml —— 那份是连接配置）。拿不到目录时退到空路径
/// （SkipFile 的 load/save 兑底成空表 / 报错，不 panic）。
pub(crate) fn skip_file_path() -> std::path::PathBuf {
    dirs::config_dir()
        .map(|dir| dir.join(crate::config::APP_DIR).join("upstream-skip.json"))
        .unwrap_or_else(|| std::path::PathBuf::from("upstream-skip.json"))
}

/// 弹层里的一行（`tags` 回包的一行 + 客户端补的说明，搜索用）。
/// 说明不在 `Tag` 里 —— 引擎只回 `t/sha/date`，note 是 UI 自己的拼写。
#[derive(Debug, Clone)]
pub(crate) struct PickerRow {
    pub(crate) t: String,
    pub(crate) sha: String,
    pub(crate) date: Option<String>,
    /// 一句话说明（当前搜不到 upstream 的说明源，暂用空 —— 结构先立住）。
    pub(crate) note: Option<String>,
    /// `stable` / `pre`（预发）/ `None`（快照不进 tags 清单，弹层单独画）。
    pub(crate) kind: Option<String>,
}

/// 选择器搜索：版本号 / 说明都认，不区分大小写；空 query 全过。
pub(crate) fn filter_picker_rows(query: &str, rows: &[PickerRow]) -> Vec<PickerRow> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return rows.to_vec();
    }
    rows.iter()
        .filter(|r| {
            r.t.to_lowercase().contains(&needle)
                || r.note
                    .as_deref()
                    .is_some_and(|n| n.to_lowercase().contains(&needle))
        })
        .cloned()
        .collect()
}

/// 横幅判定：概览行 + 跳过表 + dismissed（本轮「稍后」过的） → 该上横幅的那条
/// （源名，新版本，落后数）。`None` = 不上横幅。**纯函数**，UI 只消费。
///
/// 规则：第一个「未死、behind>0、有新版本可指」的源；跳过表里写着这个源的
/// `latest` = 跳过此版（下个版本再说）；dismissed 是内存态（稍后）。
pub(crate) fn pick_banner(
    rows: &[UpstreamStatus],
    skip: &serde_json::Map<String, serde_json::Value>,
    dismissed: &[(String, String)],
) -> Option<(String, String, u64)> {
    for row in rows {
        if row.dead || row.behind == 0 {
            continue;
        }
        let Some(latest) = row.latest.as_deref() else { continue };
        let skipped = skip
            .get(&row.name)
            .and_then(|v| v.get("version"))
            .and_then(|v| v.as_str())
            .is_some_and(|ver| ver == latest);
        if skipped {
            continue;
        }
        if dismissed
            .iter()
            .any(|(source, version)| source == &row.name && version == latest)
        {
            continue;
        }
        return Some((row.name.clone(), latest.to_string(), row.behind));
    }
    None
}

/// 切版本的 requestId（幂等锚）：同一目标态（源 + 新锚）重试用同一个 ——
/// 回包丢了再点一次不会落第二条提交（`version` 不涨）；切到别的版本就是新锚。
pub(crate) fn switch_request_id(source: &str, pin: &str) -> String {
    format!("desk-up-{source}-{pin}")
}

/// 订阅态的小焦点文字（「选择」/「全选」/「取消」）：不画按钮底，只有下划线。
fn src_link(
    id: &'static str,
    label: &str,
    cx: &mut Context<Desktop>,
    act: impl Fn(&mut Desktop, &mut Context<Desktop>) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .text_size(t().fs(11.))
        .text_color(rgb(t().p.text_2))
        .border_b(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .hover(|el| el.text_color(rgb(text_color())).border_color(rgb(t().p.line)))
        .child(label.to_string())
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| act(this, cx)))
        .into_any_element()
}

/// 12.6 的方框（勾 = 白底黑勾）。多选态和确认层里的「连镜像一起删」共用。
fn tick_box(on: bool) -> Div {
    div()
        .w(t().d(12.6))
        .h(t().d(12.6))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(t().r(2.))
        .border(t().d(1.))
        .border_color(rgb(if on { t().p.accent } else { t().p.line }))
        .bg(rgb(if on { t().p.accent } else { t().p.panel }))
        .text_size(t().fs(9.))
        .text_color(rgb(t().p.on_accent))
        .child(if on { "✓" } else { "" })
}

/// 订阅列（259）：一行一个源，右侧写「几条 / 有新版 / 漂移 / 没镜像」。
/// 这是 `resources.rs` 的树行同一套 —— 换列不换零件。
fn source_column(desk: &Desktop, cx: &mut Context<Desktop>, width: f32) -> AnyElement {
    let rows = desk.upstream.overview.as_ref().map(|o| o.sources.clone()).unwrap_or_default();
    let sel_mode = desk.upstream.sel_mode;
    let head = if sel_mode {
        div()
            .px(t().d(12.))
            .pt(t().d(12.))
            .pb(t().d(8.))
            .flex()
            .items_center()
            .gap(t().d(6.))
            .child(
                div()
                    .text_size(t().fs(11.))
                    .text_color(rgb(muted()))
                    .child(format!("已选 {}", desk.upstream.sel.len())),
            )
            .child(div().flex_1())
            .child(src_link("up-sel-all", "全选", cx, |this, cx| {
                this.upstream_toggle_all_sel(cx)
            }))
            .child(src_link("up-sel-off", "取消", cx, |this, cx| {
                this.upstream_set_sel_mode(false, cx)
            }))
    } else {
        // #34：左列头部角标 = 有新版的源数（demo 形式③ notify 屏同款）。
        // 老内核没版本字段 → badge_count = 0 → 不画。
        let badge = badge_count(&rows);
        div()
            .px(t().d(12.))
            .pt(t().d(12.))
            .pb(t().d(8.))
            .flex()
            .items_center()
            .gap(t().d(6.))
            .child(div().text_size(t().fs(13.)).child("订阅源"))
            .child(
                div()
                    .text_size(t().fs(11.))
                    .text_color(rgb(muted()))
                    .child(format!("{}", rows.len())),
            )
            .when(badge > 0, |el| {
                el.child(
                    div()
                        .min_w(t().d(16.))
                        .h(t().d(16.))
                        .px(t().d(5.))
                        .rounded(t().r(8.))
                        .bg(rgb(t().p.warn))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(t().fs(10.))
                        .text_color(rgb(t().p.on_accent))
                        .child(if badge > 99 { "99+".to_string() } else { badge.to_string() })
                )
            })
            .child(div().flex_1())
            .when(!rows.is_empty(), |el| {
                el.child(src_link("up-sel-on", "选择", cx, |this, cx| {
                    this.upstream_set_sel_mode(true, cx)
                }))
                .child(source_more_btn(cx))
            })
    };

    let col = div()
        .w(t().d(width))
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .border_r(t().d(1.))
        .border_color(rgb(t().p.line))
        .bg(rgb(t().p.panel))
        .child(head);

    let mut list = div().flex().flex_col().flex_1().px(t().d(8.)).py(t().d(6.)).gap(t().d(1.));
    for row in &rows {
        let name = row.name.clone();
        let on = desk.upstream.sub.as_deref() == Some(name.as_str());
        let tail = source_tail(row);
        let tail_color = source_tail_color(row, on);

        if sel_mode {
            let checked = desk.upstream.sel.contains(&name);
            let pick = name.clone();
            // #30：多选行也带头像（同尺寸），取消多选时行不跳。
            let owner = owner_of(&row.url);
            list = list.child(
                div()
                    .id(ElementId::Name(format!("up-src-pick-{name}").into()))
                    .flex()
                    .items_center()
                    .gap(t().d(7.))
                    .px(t().d(10.))
                    .py(t().d(5.))
                    .rounded(t().r(5.))
                    .text_size(t().fs(12.))
                    .when(on, |el| el.bg(rgb(t().p.accent_soft)))
                    .hover(|el| el.bg(rgb(t().p.row_hover)))
                    .child(tick_box(checked))
                    .child(avatar_tile(desk, owner.as_deref(), 24.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .overflow_hidden()
                            .child(name.clone()),
                    )
                    .child(
                        div()
                            .text_size(t().fs(11.))
                            .text_color(rgb(if row.dead { t().p.danger_fg } else { t().p.faint }))
                            .child(tail),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.upstream_toggle_sel(pick.clone(), cx);
                    })),
            );
            continue;
        }

        let hover_group = format!("up-src-row-{name}");
        let group = hover_group.clone();
        let tool = name.clone();
        let menu_name = name.clone();
        let menu_this = cx.entity().downgrade();
        let right_this = menu_this.clone();
        let pick = name.clone();
        // #30（A1）：行首 24×24 原色头像；占位/失败都是同尺寸首字母方块，不跳行。
        let owner = owner_of(&row.url);
        let row = div()
            .id(ElementId::Name(format!("up-src-{name}").into()))
            .group(group)
            .flex()
            .items_center()
            .gap(t().d(6.))
            .px(t().d(10.))
            .py(t().d(5.))
            .rounded(t().r(5.))
            .text_size(t().fs(12.))
            .when(on, |el| {
                el.bg(rgb(t().p.accent_soft))
                    .text_color(rgb(t().p.accent_fg))
            })
            .hover(|el| el.bg(rgb(t().p.row_hover)))
            .child(avatar_tile(desk, owner.as_deref(), 24.))
            .child(div().flex_1().min_w(t().d(0.)).overflow_hidden().child(name.clone()))
            .child(
                div()
                    .text_size(t().fs(11.))
                    .text_color(rgb(tail_color))
                    .child(tail),
            )
            .child(
                Button::new(ElementId::Name(format!("up-src-more-{name}").into()))
                    .ghost()
                    .small()
                    .compact()
                    .icon(Icon::new(IconName::Ellipsis).size(t().d(13.)))
                    .tooltip("这份订阅的更多动作")
                    .text_size(t().fs(11.))
                    .opacity(0.)
                    .group_hover(hover_group, |s| s.opacity(1.))
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _window, _cx| {
                        source_row_menu(menu, tool.clone(), menu_this.clone())
                    }),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.upstream_select_source(pick.clone(), cx);
            }));
        // B：右键整行弹同一个菜单（A 的兜底，零新像素）。
        let row = row.context_menu(move |menu, _window, _cx| {
            source_row_menu(menu, menu_name.clone(), right_this.clone())
        });
        list = list.child(row);    }
    // 「添加订阅」是**另一页的入口**（不是筛选），所以空着也显示 —— 和垃圾站那条同款。
    list = list.child(
        div()
            .id("up-add-source")
            .flex()
            .items_center()
            .gap(t().d(6.))
            .mt(t().d(6.))
            .px(t().d(10.))
            .py(t().d(5.))
            .rounded(t().r(5.))
            .text_size(t().fs(12.))
            .text_color(rgb(muted()))
            .hover(|el| el.bg(rgb(t().p.row_hover)))
            .child("＋ 添加订阅")
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.upstream_open_add(window, cx);
            })),
    );
    col.child(list).into_any_element()
}
impl Desktop {
    /// 打开「添加订阅」：四个输入框 + 一个「先看货」。
    ///
    /// 凭证下拉候选项不在这里存一份 —— 渲染时照元素页现拉的数据现算（两份状态必然分叉）。
    /// 但元素页还没拉过时得拉一次，不然下拉里只有匿名（列表页订个私有仓，
    /// 得先看得见有哪几颗包才能选）。
    pub(crate) fn upstream_open_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.upstream.add.is_some() {
            return;
        }
        let mut box_for = |placeholder: &'static str| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        self.upstream.add = Some(AddForm {
            url: box_for("https://github.com/owner/repo"),
            name: box_for("小写 · ≤ 32 字"),
            branch: box_for("main"),
            prefix: box_for("skills/（可空）"),
            credential: None,
            preview: None,
            busy: false,
            err: None,
        });
        // 下拉要列凭证包：元素页还没拉过就拉一次（拉过就不重拉，`load_elements` 自己的口径）。
        if !self.elements_state.hydrated() {
            self.load_elements(false, cx);
        }
        cx.notify();
    }

    pub(crate) fn upstream_close_add(&mut self, cx: &mut Context<Self>) {
        self.upstream.add = None;
        cx.notify();
    }

    // ── 死链的两个出路（Desk#31）：换地址 / 删除 ──────────────────

    /// 打开「换地址」：只有一格输入，名字 / 分支 / 子目录 / 认的版本都不动。
    pub(crate) fn upstream_open_change_url(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.upstream.change_url.is_some() {
            return;
        }
        let Some(row) = self.upstream.row_of(&name) else { return };
        let old = row.url.clone();
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("https://github.com/owner/repo")
        });
        input.update(cx, |state, cx| state.set_value(old.clone(), window, cx));
        self.upstream.change_url = Some(UrlForm {
            name,
            url: input,
            old,
            busy: false,
            err: None,
        });
        cx.notify();
    }

    pub(crate) fn upstream_close_change_url(&mut self, cx: &mut Context<Self>) {
        self.upstream.change_url = None;
        cx.notify();
    }

    /// 换凭证包（Desk#33 review）：打开选包浮层。候选项不在本地存一份 ——
    /// 渲染时照元素页现拉的数据现算（同订阅表单那套，`credential_picks`）。
    pub(crate) fn upstream_open_switch_cred(&mut self, name: String, cx: &mut Context<Self>) {
        if self.upstream.switch_cred.is_some() {
            return;
        }
        // 现在那行引用的包当默认选中（没写 = 匿名）。
        let current = self
            .upstream
            .sources
            .as_ref()
            .and_then(|list| list.iter().find(|s| s.name == name))
            .and_then(|s| s.credential.clone());
        self.upstream.switch_cred = Some(SwitchCredForm {
            name,
            picked: current,
            busy: false,
            err: None,
        });
        // 候选要列凭证包：元素页还没拉过就拉一次（同「添加订阅」的口径）。
        if !self.elements_state.hydrated() {
            self.load_elements(false, cx);
        }
        cx.notify();
    }

    pub(crate) fn upstream_close_switch_cred(&mut self, cx: &mut Context<Self>) {
        self.upstream.switch_cred = None;
        cx.notify();
    }

    /// 存新选的凭证包：**整份替换** `sources.json`（内核不做增量合并），
    /// 只改这一行的 `credential`（选「匿名」= 摘掉那个键）。存完 refresh 一次 ——
    /// 死链是不是真修好了要看引擎下一次拉镜像，不在这里猜。
    pub(crate) fn upstream_save_switch_cred(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.upstream.switch_cred.as_ref() else { return };
        let name = form.name.clone();
        let picked = form.picked.clone();
        let fail = |this: &mut Self, why: String| {
            if let Some(form) = this.upstream.switch_cred.as_mut() {
                form.busy = false;
                form.err = Some(why);
            }
        };
        let mut all: Vec<Source> = self.upstream.sources.clone().unwrap_or_default();
        let Some(pos) = all.iter().position(|s| s.name == name) else {
            fail(self, "订阅表里没这个源了 —— 关掉重开".into());
            cx.notify();
            return;
        };
        // 没变就不发第二次写（write_sources 是整份替换，不必重放）。
        if all[pos].credential == picked {
            fail(self, "凭证包没变 —— 换一颗再存".into());
            cx.notify();
            return;
        }
        all[pos].credential = picked;
        let Some(client) = self.up_client() else { return };
        if let Some(form) = self.upstream.switch_cred.as_mut() {
            form.busy = true;
            form.err = None;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = handle.spawn(async move { client.write_sources(&all).await }).await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(Ok(_)) => {
                        this.upstream.switch_cred = None;
                        this.notify(
                            format!("{name} 的凭证包换好了 —— 重拉镜像后再看死链转不转绿"),
                            NoticeKind::Info,
                            cx,
                        );
                        // 订阅表整份变了（credential 那一格），本地副本也要重读。
                        this.upstream_load(cx);
                    }
                    Ok(Err(e)) => {
                        if let Some(form) = this.upstream.switch_cred.as_mut() {
                            form.busy = false;
                            form.err = Some(format!("{e}"));
                        }
                    }
                    Err(e) => {
                        if let Some(form) = this.upstream.switch_cred.as_mut() {
                            form.busy = false;
                            form.err = Some(format!("任务挂了：{e}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 存新地址：**整份替换** `sources.json`（内核不做增量合并），只改这一行的 url。
    ///
    /// 存完必须 `check` 一次：不出网就宣布「修好了」是在猜。通了再 `purge` 旧镜像
    /// （镜像是 `clone` 时记住地址的，不重置就会继续 fetch 旧地址）。
    /// `check` 还没通时**不 purge** —— 地址打错时本地镜像还是唯一能用的那份。
    pub(crate) fn upstream_save_url(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.upstream.change_url.as_ref() else { return };
        let name = form.name.clone();
        let new_url = form.url.read(cx).value().trim().to_string();
        let old = form.old.clone();
        let fail = |this: &mut Self, why: String| {
            if let Some(form) = this.upstream.change_url.as_mut() {
                form.busy = false;
                form.err = Some(why);
            }
        };
        if new_url.is_empty() {
            fail(self, "先填仓库地址".into());
            cx.notify();
            return;
        }
        if new_url == old {
            fail(self, "地址没变 —— 改完再存".into());
            cx.notify();
            return;
        }
        let mut all: Vec<Source> = self.upstream.sources.clone().unwrap_or_default();
        let Some(pos) = all.iter().position(|s| s.name == name) else {
            fail(self, "订阅表里没这个源了 —— 关掉重开".into());
            cx.notify();
            return;
        };
        all[pos].url = new_url.clone();
        let mirror_ready = self
            .upstream
            .row_of(&name)
            .is_some_and(|r| r.mirror == "ready");
        let Some(client) = self.up_client() else { return };
        if let Some(form) = self.upstream.change_url.as_mut() {
            form.busy = true;
            form.err = None;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let n = name.clone();
            let res = handle
                .spawn(async move {
                    // 两段失败要分开说：写表没成 = 什么都没变；写成了但 check 不通 = 地址已落盘。
                    client.write_sources(&all).await.map_err(|e| (true, e))?;
                    client.check(Some(&n)).await.map_err(|e| (false, e))?;
                    // 新地址通了才动旧镜像：打错地址时别把还能看的那份删掉。
                    let note = if mirror_ready {
                        match client.purge(&n).await {
                            Ok(_) => "旧镜像已重置 —— 点「拉镜像」按新地址重拉".to_string(),
                            // 老内核没有 purge：镜像还指着旧地址，refresh 会继续 fetch 旧仓。
                            Err(UpstreamError::Engine { status: 404, .. }) => format!(
                                "地址通了；旧镜像没重置（内核没有 purge 端点，要手删 data/upstream/{n} 或升级内核）"
                            ),
                            Err(e) => format!("地址通了；旧镜像没重置：{e}"),
                        }
                    } else {
                        String::from("新地址通了")
                    };
                    Ok::<String, (bool, UpstreamError)>(note)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(Ok(note)) => {
                        this.upstream.change_url = None;
                        this.notify(format!("换地址完成 —— {note}"), NoticeKind::Info, cx);
                        // 订阅表整份变了（url 那一格），本地那份副本也要重读。
                        this.upstream_load(cx);
                        this.upstream_refresh_states(cx);
                    }
                    Ok(Err((wrote, e))) => {
                        if let Some(form) = this.upstream.change_url.as_mut() {
                            form.busy = false;
                            form.err = Some(if wrote {
                                format!("写订阅表失败（地址没变）：{e}")
                            } else {
                                // 地址已经落盘：新地址还是不通就如实说，别装作没存。
                                format!("地址已保存，但新地址没验通：{e}")
                            });
                        }
                        if !wrote {
                            // 地址落了盘、只是还没验通：订阅表副本得跟上，红字也会按新证据重算。
                            this.upstream_load(cx);
                        }
                    }
                    Err(e) => {
                        if let Some(form) = this.upstream.change_url.as_mut() {
                            form.busy = false;
                            form.err = Some(format!("任务挂了：{e}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// 工作台整页：`page_head`（面包屑 + 标题）+ 三栏 + 脚标。
pub(crate) fn render(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let mode = desk.upstream.mode;
    let (title, sub) = match mode {
        UpMode::Browse => (
            "Skill_Github · 上游",
            "一个订阅 = 一个 GitHub 仓。认的版本写进技能仓的 sources.json，镜像在 data/upstream。两边分开。",
        ),
        UpMode::Pick => (
            "Skill_Github · 挑选",
            "勾选攒进篮子；一次导入 = 逐条 adopt，每条各自成败 —— 引擎没有批量端点，不做假事务。",
        ),
        UpMode::Govern => (
            "Skill_Github · 治理",
            "只看「变了什么」。同步永远是显式动作 —— 没有自动升级。",
        ),
    };

    let head = div()
        .flex()
        .flex_col()
        .gap(t().d(3.))
        .px(t().d(22.))
        .py(t().d(14.))
        .border_b(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .child(crumb(if mode == UpMode::Pick { "技能 · 上游" } else { "技能" }, "back", cx, true))
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(8.))
                .child(div().text_size(t().fs(15.)).child(title.to_string()))
                .child(
                    div()
                        .text_size(t().fs(11.))
                        .text_color(rgb(muted()))
                        .child(format!(
                            "{} 个源",
                            desk.upstream.sources.as_ref().map(|s| s.len()).unwrap_or(0)
                        )),
                ),
        )
        .child(div().text_size(t().fs(11.5)).text_color(rgb(muted())).child(sub.to_string()));

    // 删到 0 个源：空态（居中 + 一句话 + 「添加订阅」主按钮）。以前这块是空白 ——
    // 空态得有一条能走的路。`sources` 还没读到（None）时不算空，别在加载中闪一下。
    let empty = desk.upstream.sources.as_ref().is_some_and(|s| s.is_empty());
    let body = if empty {
        empty_body(desk, cx)
    } else {
        match mode {
            UpMode::Browse => browse_body(desk, cx),
            UpMode::Pick => pick_body(desk, cx),
            UpMode::Govern => govern_body(desk, cx),
        }
    };

    // 多选态：底部工具条替代脚标那行 hint（已选 N · 合计体积 / 取消 / 删除所选）。
    let foot = if desk.upstream.sel_mode {
        select_foot(desk, cx)
    } else {
        mode_foot(desk, cx)
    };

    let mut page = div()
        .flex()
        .flex_col()
        .flex_1()
        .h_full()
        .min_w(t().d(0.))
        .bg(rgb(t().p.panel))
        .child(head)
        // #34：新版本横幅（有未跳过的更新才画；「看看」跳到那个源）。
        .child(version_banner(desk, cx))
        .child(body)
        .child(foot);

    if let Some(err) = desk.upstream.error.as_ref() {
        page = page.child(
            div()
                .mx(t().d(22.))
                .mb(t().d(8.))
                .px(t().d(10.))
                .py(t().d(8.))
                .rounded(t().r(6.))
                .bg(rgb(t().p.danger_soft))
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.danger_fg))
                .child(err.clone()),
        );
    }

    // 九块浮层：切换确认层（#34）/ 版本选择器（#34）/ 确认层（A2）/ 添加订阅（E2）/
    // 换地址（#31）/ 换凭证包（Desk#33 review）/ 删除（#29）/ 导出（F1）/ 导入（F2）。
    // 都挂在整页上面。
    let overlay = if desk.upstream.switch_confirm.is_some() {
        Some(switch_confirm_overlay(desk, cx))
    } else if desk.upstream.picker.is_some() {
        Some(picker_overlay(desk, cx))
    } else if desk.upstream.adopt.is_some() {        Some(adopt_overlay(desk, cx))
    } else if desk.upstream.add.is_some() {
        Some(add_overlay(desk, cx))
    } else if desk.upstream.change_url.is_some() {
        Some(change_url_overlay(desk, cx))
    } else if desk.upstream.switch_cred.is_some() {
        Some(switch_cred_overlay(desk, cx))
    } else if desk.upstream.delete.is_some() {
        Some(delete_overlay(desk, cx))
    } else if desk.upstream.export.is_some() {
        Some(export_overlay(desk, cx))
    } else if desk.upstream.import.is_some() {
        Some(import_overlay(desk, cx))
    } else {
        None
    };

    match overlay {
        Some(overlay) => div()
            .relative()
            .flex()
            .flex_1()
            .h_full()
            .min_w(t().d(0.))
            .child(page)
            .child(overlay)
            .into_any_element(),
        None => page.into_any_element(),
    }
}

/// 危险按钮（红底白字）：禁用时不挂点击，也不假装可点。
fn danger_btn(
    id: &'static str,
    label: &str,
    enabled: bool,
    cx: &mut Context<Desktop>,
    act: impl Fn(&mut Desktop, &mut Context<Desktop>) + 'static,
) -> AnyElement {
    let el = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .h(t().d(28.))
        .px(t().d(14.))
        .rounded(t().r(5.))
        .text_size(t().fs(12.))
        .bg(rgb(if enabled { t().p.danger } else { t().p.disabled }))
        .text_color(rgb(t().p.on_accent))
        .child(label.to_string());
    if enabled {
        el.hover(|el| el.bg(rgb(t().p.danger_fg)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| act(this, cx)))
            .into_any_element()
    } else {
        el.into_any_element()
    }
}

/// 删到 0 个源 / 从没订过：起步推荐（#39）—— 三个口碑源 + 一键订阅，
/// 下面永远兑底一行「＋ 添加自己的…」（既有「添加订阅」入口，原样）。
/// 有任何一个订阅 → 这块永不出现（空态脚手架，不是常驻页）。
fn empty_body(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let mut block = div()
        .flex()
        .flex_col()
        .gap(t().d(6.))
        .w(t().d(480.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(t().d(2.))
                .pb(t().d(2.))
                .child(div().text_size(t().fs(14.)).child("还没有订阅源 —— 从这几个开始"))
                .child(
                    div()
                        .text_size(t().fs(11.5))
                        .text_color(rgb(muted()))
                        .child(
                            "订阅一个 GitHub 仓 = 多一个货源。订阅只写 sources.json，不 clone、不联网；\
                             拉镜像那一步单独做。",
                        ),
                ),
        );
    for (idx, rec) in RECOMMENDED.iter().enumerate() {
        let mut row = div()
            .flex()
            .items_center()
            .gap(t().d(10.))
            .px(t().d(10.))
            .py(t().d(7.))
            .rounded(t().r(6.))
            .border(t().d(1.))
            .border_color(rgb(t().p.line))
            .child(
                // 头像位：方形占位，和订阅行同一套形状，不新造控件。
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .w(t().d(26.))
                    .h(t().d(26.))
                    .rounded(t().r(6.))
                    .bg(rgb(t().p.faint))
                    .text_size(t().fs(12.))
                    .text_color(rgb(t().p.text_2))
                    .child(rec.name.chars().next().unwrap_or('＋').to_string()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(t().d(1.))
                    .flex_1()
                    .min_w(t().d(0.))
                    .child(
                        div()
                            .text_size(t().fs(12.5))
                            .overflow_hidden()
                            .child(rec.name.to_string()),
                    )
                    .child(
                        div()
                            .text_size(t().fs(11.))
                            .text_color(rgb(muted()))
                            .child(rec.desc.to_string()),
                    ),
            );
        match desk.upstream.rec.get(idx) {
            Some(RecRow::Done) => {
                row = row.child(
                    div()
                        .id(ElementId::Name(format!("up-rec-ok-{idx}").into()))
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(t().d(28.))
                        .px(t().d(10.))
                        .rounded(t().r(7.))
                        .bg(rgb(t().p.accent_soft))
                        .text_size(t().fs(11.5))
                        .text_color(rgb(t().p.accent_fg))
                        .child("✓ 订上了"),
                );
            }
            Some(RecRow::Failed(err)) => {
                row = row
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap(t().d(2.))
                            .child(ghost(
                                REC_IDS[idx],
                                "重试",
                                cx,
                                move |this, cx| this.upstream_subscribe_recommended(idx, cx),
                            ))
                            .child(
                                div()
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.danger_fg))
                                    .child(err.clone()),
                            ),
                    );
            }
            Some(RecRow::Busy) => {
                row = row.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(t().d(28.))
                        .px(t().d(10.))
                        .rounded(t().r(7.))
                        .bg(rgb(t().p.disabled))
                        .text_size(t().fs(11.5))
                        .text_color(rgb(t().p.on_accent))
                        .child("订阅中…"),
                );
            }
            _ => {
                row = row.child(ghost(
                    REC_IDS[idx],
                    "订阅",
                    cx,
                    move |this, cx| this.upstream_subscribe_recommended(idx, cx),
                ));
            }
        }
        block = block.child(row);
    }
    // 兑底入口：永远在推荐块下面，原样复用「添加订阅」那条腿。
    let add_own = div()
        .id("up-add-own")
        .flex()
        .items_center()
        .gap(t().d(10.))
        .px(t().d(10.))
        .py(t().d(7.))
        .rounded(t().r(6.))
        .text_size(t().fs(12.5))
        .text_color(rgb(t().p.text_2))
        .hover(|el| el.bg(rgb(t().p.row_hover)))
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .w(t().d(26.))
                .h(t().d(26.))
                .rounded(t().r(6.))
                .border(t().d(1.))
                .border_color(rgb(t().p.line))
                .text_size(t().fs(13.))
                .child("＋"),
        )
        .child("添加自己的…")
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.upstream_open_add(window, cx);
        }));
    block = block.child(add_own);

    let empty = div()
        .flex_1()
        .min_w(t().d(0.))
        .h_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .p(t().d(16.))
        .child(block);
    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_h(t().d(0.))
        .child(source_column(desk, cx, 259.))
        .child(empty)
        .into_any_element()
}

/// 多选态的底部工具条：已选 N · 合计体积 / 取消 / 删除所选（红）。
fn select_foot(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let bytes: u64 = desk
        .upstream
        .overview
        .as_ref()
        .map(|o| {
            o.sources
                .iter()
                .filter(|s| desk.upstream.sel.contains(&s.name))
                .map(|s| s.bytes)
                .sum()
        })
        .unwrap_or(0);
    let picked = desk.upstream.sel.len();
    div()
        .flex()
        .items_center()
        .gap(t().d(8.))
        .px(t().d(22.))
        .py(t().d(9.))
        .bg(rgb(t().p.accent_soft))
        .border_t(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .child(
            div()
                .text_size(t().fs(11.5))
                .child(format!("已选 {picked}")),
        )
        .child(div().text_size(t().fs(11.)).text_color(rgb(muted())).child("·"))
        .child(
            div()
                .text_size(t().fs(11.))
                .text_color(rgb(muted()))
                .child(format!("合计 {}", format_bytes(bytes))),
        )
        .child(div().flex_1())
        .child(ghost("up-sel-cancel", "取消", cx, |this, cx| {
            this.upstream_set_sel_mode(false, cx)
        }))
        .child(danger_btn(
            "up-sel-delete",
            "删除所选",
            picked > 0,
            cx,
            |this, cx| this.upstream_ask_delete_selected(cx),
        ))
        .into_any_element()
}

/// 删除确认层（单条 420 / 批量 460）。写**影响**，不写「确定吗」：
/// 连镜像一起删（可勾）· 摘几条脚标（点名）· 正文不删 · 红框「变自建技能，接不回历史」。
fn delete_overlay(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(conf) = desk.upstream.delete.as_ref() else {
        return div().into_any_element();
    };
    let wide = conf.names.len() > 1;
    let table = desk.upstream.sources.as_ref();
    let overview = desk.upstream.overview.as_ref();
    let skills: Vec<nous_engine::types::Skill> = desk
        .resources
        .skills
        .as_ref()
        .map(|s| s.skills.clone())
        .unwrap_or_default();

    let pick = |name: &str| -> (String, u64) {
        let url = table
            .and_then(|t| t.iter().find(|s| s.name == name))
            .map(|s| s.url.clone())
            .unwrap_or_default();
        let bytes = overview
            .and_then(|o| o.sources.iter().find(|s| s.name == name))
            .map(|s| s.bytes)
            .unwrap_or(0);
        (url, bytes)
    };
    // 技能清单还没拉到（还在加载）就退到 `states`：同一份口径的另一个来源，
    // 确认层里点名的技能名不能因为一次慢请求就变成「没有」。
    let names_for = |name: &str| -> Vec<String> {
        if !skills.is_empty() {
            skills
                .iter()
                .filter(|k| {
                    k.upstream
                        .as_deref()
                        .and_then(UpstreamState::source_of)
                        == Some(name)
                })
                .map(|k| k.name.clone())
                .collect()
        } else {
            desk.upstream.skills_of(name)
        }
    };

    let total_bytes: u64 = conf.names.iter().map(|n| pick(n).1).sum();
    let mut per_skill: Vec<String> = Vec::new();
    let mut impact = div()
        .flex()
        .flex_col()
        .border(t().d(1.))
        .border_color(rgb(t().p.line_soft));
    for name in &conf.names {
        let (url, bytes) = pick(name);
        let feet = names_for(name);
        per_skill.extend(feet.iter().cloned());
        impact = impact.child(
            div()
                .flex()
                .items_center()
                .gap(t().d(8.))
                .px(t().d(9.))
                .py(t().d(7.))
                .border_b(t().d(1.))
                .border_color(rgb(t().p.line_soft))
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.text_2))
                .child(tick_box(true))
                .child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .child(name.clone())
                        .child(
                            div()
                                .text_size(t().fs(10.))
                                .text_color(rgb(t().p.faint))
                                .child(url),
                        ),
                )
                .child(
                    div()
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.faint))
                        .child(format!(
                            "{}{}",
                            if feet.is_empty() {
                                String::new()
                            } else {
                                format!("摘 {} 条脚标 · ", feet.len())
                            },
                            format_bytes(bytes)
                        )),
                ),
        );
    }
    let keep = conf.keep_mirror;
    impact = impact.child(
        div()
            .id("up-del-mirror")
            .flex()
            .items_center()
            .gap(t().d(8.))
            .px(t().d(9.))
            .py(t().d(7.))
            .text_size(t().fs(11.5))
            .text_color(rgb(t().p.text_2))
            .hover(|el| el.bg(rgb(t().p.hover)))
            .child(tick_box(keep))
            .child(div().flex_1().child("连镜像一起删"))
            .child(
                div()
                    .text_size(t().fs(10.5))
                    .text_color(rgb(t().p.faint))
                    .child(format!("合计 {}", format_bytes(total_bytes))),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.upstream_toggle_keep_mirror(cx);
            })),
    );

    let title = if wide {
        format!("删除 {} 份订阅？", conf.names.len())
    } else {
        format!("删除订阅 {}？", conf.names.first().cloned().unwrap_or_default())
    };
    let warn_title = if per_skill.is_empty() {
        String::from("技能库里没有技能来自这些源")
    } else {
        format!("{} 条技能以后就是自建技能了", per_skill.len())
    };
    let warn_body = if per_skill.is_empty() {
        String::from("只删订阅这一行（和镜像）；技能正文一个都不动。")
    } else {
        format!(
            "{} —— 脚标一起摘掉（乙），正文不删。重订同名源、同名路径也接不回这一版 —— 不存历史。",
            per_skill.join(" · ")
        )
    };

    let mut dialog = div()
        .flex()
        .flex_col()
        .gap(t().d(10.))
        .w(t().d(if wide { 460. } else { 420. }))
        .p(t().d(20.))
        .rounded(t().r(12.))
        .bg(rgb(t().p.overlay))
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .shadow_lg()
        .child(div().text_size(t().fs(13.5)).text_color(rgb(text_color())).child(title))
        .child(impact)
        .child(
            div()
                .px(t().d(10.))
                .py(t().d(8.))
                .rounded(t().r(6.))
                .bg(rgb(t().p.danger_soft))
                .border(t().d(1.))
                .border_color(rgb(t().p.danger))
                .child(
                    div()
                        .text_size(t().fs(11.5))
                        .text_color(rgb(t().p.danger_fg))
                        .child(warn_title),
                )
                .child(
                    div()
                        .mt(t().d(3.))
                        .text_size(t().fs(11.))
                        .line_height(t().d(17.))
                        .text_color(rgb(t().p.danger_fg))
                        .child(warn_body),
                ),
        );
    if let Some(err) = conf.err.as_ref() {
        dialog = dialog.child(
            div()
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.danger_fg))
                .child(err.clone()),
        );
    }
    dialog = dialog.child(
        div()
            .flex()
            .justify_end()
            .gap(t().d(8.))
            .child(ghost("up-del-cancel", "取消", cx, |this, cx| {
                this.upstream_cancel_delete(cx)
            }))
            .child(danger_btn(
                "up-del-confirm",
                if conf.busy {
                    "删除中…"
                } else if wide {
                    "删除所选订阅"
                } else {
                    "删除这份订阅"
                },
                !conf.busy,
                cx,
                |this, cx| this.upstream_do_delete(cx),
            )),
    );
    scrim(dialog)
}

/// 选中的这个源，镜像拉下来了没。`overview` 还没读到时按「好了」算 ——
/// 不能因为一次网络慢就把按钮全收起来。
fn mirror_ready(desk: &Desktop) -> bool {
    let Some(sub) = desk.upstream.sub.as_deref() else { return false };
    let Some(o) = desk.upstream.overview.as_ref() else { return true };
    match o.sources.iter().find(|s| s.name == sub) {
        Some(row) => row.mirror == "ready",
        None => true,
    }
}

fn mode_foot(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let busy = desk.upstream.busy.clone();
    let mut foot = div()
        .flex()
        .items_center()
        .gap(t().d(10.))
        .px(t().d(22.))
        .py(t().d(11.))
        .border_t(t().d(1.))
        .border_color(rgb(t().p.line_soft));
    if desk.upstream.sources.as_ref().is_some_and(|s| s.is_empty()) {
        return foot
            .child(
                div()
                    .flex_1()
                    .text_size(t().fs(11.5))
                    .text_color(rgb(muted()))
                    .child("左边还没有源 —— 先订一个，镜像和挑技能都在后面。"),
            )
            .child(ghost("back", "返回技能页", cx, |this, cx| this.upstream_close(cx)))
            .into_any_element();
    }
    let hint = match busy {
        Some(b) => b,
        None => match desk.upstream.mode {
            UpMode::Browse => String::from(
                "refresh / pin / sync 三件分开：看货、认版、接受，一步只做一件。",
            ),
            UpMode::Pick => String::from("导入完就出现在技能段，能勾选 / 编辑 / 归档，和自建技能一样。"),
            UpMode::Govern => String::from("同步永远是显式动作，没有自动升级。"),
        },
    };
    foot = foot.child(
        div()
            .flex_1()
            .text_size(t().fs(11.5))
            .text_color(rgb(muted()))
            .child(hint),
    );
    if desk.upstream.sub.is_some() {
        // 没镜像的时候只有一件事值得做：拉。所以那一刻「refresh」变成主按钮，
        // 钉住 / 同步 / 批量挑选全收起来 —— 它们要么现在做不了，要么就是错的下一步。
        if !mirror_ready(desk) {
            foot = foot
                .child(ghost("op-check", "检查更新", cx, |this, cx| this.upstream_check(cx)))
                .child(pri("op-refresh", "拉镜像（clone）", cx, |this, cx| {
                    this.upstream_op("refresh", cx)
                }))
                .child(ghost("back", "返回技能页", cx, |this, cx| this.upstream_close(cx)));
            return foot.into_any_element();
        }
        foot = foot
            .child(ghost("op-check", "检查更新", cx, |this, cx| this.upstream_check(cx)))
            .child(ghost("op-refresh", "refresh", cx, |this, cx| this.upstream_op("refresh", cx)))
            .child(ghost("op-pin", "钉在当前镜像", cx, |this, cx| this.upstream_op("pin", cx)));
        if desk.upstream.mode == UpMode::Browse {
            foot = foot.child(pri("to-pick", "批量挑选", cx, |this, cx| {
                this.upstream.mode = UpMode::Pick;
                this.upstream.picked.clear();
                cx.notify();
            }));
        }
        foot = foot.child(pri("op-sync", "同步并重钉", cx, |this, cx| this.upstream_op("sync", cx)));
    }
    foot.child(ghost("back", "返回技能页", cx, |this, cx| this.upstream_close(cx)))
        .into_any_element()
}

/// 候选列：等于技能页的列表列（315），行高 57、两行 —— 同一套零件。
fn candidate_rows(desk: &Desktop, cx: &mut Context<Desktop>, pick: bool) -> Vec<AnyElement> {
    let homes = desk.upstream.homes();
    if homes.is_empty() {
        return vec![
            div()
                .p(t().d(10.))
                .child(note(
                    "订阅只写了 sources.json，镜像还没拉 —— 点右下角「拉镜像（clone）」。\
                     只检出含 SKILL.md 的目录，不碰技能库；不拉也能看订阅和版本。",
                ))
                .into_any_element(),
        ];
    }
    let imported: Vec<(String, &'static str)> = desk
        .resources
        .skills
        .as_ref()
        .map(|s| {
            s.skills
                .iter()
                .map(|k| (k.name.clone(), if k.upstream.is_some() { "已导入" } else { "" }))
                .collect()
        })
        .unwrap_or_default();
    homes
        .into_iter()
        .map(|(home, files)| {
            let short = home.rsplit('/').next().unwrap_or(&home).to_string();
            let on = if pick {
                desk.upstream.picked.contains(&home)
            } else {
                desk.upstream.node.as_deref() == Some(home.as_str())
            };
            let is_imported = imported.iter().any(|(n, s)| *n == short && !s.is_empty());
            let chip = if pick && on {
                "✓ 已选"
            } else if is_imported {
                "已导入"
            } else {
                ""
            };
            let home_click = home.clone();
            let home_pick = home.clone();
            div()
                .id(ElementId::Name(format!("up-cand-{home}").into()))
                .flex()
                .flex_col()
                .h(t().d(57.))
                .flex_none()
                .px(t().d(12.))
                .pt(t().d(8.))
                .border_b(t().d(1.))
                .border_color(rgb(t().p.line_soft))
                .overflow_hidden()
                .when(on, |el| el.bg(rgb(t().p.accent_soft)))
                .hover(|el| el.bg(rgb(t().p.hover)))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_baseline()
                        .gap(t().d(8.))
                        .child(
                            div()
                                .text_size(t().fs(12.5))
                                .line_height(t().d(12.5))
                                .text_color(rgb(text_color()))
                                .child(short.clone()),
                        )
                        .child(
                            div()
                                .text_size(t().fs(10.))
                                .text_color(rgb(muted()))
                                .child(chip.to_string()),
                        ),
                )
                .child(
                    div()
                        .mt(t().d(7.5))
                        .text_size(t().fs(11.))
                        .line_height(t().d(11.))
                        .text_color(rgb(muted()))
                        .child(format!("{files} 个文件")),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if pick {
                        this.upstream_toggle_pick(home_pick.clone(), cx);
                    } else {
                        this.upstream_pick_node(home_click.clone(), cx);
                    }
                }))
                .into_any_element()
        })
        .collect()
}

fn browse_body(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let rows = candidate_rows(desk, cx, false);
    // #34：详情头的版本胶囊（形式②主入口）。老内核没版本字段 → 不画（kv 区照旧）。
    let capsule = desk
        .upstream
        .row()
        .and_then(capsule_copy);
    let mut head = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(t().d(6.))
        .px(t().d(12.))
        .pt(t().d(10.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(6.))
                .min_w(t().d(0.))
                .child(
                    div()
                        .text_size(t().fs(12.))
                        .overflow_hidden()
                        .child(desk.upstream.sub.clone().unwrap_or_else(|| String::from("未选源"))),
                )
                .children(capsule.map(|cap| version_capsule_btn(cap, cx))),
        )
        .child(
            div()
                .text_size(t().fs(11.))
                .text_color(rgb(muted()))
                .child(format!("{} 条", desk.upstream.homes().len())),
        );
    if desk.upstream.sub.is_none() {
        head = head.child(div());
    }
    let list = div()
        .w(t().d(315.))
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .border_r(t().d(1.))
        .border_color(rgb(t().p.line))
        .bg(rgb(t().p.panel))
        .child(head)
        // #76：候选清单必须能收缩 + 裁剪 + 滚动。原来只有光杆 `flex_1()`，行一多就按内容
        // 高度顶出父容器，最后一行压在底部脚注上（`docs/shots/upstream-real0-bottom-overlap.png`）。
        // `min_h(0)` 让它在 flex 里真的能缩，`overflow_y_scroll` 负责裁剪与滚动，
        // 稳定 id 保证切源 / 刷新后滚动位置不回跳（同 `up-preview-scroll` / `up-gov-scroll`）。
        .child(
            div()
                .id(ElementId::Name("up-browse-scroll".into()))
                .flex()
                .flex_col()
                .flex_1()
                .min_h(t().d(0.))
                .overflow_y_scroll()
                .children(rows),
        );

    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_h(t().d(0.))
        .child(source_column(desk, cx, 259.))
        .child(list)
        .child(preview_column(desk, cx))
        .into_any_element()
}

/// 选中这条死链时右栏顶那条红框（同删除确认层那个 `warnbox`）。
///
/// 一句话说清死因，底下两颗：**换地址**（只改 `sources.json` 那行的 url）和
/// **删除这份订阅…**（进 #29 那个确认层）。不弹窗、不发系统通知 —— 常驻红标就是全部。
fn dead_box(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(row) = desk.upstream.row() else {
        return div().into_any_element();
    };
    let name = row.name.clone();
    let url = row.url.clone();
    let mirror_ready = row.mirror == "ready";
    let (why, what) = dead_copy(row.dead_reason.as_deref(), mirror_ready);
    // 标题与左栏行尾同一个口径：镜像还在只说「远端失联」。
    let label = if mirror_ready { "远端失联" } else { "上游失联" };
    // Nous#33：auth-failed 的三个出口：去元素页补齐 / 换一个凭证包（review 后
    // 不再跳元素页新建，而是就地从**现有**包里挑一颗换上）/ 删除这份订阅。
    // 引用的包 id 在订阅表那行（`credential` 键）；没写 = 匿名（拉不动就是地址那头的事，不提凭证）。
    let auth_failed = row.dead_reason.as_deref() == Some("auth-failed");
    let cred_pkg = if auth_failed {
        desk.upstream
            .sources
            .as_ref()
            .and_then(|list| list.iter().find(|s| s.name == name))
            .and_then(|s| s.credential.clone())
    } else {
        None
    };
    let open = name.clone();
    div()
        .mx(t().d(22.))
        .mt(t().d(16.))
        .px(t().d(12.))
        .py(t().d(10.))
        .rounded(t().r(8.))
        .border(t().d(1.))
        .border_color(rgb(t().p.danger))
        .bg(rgb(t().p.danger_soft))
        .flex()
        .flex_col()
        .gap(t().d(4.))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(t().d(8.))
                .child(
                    div()
                        .text_size(t().fs(12.5))
                        .text_color(rgb(t().p.danger_fg))
                        .child(format!("{label} · {why}")),
                )
                .child(
                    div()
                        .flex_1()
                        .text_size(t().fs(10.5))
                        .font_family("JetBrainsMono")
                        .text_color(rgb(t().p.danger_fg))
                        .child(url),
                ),
        )
        .child(
            div()
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.danger_fg))
                .child(what),
        )
        // auth-failed 多一句：这源引用的是哪颗包（没写 = 匿名，那是换地址的事）。
        .when_some(
            if auth_failed {
                Some(cred_pkg.clone().unwrap_or_else(|| "（匿名 — 这源没挂凭证包）".into()))
            } else {
                None
            },
            |el, pkg| {
                el.child(
                    div()
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.danger_fg))
                        .child(format!("引用的凭证包：{pkg}")),
                )
            },
        )
        .child(
            div()
                .mt(t().d(4.))
                .flex()
                .items_center()
                .gap(t().d(8.))
                .child(div().flex_1())
                // 401 的前两个出口（Nous#33）：补齐 / 换一颗 —— 都指回元素页，
                // 不在订阅页造第二个填 token 的框。补齐后下一次 refresh 自动转绿（不自动重试）。
                .when_some(
                    cred_pkg.clone(),
                    |el, pkg| {
                        el.child(
                            div()
                                .id("up-dead-fix-cred")
                                .flex()
                                .items_center()
                                .justify_center()
                                .h(t().d(28.))
                                .px(t().d(10.))
                                .rounded(t().r(7.))
                                .bg(rgb(t().p.danger))
                                .text_size(t().fs(11.5))
                                .text_color(rgb(t().p.on_accent))
                                .hover(|h| h.bg(rgb(t().p.danger)))
                                .child("去元素页补齐凭证")
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.go_elements_credential(&pkg, window, cx);
                                }))
                        )
                    },
                )
                .when(
                    auth_failed,
                    |el| {
                        el.child(
                            div()
                                .id("up-dead-new-cred")
                                .flex()
                                .items_center()
                                .justify_center()
                                .h(t().d(28.))
                                .px(t().d(10.))
                                .rounded(t().r(7.))
                                .border(t().d(1.))
                                .border_color(rgb(t().p.danger))
                                .text_size(t().fs(11.5))
                                .text_color(rgb(t().p.danger_fg))
                                .hover(|h| h.bg(rgb(t().p.danger_soft)))
                                .child("换一个凭证包…")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    let Some(row) = this.upstream.row() else { return };
                                    let name = row.name.clone();
                                    this.upstream_open_switch_cred(name, cx);
                                })),
                        )
                    },
                )
                .child(change_url_btn(open, cx))
                .child(danger_ghost("ask-delete", "删除这份订阅…", cx, |this, cx| {
                    this.upstream_ask_delete(cx)
                })),
        )
        .into_any_element()
}

/// 「换地址」要 `window`（`InputState::new`），所以单独一颗，不复用不带宽度的 `ghost`。
fn change_url_btn(name: String, cx: &mut Context<Desktop>) -> AnyElement {
    div()
        .id("up-change-url")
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
        .hover(|h| h.bg(rgb(t().p.hover)))
        .child("换地址")
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.upstream_open_change_url(name.clone(), window, cx);
        }))
        .into_any_element()
}

fn preview_column(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let row = desk.upstream.row();
    let Some(row) = row else {
        return div()
            .flex_1()
            .p(t().d(22.))
            .text_size(t().fs(12.))
            .text_color(rgb(muted()))
            .child("左边先订一个源。订阅只是写 sources.json —— 不 clone、不联网；拉镜像要点右下角那颗。")
            .into_any_element();
    };
    let node = desk.upstream.node.clone().unwrap_or_default();
    let text = desk.upstream.text.clone().unwrap_or_default();
    let head_lines: String = text.lines().take(14).collect::<Vec<_>>().join("\n");
    let short = node.rsplit('/').next().unwrap_or(&node).to_string();
    let sub = desk.upstream.sub.clone().unwrap_or_default();
    // #30：详情顶部 40 大图 —— 进哪份订阅看得清，左栏 24 之外的档。
    let owner = owner_of(&row.url);

    let mut col = div()
        .id(ElementId::Name("up-preview-scroll".into()))
        .flex_1()
        .min_w(t().d(0.))
        .h_full()
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .bg(rgb(t().p.panel))
        .when(row.dead, |el| el.child(dead_box(desk, cx)))
        .child(
            div()
                .flex()
                .items_start()
                .gap(t().d(12.))
                .px(t().d(22.))
                .py(t().d(18.))
                .child(avatar_tile(desk, owner.as_deref(), 40.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(t().d(3.))
                        .flex_1()
                        .min_w(t().d(0.))
                        .child(
                            div()
                                .text_size(t().fs(17.))
                                .text_color(rgb(text_color()))
                                .child(if short.is_empty() { String::from("—") } else { short }),
                        )
                        .child(
                            div()
                                .text_size(t().fs(11.5))
                                .text_color(rgb(muted()))
                                .child(if node.is_empty() {
                                    String::from("左边挑一条候选")
                                } else {
                                    node.clone()
                                }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(t().d(6.))
                        .child(ghost("copy", "复制一次", cx, move |this, cx| {
                            let (sub, node) = (this.upstream.sub.clone(), this.upstream.node.clone());
                            if let (Some(sub), Some(node)) = (sub, node) {
                                let path = node;
                                let client = this.up_client();
                                if let Some(client) = client {
                                    let to = format!(
                                        "{}-copy",
                                        path.rsplit('/').next().unwrap_or("skill")
                                    );
                                    this.upstream.busy = Some("复制一次…".into());
                                    cx.spawn(async move |this, cx| {
                                        let Some(handle) = crate::TOKIO.get().cloned() else { return };
                                        let res = handle
                                            .spawn(async move { client.copy(&sub, &path, Some(&to)).await })
                                            .await;
                                        let _ = this.update(cx, |this, cx| {
                                            this.upstream.busy = None;
                                            match res {
                                                Ok(Ok(r)) => this.notify(
                                                    format!("抄了一份 {}（没有脚标，以后不比差异）", r.name),
                                                    NoticeKind::Info,
                                                    cx,
                                                ),
                                                Ok(Err(e)) => this.notify(format!("{e}"), NoticeKind::Error, cx),
                                                Err(e) => this.notify(format!("任务挂了：{e}"), NoticeKind::Error, cx),
                                            }
                                            this.load_resources(true, cx);
                                            cx.notify();
                                        });
                                    })
                                    .detach();
                                }
                            }
                        }))
                        .child(pri("adopt", "导入并追踪", cx, |this, cx| {
                            this.upstream_ask_adopt(cx)
                        })),
                ),
        );

    let body = div()
        .flex()
        .flex_col()
        .gap(t().d(10.))
        .px(t().d(22.))
        .pb(t().d(18.))
        .child(kv(
            "远端",
            &format!(
                "{}{}",
                row.check.as_ref().map(|c| c.head.clone()).unwrap_or_else(|| "—".into()),
                if row.newer { " · 有新提交" } else { "" }
            ),
        ))
        .child(kv("镜像", row.mirror_head.as_deref().unwrap_or("—")))
        .child(kv("认的", row.pinned.as_deref().unwrap_or("—")))
        .child(kv("URL", row.url.as_str()))
        .child(kv("分支", row.branch.as_deref().unwrap_or("main")));
    col = col.child(body);

    if row.newer && !row.drift {
        col = col.child(note("远端比认的更新 —— 先 refresh 看全量，再决定钉不钉。"));
    }
    if row.drift {
        col = col.child(note("镜像 ≠ 认的：refresh 过还没 pin。两件事，不合并成「有更新」。"));
    }
    if row.mirror != "ready" {
        col = col.child(note("没有镜像。refresh 会 clone --depth=1 并只检出含 SKILL.md 的目录，不碰技能库。"));
    }
    if !head_lines.is_empty() {
        col = col
            .child(div().px(t().d(22.)).child(code_block(&head_lines)))
            .child(
                div()
                    .px(t().d(22.))
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.faint))
                    .child("SKILL.md 前 14 行 —— 导入的是会给模型执行的指令，先看清楚。"),
            );
    }
    let _ = sub;
    col.into_any_element()
}

fn pick_body(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let rows = candidate_rows(desk, cx, true);
    let picked = desk.upstream.picked.len();
    let list = div()
        .w(t().d(315.))
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .border_r(t().d(1.))
        .border_color(rgb(t().p.line))
        .bg(rgb(t().p.panel))
        .child(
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
                        .child(desk.upstream.sub.clone().unwrap_or_else(|| String::from("未选源"))),
                )
                .child(
                    div()
                        .text_size(t().fs(11.))
                        .text_color(rgb(muted()))
                        .child(format!("已选 {picked}")),
                ),
        )
        // #76：同 `browse_body` —— 挑选页也是同一个口子，一起收掉（`min_h(0)` + 裁剪 + 滚动
        // + 稳定 id），不然批量挑选时行一多也会压住脚注。
        .child(
            div()
                .id(ElementId::Name("up-pick-scroll".into()))
                .flex()
                .flex_col()
                .flex_1()
                .min_h(t().d(0.))
                .overflow_y_scroll()
                .children(rows),
        );

    let mut detail = div()
        .flex_1()
        .min_w(t().d(0.))
        .h_full()
        .flex()
        .flex_col()
        .gap(t().d(10.))
        .px(t().d(22.))
        .py(t().d(18.))
        .child(
            div()
                .flex()
                .items_start()
                .gap(t().d(12.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(t().d(3.))
                        .flex_1()
                        .child(
                            div()
                                .text_size(t().fs(17.))
                                .child(format!("已选 {picked} 条")),
                        )
                        .child(
                            div()
                                .text_size(t().fs(11.5))
                                .text_color(rgb(muted()))
                                .child("一次导入 = 逐条 adopt，每条各自成败"),
                        ),
                )
                .child(pri("run-batch", &format!("导入 {picked} 条"), cx, |this, cx| {
                    this.upstream_run_batch(cx)
                })),
        );
    if picked == 0 {
        detail = detail.child(note("左边点条目加进篮子。"));
    }
    if let Some(batch) = desk.upstream.batch.as_ref() {
        let mut rows = div().flex().flex_col();
        for row in &batch.rows {
            let color = match row.state {
                "fail" => t().p.danger,
                "ok" => text_color(),
                _ => muted(),
            };
            rows = rows.child(
                div()
                    .flex()
                    .items_start()
                    .gap(t().d(8.))
                    .py(t().d(6.))
                    .child(
                        div()
                            .w(t().d(7.))
                            .h(t().d(7.))
                            .mt(t().d(5.))
                            .flex_none()
                            .border(t().d(1.))
                            .border_color(rgb(match row.state {
                                "fail" => t().p.danger,
                                "ok" => t().p.accent,
                                _ => t().p.line_soft,
                            }))
                            .when(row.state == "ok", |el| el.bg(rgb(t().p.accent)))
                            .when(row.state == "fail", |el| el.bg(rgb(t().p.danger))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .child(
                                div()
                                    .text_size(t().fs(11.5))
                                    .text_color(rgb(text_color()))
                                    .child(row.home.clone()),
                            )
                            .child(
                                div()
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(color))
                                    .child(row.detail.clone()),
                            ),
                    ),
            );
        }
        detail = detail.child(rows);
    }
    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_h(t().d(0.))
        .child(source_column(desk, cx, 210.))
        .child(list)
        .child(detail)
        .into_any_element()
}

fn govern_body(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    // 逐条（`states`）：一个源里 8 条只有 1 条变了，这里就只列 1 条。
    // 源级那几行（有新提交但没导入任何一条 / 没镜像）不在这里 —— 它们在左边订阅列上。
    let rows: Vec<nous_engine::upstream::SkillState> = desk
        .upstream
        .states
        .as_ref()
        .map(|s| {
            s.iter()
                .filter(|r| r.remote == "changed" || r.local == "drift")
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    // #34 缺口补：治理页也挂同一颗版本胶囊 —— 订阅了源但还没导入任何技能时，
    // 用户只看得到这一屏，版本入口（选择器弹层）就在「变更」标题旁。没选中源不画。
    let capsule = desk.upstream.row().and_then(capsule_copy);
    let mut changes = div()
        .w(t().d(420.))
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .border_r(t().d(1.))
        .border_color(rgb(t().p.line))
        .bg(rgb(t().p.list_bg))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(t().d(8.))
                .px(t().d(12.))
                .pt(t().d(10.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(t().d(6.))
                        .child(div().text_size(t().fs(12.)).child("变更"))
                        .children(capsule.map(|cap| version_capsule_btn(cap, cx))),
                )
                .child(
                    div()
                        .text_size(t().fs(11.))
                        .text_color(rgb(muted()))
                        .child(format!("{} 条待处理", rows.len())),
                ),
        );
    let mut list = div()
        .id(ElementId::Name("up-gov-scroll".into()))
        .flex()
        .flex_col()
        .flex_1()
        .overflow_y_scroll();
    if rows.is_empty() {
        list = list.child(div().p(t().d(10.)).child(note(
            "没有待处理的。这里只列「上游有新提交」或「本地改过」的**那几条技能** —— 按条算，不按源。",
        )));
    }
    for row in &rows {
        let key = format!("{}/{}", row.source, row.path);
        let on = desk.upstream.inbox.as_deref() == Some(key.as_str());
        // 两个维度都是真的时候说两句：远端动了、本地也动过 —— 那是最需要人看一眼的一档。
        let (chip, danger) = match (row.remote == "changed", row.local == "drift") {
            (true, true) => ("上游有新提交 · 本地也改过", true),
            (true, false) => ("上游有新提交", false),
            _ => ("本地改过", true),
        };
        let (source, path, name) = (row.source.clone(), row.path.clone(), row.name.clone());
        list = list.child(
            div()
                .id(ElementId::Name(format!("up-gov-{}", row.name).into()))
                .flex()
                .flex_col()
                .h(t().d(57.))
                .flex_none()
                .px(t().d(12.))
                .pt(t().d(8.))
                .border_b(t().d(1.))
                .border_color(rgb(t().p.line_soft))
                .overflow_hidden()
                .when(on, |el| el.bg(rgb(t().p.accent_soft)))
                .hover(|el| el.bg(rgb(t().p.hover)))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_baseline()
                        .gap(t().d(8.))
                        .child(div().text_size(t().fs(12.5)).child(name.clone()))
                        .child(
                            div()
                                .text_size(t().fs(10.))
                                .text_color(rgb(if danger { t().p.danger } else { t().p.muted }))
                                .child(chip),
                        ),
                )
                .child(
                    div()
                        .mt(t().d(7.5))
                        .text_size(t().fs(11.))
                        .line_height(t().d(11.))
                        .text_color(rgb(muted()))
                        .child(format!("{source} · {path}")),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.upstream_pick_inbox(source.clone(), path.clone(), cx);
                })),
        );
    }
    changes = changes.child(list);

    let mut detail = div()
        .id(ElementId::Name("up-gov-detail-scroll".into()))
        .flex_1()
        .min_w(t().d(0.))
        .h_full()
        .flex()
        .flex_col()
        .gap(t().d(10.))
        .overflow_y_scroll()
        .px(t().d(22.))
        .py(t().d(18.))
        .child(
            div()
                .text_size(t().fs(17.))
                .child(desk.upstream.inbox.clone().unwrap_or_else(|| String::from("选一条变更"))),
        );
    if let Some(items) = desk.upstream.compared.clone() {
        for item in &items {
            detail = detail.child(diff_hunk(item, cx));
        }
        detail = detail.child(note(
            "adopt 过的才比得动：脚标让引擎知道本地哪个目录对应上游哪个 home。copy 一次的东西没有这一栏。",
        ));
    } else {
        detail = detail.child(note("还没比过。左边选一条，右栏列出逐文件 same / diff / missing。"));
    }
    // F3 三路：保留本地 / 以上游为准（另存一份，原技能不动）/ 先放着。
    if let Some(inbox) = desk.upstream.inbox.clone() {
        let (source, home) = inbox.split_once('/').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or_default();
        let source_save = source.clone();
        let home_save = home.clone();
        detail = detail.child(
            div()
                .flex()
                .items_center()
                .gap(t().d(6.))
                .child(ghost("keep", "保留本地", cx, |this, cx| {
                    this.notify("只把脚标移到远端那一版，正文不动", NoticeKind::Info, cx);
                }))
                .child(ghost("save-alongside", "另存一份", cx, move |this, cx| {
                    this.upstream_save_alongside(source_save.clone(), home_save.clone(), cx)
                }))
                .child(pri("sync-pick", "以上游为准", cx, |this, cx| {
                    this.upstream_op("sync", cx)
                })),
        );
    }
    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_h(t().d(0.))
        .child(source_column(desk, cx, 259.))
        .child(changes)
        .child(detail)
        .into_any_element()
}

fn diff_hunk(item: &ComparedFile, _cx: &mut Context<Desktop>) -> AnyElement {
    let (label, color) = match item.state.as_str() {
        "same" => ("same", muted()),
        "missing" => ("missing（上游没有）", t().p.danger),
        _ => ("与上游不同", text_color()),
    };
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
                        .font_family("JetBrainsMono")
                        .text_size(t().fs(11.))
                        .child(item.path.clone()),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(t().fs(10.5))
                        .text_color(rgb(color))
                        .child(label.to_string()),
                )
                .child(
                    div()
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.faint))
                        .child(format!("{} B", item.size)),
                ),
        )
        .into_any_element()
}

// ── #34：版本选择器（形式②）/ 切换确认层 / 新版本横幅 ──────────────

/// 选择器弹层：分组 稳定 / 预发 / 快照 + 搜索。每行 `{tag, 日期, sha}`，
/// 当前行高亮「当前」、上游最新行标「上游最新」；快照行（main 实时跟着走）
/// 标「不推荐钉」且不挂点击。无 tag 仓 → 退化成一句提示 + 快照行（demo notag 屏）。
fn picker_overlay(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(picker) = desk.upstream.picker.as_ref() else {
        return div().into_any_element();
    };
    let row = desk.upstream.row().cloned();
    let url = desk
        .upstream
        .row_of(&picker.name)
        .map(|r| r.url.clone())
        .unwrap_or_default();
    let cur = row.as_ref().and_then(|r| r.cur.clone());
    let latest = row.as_ref().and_then(|r| r.latest.clone());

    let query = picker.query.read(cx).value().to_string();
    let mut body = div().flex().flex_col().gap(t().d(2.));
    match &picker.tags {
        None => {
            body = body.child(
                div()
                    .py(t().d(18.))
                    .text_size(t().fs(11.5))
                    .text_color(rgb(muted()))
                    .child("tag 清单读着…"),
            );
        }
        Some(tags) if tags.is_empty() => {
            // 无 tag 仓（demo notag 屏）：胶囊已是短哈希；这里说清退路。
            body = body
                .child(
                    div()
                        .py(t().d(10.))
                        .text_size(t().fs(11.5))
                        .text_color(rgb(muted()))
                        .child(
                            "上游不打 tag —— 钉 commit 一样能回滚，只是少了人话门面。\n镜像里现查的提交历史还没进清单；拉镜像后再试。",
                        ),
                )
                .child(snapshot_row());
        }
        Some(tags) => {
            let shown = filter_picker_rows(&query, tags);
            let stable: Vec<&PickerRow> =
                shown.iter().filter(|r| r.kind.as_deref() != Some("pre")).collect();
            let pre: Vec<&PickerRow> =
                shown.iter().filter(|r| r.kind.as_deref() == Some("pre")).collect();
            if shown.is_empty() {
                body = body.child(
                    div()
                        .py(t().d(14.))
                        .text_size(t().fs(11.5))
                        .text_color(rgb(muted()))
                        .child("没对上的版本 —— 换个词搜。"),
                );
            }
            if !stable.is_empty() {
                body = body.child(picker_group_head("稳定版"));
                for t in stable {
                    body = body.child(picker_row(t, cur.as_deref(), latest.as_deref(), cx));
                }
            }
            if !pre.is_empty() {
                body = body.child(picker_group_head("预发"));
                for t in pre {
                    body = body.child(picker_row(t, cur.as_deref(), latest.as_deref(), cx));
                }
            }
            body = body.child(picker_group_head("快照"));
            body = body.child(snapshot_row());
        }
    }

    let err_line = picker.err.as_ref().map(|e| {
        div()
            .text_size(t().fs(11.))
            .text_color(rgb(t().p.danger_fg))
            .child(format!("tag 清单读不到：{e}（版本管理要新内核）"))
    });

    let dialog = div()
        .flex()
        .flex_col()
        .gap(t().d(8.))
        .w(t().d(560.))
        .max_h(t().d(520.))
        .p(t().d(18.))
        .rounded(t().r(12.))
        .bg(rgb(t().p.overlay))
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .shadow_lg()
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(t().d(8.))
                .child(div().text_size(t().fs(13.5)).child("选版本"))
                .child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .overflow_hidden()
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.faint))
                        .font_family("JetBrainsMono")
                        .child(url),
                )
                .child(
                    div()
                        .id("up-picker-close")
                        .text_size(t().fs(12.))
                        .text_color(rgb(t().p.faint))
                        .hover(|el| el.text_color(rgb(text_color())))
                        .child("×")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.upstream_close_picker(cx);
                        })),
                ),
        )
        .child(
            div()
                .h(t().d(28.))
                .child(Input::new(&picker.query).appearance(true)),
        )
        .children(err_line)
        .child(
            div()
                .id(ElementId::Name("up-picker-scroll".into()))
                .flex()
                .flex_col()
                .flex_1()
                .min_h(t().d(0.))
                .overflow_y_scroll()
                .child(body),
        )
        .child(
            div()
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.faint))
                .child("tag 是门面，commit 是锚 —— 切过去 = 镜像 checkout + sources.json 落两行"),
        );
    scrim(dialog)
}

fn picker_group_head(label: &str) -> Div {
    div()
        .pt(t().d(8.))
        .pb(t().d(3.))
        .text_size(t().fs(10.5))
        .text_color(rgb(t().p.faint))
        .child(label.to_string())
}

/// 选择器的一行：`{tag, 日期, sha}` + 当前 / 上游最新 标。当前行点不动。
fn picker_row(
    item: &PickerRow,
    cur: Option<&str>,
    latest: Option<&str>,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    let is_cur = Some(item.t.as_str()) == cur;
    let is_latest = !is_cur && Some(item.t.as_str()) == latest;
    let (tag, sha) = (item.t.clone(), item.sha.clone());
    let row = div()
        .id(ElementId::Name(format!("up-pick-{}", item.t).into()))
        .flex()
        .items_center()
        .gap(t().d(8.))
        .px(t().d(8.))
        .py(t().d(6.))
        .rounded(t().r(6.))
        .text_size(t().fs(11.5))
        .when(is_cur, |el| el.bg(rgb(t().p.accent_soft)))
        .hover(|el| el.bg(rgb(t().p.row_hover)))
        .child(
            div()
                .font_family("JetBrainsMono")
                .text_size(t().fs(11.))
                .min_w(t().d(86.))
                .child(item.t.clone()),
        )
        .child(
            div()
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.faint))
                .min_w(t().d(40.))
                .child(item.date.clone().unwrap_or_default()),
        )
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.faint))
                .font_family("JetBrainsMono")
                .child(item.sha.chars().take(7).collect::<String>()),
        )
        .when(is_cur, |el| {
            el.child(
                div()
                    .text_size(t().fs(10.))
                    .text_color(rgb(t().p.accent_fg))
                    .child("当前 · 钉在这"),
            )
        })
        .when(is_latest, |el| {
            el.child(
                div()
                    .text_size(t().fs(10.))
                    .text_color(rgb(t().p.warn))
                    .child("上游最新"),
            )
        });
    if is_cur {
        row.into_any_element()
    } else {
        row.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.upstream_pick_version(tag.clone(), sha.clone(), cx);
        }))
        .into_any_element()
    }
}

/// 快照行（main 实时跟着走）：永远在清单末尾，标「不推荐钉」，不挂点击。
fn snapshot_row() -> Div {
    div()
        .flex()
        .items_center()
        .gap(t().d(8.))
        .px(t().d(8.))
        .py(t().d(6.))
        .rounded(t().r(6.))
        .text_size(t().fs(11.5))
        .child(
            div()
                .font_family("JetBrainsMono")
                .text_size(t().fs(11.))
                .min_w(t().d(86.))
                .text_color(rgb(t().p.faint))
                .child("main"),
        )
        .child(
            div()
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.faint))
                .min_w(t().d(40.))
                .child("实时"),
        )
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.faint))
                .child("跟着上游走，不推荐钉"),
        )
}

/// #34 切版本确认层：**不可逆动作多走一步** —— 写影响不写「确定吗」。
/// 影响三条（都是本地推导的实话）：已导入不动 / 本地改过只标不覆盖 / 锚从旧换新。
/// 顶部还有一行真 diff 摘要（Desk#75：数字照内核 `/upstream/diff` 回包）：「看完整 diff」
/// 展开文件清单（层内限高可滚）；diff 失败退化成一行小字、不挡切版本；超 500 条底部一行。
fn switch_confirm_overlay(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(confirm) = desk.upstream.switch_confirm.as_ref() else {
        return div().into_any_element();
    };
    let old_anchor = confirm
        .cur_sha
        .as_deref()
        .map(|s| s.chars().take(7).collect::<String>())
        .unwrap_or_else(|| "—".into());
    let new_anchor: String = confirm.pin.chars().take(7).collect();
    let face = confirm.cur_tag.clone().unwrap_or_else(|| "（无门面）".into());

    // #75：整层限高（同 #38 的 `adopt_overlay`：视口 86%）—— 展开清单也长不出窗口。
    // 拿不到窗口尺寸（单测 / headless）时按 800px 窗兑底，仍然有约束。
    let viewport_h = cx
        .with_window(cx.entity_id(), |window, _| window.viewport_size().height.as_f32())
        .unwrap_or(800.);
    let max_dialog_h = viewport_h * SWITCH_DIALOG_VIEWPORT_FRAC;

    let mut dialog = div()
        .flex()
        .flex_col()
        .gap(t().d(9.))
        .w(t().d(460.))
        .max_h(px(max_dialog_h))
        .p(t().d(20.))
        .rounded(t().r(12.))
        .bg(rgb(t().p.overlay))
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .shadow_lg()
        .child(div().text_size(t().fs(13.5)).child(format!("切到 {}", confirm.tag)))
        .child(
            div()
                .text_size(t().fs(11.5))
                .text_color(rgb(muted()))
                .child("镜像 checkout 过去 —— 本地对话马上用这版。看清楚动了什么再切："),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(t().d(5.))
                .px(t().d(10.))
                .py(t().d(9.))
                .rounded(t().r(7.))
                .border(t().d(1.))
                .border_color(rgb(t().p.line_soft))
                .font_family("JetBrainsMono")
                .text_size(t().fs(11.))
                .child(
                    div()
                        .text_color(rgb(t().p.faint))
                        .child(format!("门面 {face} → {}", confirm.tag)),
                )
                .child(
                    div()
                        .text_color(rgb(t().p.faint))
                        .child(format!("锚   {old_anchor} → {new_anchor}")),
                ),
        );

    // #75：摘要一行 + 「看完整 diff」展开区。加载中 / 端点失败都只占这一行，
    // 不挡「切过去」（切版本本身不需要 diff 成功）。
    dialog = dialog.child(diff_summary_row(desk, cx));
    if confirm.diff_open
        && let DiffState::Ready(report) = &confirm.diff
    {
        let list_h = diff_list_max_h(viewport_h);
        let mut list = div()
            .id(ElementId::Name("up-switch-diff".into()))
            .flex()
            .flex_col()
            .min_h(t().d(0.))
            .max_h(t().d(list_h))
            .overflow_y_scroll()
            .rounded(t().r(6.))
            .border(t().d(1.))
            .border_color(rgb(t().p.line_soft));
        list = list.children(report.files.iter().map(|f| diff_file_row(&diff_row(f))));
        dialog = dialog.child(list);
        if let Some(note) = diff_footer(report) {
            dialog = dialog.child(
                div()
                    .text_size(t().fs(10.5))
                    .text_color(rgb(muted()))
                    .child(note),
            );
        }
    }
    dialog = dialog.child(
        div()
            .flex()
            .flex_col()
            .gap(t().d(5.))
            .text_size(t().fs(11.5))
            .child(div().flex().gap(t().d(7.)).child("·").child(
                "已导入的技能不动（adopt 出来的已经是你的）",
            ))
            .child(div().flex().gap(t().d(7.)).child("·").child(
                "本地改过的技能只标「上游已变」，不自动覆盖",
            ))
            .child(div().flex().gap(t().d(7.)).child("·").child(format!(
                "钉的锚从 {old_anchor} 换 {new_anchor}（tag 还是门面）",
            ))),
    );

    // 400 BadTag：引擎回的现有 tag 清单就地展示，让人重选。
    if let Some(bad) = confirm.bad_tags.as_ref() {
        let mut list = div().flex().flex_col().gap(t().d(2.));
        for row in bad {
            let (tag, sha) = (row.t.clone(), row.sha.clone());
            list = list.child(
                div()
                    .id(ElementId::Name(format!("up-badtag-{}", row.t).into()))
                    .flex()
                    .items_center()
                    .gap(t().d(8.))
                    .px(t().d(6.))
                    .py(t().d(4.))
                    .rounded(t().r(5.))
                    .text_size(t().fs(11.))
                    .hover(|el| el.bg(rgb(t().p.row_hover)))
                    .child(div().font_family("JetBrainsMono").child(row.t.clone()))
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.faint))
                            .font_family("JetBrainsMono")
                            .child(row.sha.chars().take(7).collect::<String>()),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        // 就地换目标：拿清单里那行重进确认层。
                        if let Some(confirm) = this.upstream.switch_confirm.take() {
                            let diff_from = confirm.cur_sha.clone();
                            let source = confirm.source.clone();
                            this.upstream.switch_confirm = Some(SwitchConfirm {
                                source: confirm.source,
                                tag: tag.clone(),
                                pin: sha.clone(),
                                cur_tag: confirm.cur_tag,
                                cur_sha: confirm.cur_sha,
                                busy: false,
                                err: None,
                                bad_tags: None,
                                // 目标换了就得重算 diff；展开态保留（人在看清单）。
                                diff: if diff_from.is_some() {
                                    DiffState::Loading
                                } else {
                                    DiffState::NoBase
                                },
                                diff_open: confirm.diff_open,
                            });
                            if let Some(from) = diff_from {
                                this.upstream_start_diff(source, from, sha.clone(), cx);
                            }
                        }
                        cx.notify();
                    })),
            );
        }
        dialog = dialog
            .child(
                div()
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.warn))
                    .child("引擎说这个 tag 不在清单里 —— 现有的这些，点一条换目标："),
            )
            .child(list);
    }

    if let Some(err) = confirm.err.as_ref() {
        dialog = dialog.child(
            div()
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.danger_fg))
                .child(err.clone()),
        );
    }

    dialog = dialog.child(
        div()
            .flex()
            .items_center()
            .justify_end()
            .gap(t().d(8.))
            .mt(t().d(4.))
            .child(ghost("up-switch-cancel", "取消", cx, |this, cx| {
                this.upstream_cancel_switch(cx)
            }))
            .child(if switch_go_enabled(confirm) {
                pri("up-switch-go", "切过去", cx, |this, cx| {
                    this.upstream_do_switch(cx)
                })
            } else {
                pri_off("up-switch-go", "切换中…")
            }),
    );
    scrim(dialog)
}

/// #75：确认层的摘要行（demo `preview7` 的 sw 屏那块 diff 摘要的位置）。
///
/// 一行、定高 18 —— 加载中 / 数字 / 失败三种状态占用同一行高，不跳。
/// 拿到非空清单才在右侧长出「看完整 diff」（次级按钮，和摘要同一行）。
fn diff_summary_row(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(confirm) = desk.upstream.switch_confirm.as_ref() else {
        return div().into_any_element();
    };
    let line = diff_line(&confirm.diff);
    let mut row = div()
        .flex()
        .items_center()
        .gap(t().d(8.))
        .h(t().d(18.))
        .text_size(t().fs(11.5))
        // 失败那行按错误色画；加载 / 数字是 muted。
        .text_color(rgb(if line.is_error() { t().p.danger_fg } else { muted() }));
    row = match &line {
        DiffLine::Loading => row
            .text_color(rgb(muted()))
            .child(line.text())
            // 一行骨架：静止的短条，占位而不刷屏（GPUI 里不为一行动画起帧）。
            .child(
                div()
                    .w(t().d(96.))
                    .h(t().d(7.))
                    .rounded(t().r(3.5))
                    .bg(rgb(t().p.hover)),
            ),
        DiffLine::Numbers { added, deleted, files } => row
            .font_family("JetBrainsMono")
            .child(
                div()
                    .text_color(rgb(t().p.ok))
                    .child(format!("+{added}")),
            )
            .child(
                div()
                    .text_color(rgb(t().p.danger_fg))
                    .child(format!("−{deleted}")),
            )
            .child(
                div()
                    .text_color(rgb(muted()))
                    .child(format!("· {files} 个文件")),
            ),
        // 一行小字：**只换掉摘要**，不挡「切过去」。颜色由 `is_error()` 定（见函数开头）。
        DiffLine::Failed(_) | DiffLine::NoBase => row.child(line.text()),
    };
    if diff_toggle_visible(confirm) {
        let open = confirm.diff_open;
        row = row.child(div().flex_1()).child(
            Button::new("up-diff-toggle")
                .ghost()
                .small()
                .compact()
                .label(if open { "收起 diff" } else { "看完整 diff" })
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if let Some(confirm) = this.upstream.switch_confirm.as_mut() {
                        confirm.diff_open = !confirm.diff_open;
                    }
                    cx.notify();
                })),
        );
    }
    row.into_any_element()
}

/// #75：清单一行 —— `state 标记 + path + +N −N`。
/// added 绿点 / deleted 红点 / modified 灰点；二进制行写「二进制」、不带行数。
fn diff_file_row(row: &DiffRow) -> AnyElement {
    let dot = match row.mark {
        DiffMark::Added => t().p.ok,
        DiffMark::Deleted => t().p.danger,
        DiffMark::Modified => t().p.faint,
    };
    div()
        .flex()
        .items_center()
        .gap(t().d(8.))
        .px(t().d(8.))
        .py(t().d(3.))
        .font_family("JetBrainsMono")
        .text_size(t().fs(10.5))
        .child(
            div()
                .w(t().d(6.))
                .h(t().d(6.))
                .flex_none()
                .rounded(t().r(3.))
                .bg(rgb(dot)),
        )
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .overflow_hidden()
                .text_color(rgb(text_color()))
                .child(row.path.clone()),
        )
        .children(row.added.clone().map(|n| {
            div()
                .flex_none()
                .text_color(rgb(t().p.ok))
                .child(n)
        }))
        .children(row.deleted.clone().map(|n| {
            div()
                .flex_none()
                .text_color(rgb(t().p.danger_fg))
                .child(n)
        }))
        .children(row.binary_label.map(|label| {
            div()
                .flex_none()
                .text_color(rgb(muted()))
                .child(label)
        }))
        .into_any_element()
}

/// #34 新版本横幅（demo notify 屏）：`<源> 有新版本 <tag> · 落后 N` + 三出口。
/// 看看（跳选择器）/ 稍后（下次 check 再提）/ 跳过此版（这个版本不再提醒）。
fn version_banner(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(overview) = desk.upstream.overview.as_ref() else {
        return div().into_any_element();
    };
    let Some((source, latest, behind)) =
        pick_banner(&overview.sources, &desk.upstream.skip, &desk.upstream.dismissed)
    else {
        return div().into_any_element();
    };
    let src = source.clone();
    div()
        .id("up-version-banner")
        .mx(t().d(22.))
        .mt(t().d(10.))
        .px(t().d(12.))
        .py(t().d(8.))
        .rounded(t().r(8.))
        .border(t().d(1.))
        .border_color(rgb(t().p.warn))
        .bg(rgb(t().p.warn_soft))
        .flex()
        .items_center()
        .gap(t().d(10.))
        .child(
            div()
                .w(t().d(7.))
                .h(t().d(7.))
                .rounded(t().r(3.5))
                .bg(rgb(t().p.warn))
                .flex_none(),
        )
        .child(
            div()
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.warn))
                .child(format!("{src} 有新版本 {latest} · 落后 {behind}")),
        )
        .child(div().flex_1())
        .child(
            Button::new("up-banner-see")
                .ghost()
                .small()
                .compact()
                .label("看看")
                .on_click({
                    let src = source.clone();
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        // 看看 = 跳到那个源 + 开选择器（要看正文得再点；这里给最近的入口）。
                        this.upstream_select_source(src.clone(), cx);
                        cx.notify();
                    })
                }),
        )
        .child(
            Button::new("up-banner-later")
                .ghost()
                .small()
                .compact()
                .label("稍后")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.upstream_later_version(cx);
                })),
        )
        .child(
            Button::new("up-banner-skip")
                .ghost()
                .small()
                .compact()
                .label("跳过此版")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.upstream_skip_version(cx);
                })),
        )
        .into_any_element()
}

/// A2 的确认层：照 `render_confirm` 的 420 宽 + scrim + 右对齐两颗。
/// 里面把「落到哪个目录、脚标是什么、会落几个文件」讲清楚。
/// #38：多两块 —— 历史一行（tree 回包）与邻居段（adopt 回包，只报不代做）。
fn adopt_overlay(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(adopt) = desk.upstream.adopt.as_ref() else {
        return div().into_any_element();
    };
    let files = if adopt.files.is_empty() {
        String::from("（文件清单没拿到，照样能导）")
    } else {
        adopt.files.join(" · ")
    };
    // 整层最大高度 ≈ 视口的 86%（`AppContext::with_window` 拿当前窗口的视口尺寸；
    // 拿不到 —— 单测 / headless —— 就按 800px 窗的常见值兑底，仍然有约束）。
    // 没有这层约束时 21 条邻居能把按钮顶出窗口外（见本函数中部注释）。
    let max_dialog_h = cx
        .with_window(cx.entity_id(), |window, _| {
            window.viewport_size().height.as_f32() * 0.86
        })
        .unwrap_or(688.);
    let mut dialog = div()
        .flex()
        .flex_col()
        .gap(t().d(10.))
        .w(t().d(420.))
        .max_h(px(max_dialog_h))
        .p(t().d(20.))
        .rounded(t().r(12.))
        .bg(rgb(t().p.overlay))
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .shadow_lg()
        .child(
            div()
                .text_size(t().fs(13.5))
                .text_color(rgb(text_color()))
                .child(format!("导入 {}？", adopt.name)),
        )
        .child(
            div()
                .text_size(t().fs(12.))
                .line_height(t().d(18.))
                .text_color(rgb(t().p.text_2))
                .child(format!(
                    "会落到技能仓根的 {}/ ，并把脚标写进它的 nous.json。导入后停在「未发布」—— 要自己点发布才进别人的视野。",
                    adopt.name
                )),
        )
        .child(kv("来源", &format!("{} · {}", adopt.source, adopt.path)))
        .child(kv("文件", &files));
    if let Some(line) = license_line(adopt.license.as_deref()) {
        dialog = dialog.child(license_row(&line));
    }
    // #38：历史一行。空历史 / 老引擎没字段 → 不画；muted 色，不黄不红
    // （只是提醒不是警告，防重复导入不自知）。只在确认层出现，不向列表蔓延。
    if let Some((key, value)) = adopt_history_copy(&adopt.history) {
        dialog = dialog.child(
            div()
                .flex()
                .gap(t().d(12.))
                .text_size(t().fs(12.))
                .child(
                    div()
                        .w(t().d(56.))
                        .flex_none()
                        .text_color(rgb(muted()))
                        .child(key),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .text_color(rgb(muted()))
                        .child(value),
                ),
        );
    }
    if let Some(err) = adopt.err.as_ref() {
        dialog = dialog.child(
            div()
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.danger_fg))
                .child(err.clone()),
        );
    }
    // #38：邻居段 —— adopt 回包里有缺的（`present:false`）才出现，复用确认层影响
    // 清单的形状。第一条已落仓；这里只报不代做，「一起导入（N）」逐条走既有腿，
    // 失败就地标出哪条没成，不整段回滚。
    //
    // 真机教训（ask-matt，21 条缺失邻居）：邻居段逐条平铺会把确认层撑出窗口，
    // 底下两颗按钮全被顶出去且窗口不可滚 —— 按钮谁都点不着。修法分三层：
    // ① 对话框整体 max_h ≈ 视口 86%（见函数开头）；② 邻居行 + 批量结果行
    // 收进一个 **有上限（≈240 逻辑像素）、可滚** 的容器，滚走的部分带稳定 id
    //（`adopt-neighbors`）让滚动状态有处安放；③ 表头与按钮区留在滚动区外，
    // 永远看得见、永远点得着。错误行也在滚动区内 —— 它和邻居一样是可变长内容。
    if let Some(miss) = adopt.neighbors.as_ref() {
        let n = miss.len();
        let all_label = if adopt.batch_running {
            String::from("导入中…")
        } else {
            format!("一起导入（{n}）")
        };
        let mut scroll = div()
            .id(ElementId::Name("adopt-neighbors".into()))
            .flex()
            .flex_col()
            .flex_1()
            .min_h(t().d(0.))
            .max_h(t().d(ADOPT_NEIGHBORS_MAX_H))
            .overflow_y_scroll()
            .gap(t().d(4.));
        if let Some(err) = adopt.err.as_ref() {
            scroll = scroll.child(
                div()
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.danger_fg))
                    .child(err.clone()),
            );
        }
        scroll = scroll
            .children(miss.iter().map(|nb| {
                div()
                    .flex()
                    .items_center()
                    .gap(t().d(8.))
                    .text_size(t().fs(11.))
                    .text_color(rgb(text_color()))
                    .child(
                        div()
                            .font_family("JetBrainsMono")
                            .text_size(t().fs(10.5))
                            .child(nb.skill.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .text_color(rgb(muted()))
                            .child(String::from("缺 · 正文里引用了它")),
                    )
            }))
            .children(adopt.batch.iter().map(batch_line));
        dialog = dialog
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(t().d(0.))
                    .gap(t().d(4.))
                    .p(t().d(10.))
                    .rounded(t().r(6.))
                    .bg(rgb(t().p.hover))
                    .child(
                        div()
                            .text_size(t().fs(11.5))
                            .text_color(rgb(text_color()))
                            .child(String::from("这条引用的上游邻居（你的仓里还没有）")),
                    )
                    .child(scroll),
            )
            // 「只导这条」永远是主按钮（票面：默认主按钮不变 —— 只报不代做）：
            // 关确认层收尾，批量跑完照样能关。次按钮 ghost 才是「一起导入（N）」。
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(t().d(8.))
                    .child(ghost("adopt-all", &all_label, cx, |this, cx| {
                        this.upstream_adopt_neighbors(cx)
                    }))
                    .child(pri(
                        "adopt-done",
                        "只导这条",
                        cx,
                        |this, cx| this.upstream_cancel_adopt(cx),
                    )),
            );
    } else {
        dialog = dialog.child(
            div()
                .flex()
                .justify_end()
                .gap(t().d(8.))
                .child(ghost("adopt-no", "取消", cx, |this, cx| this.upstream_cancel_adopt(cx)))
                .child(pri(
                    "adopt-yes",
                    if adopt.busy { "导入中…" } else { "导入" },
                    cx,
                    |this, cx| this.upstream_do_adopt(cx),
                )),
        );
    }
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(0x00000066))
        .child(dialog)
        .into_any_element()
}

/// #38：邻居段里「一起导入」的逐条结果行（和 B2 结果单同一套口径，紧凑版：
/// 状态色文字代替方框，确认层里不占两行）。
fn batch_line(row: &BatchRow) -> Div {
    let color = match row.state {
        "fail" => t().p.danger,
        "ok" => t().p.accent,
        _ => t().p.muted,
    };
    div()
        .flex()
        .items_center()
        .gap(t().d(8.))
        .text_size(t().fs(10.5))
        .child(
            div()
                .font_family("JetBrainsMono")
                .text_color(rgb(text_color()))
                .child(row.home.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .text_color(rgb(color))
                .child(row.detail.clone()),
        )
}

/// 名字的规矩和内核 `clean_name` 一条不差（小写字母开头、≤32、只认小写/数字/`.`/`_`/`-`）。
/// 在这里先拦一次，比让人等一次 400 好 —— 但**内核仍然说了算**，这只是一份镜像。
fn name_problem(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return Some("名字还空着 —— 或者留空点「先看货」，我按地址给你取一个".into());
    }
    let ok = name.len() <= 32
        && name.as_bytes()[0].is_ascii_lowercase()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'));
    (!ok).then(|| {
        format!(
            "名字只认小写字母、数字、点、下划线、连字符（≤32 字，首字得是小写字母）：{name}"
        )
    })
}

/// 从地址推一个能用的源名：`https://github.com/owner/repo` → `repo`；
/// 撞了已有的源就退成 `owner-repo`，还撞就 `repo-2`、`repo-3`……
fn derive_name(url: &str, taken: &[String]) -> String {
    let clean = url.trim().trim_end_matches('/');
    let clean = clean.strip_suffix(".git").unwrap_or(clean);
    // `git@host:owner/repo` 里冒号也是分隔；统一成 `/` 再取尾两段。
    let flat = clean.replace(':', "/");
    let mut seg: Vec<&str> = flat
        .split('/')
        .filter(|s| !s.is_empty() && *s != "https" && *s != "http" && *s != "ssh" && *s != "git")
        .collect();
    let repo = seg.pop().unwrap_or("");
    let owner = seg.pop().unwrap_or("");
    let tidy = |s: &str| -> String {
        let t: String = s
            .chars()
            .map(|c| {
                let c = c.to_ascii_lowercase();
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let t = t.trim_matches('-').to_string();
        if t.is_empty() {
            return t;
        }
        // 首字必须是小写字母（内核 `clean_name` 卡的就是这一条），数字开头也得补个前缀。
        match t.chars().next() {
            Some(c) if c.is_ascii_lowercase() => {}
            _ => return format!("s-{t}"),
        }
        t
    };
    let mut base = tidy(repo);
    if base.is_empty() {
        base = String::from("source");
    }
    let free = |n: &str| !taken.iter().any(|t| t == n);
    if free(&base) {
        return base;
    }
    let with_owner = tidy(&format!("{owner}-{repo}"));
    if !with_owner.is_empty() && free(&with_owner) {
        return with_owner;
    }
    for i in 2..100 {
        let cand = format!("{base}-{i}");
        if free(&cand) {
            return cand;
        }
    }
    base
}

// ── 订阅导入 / 导出：纯逻辑（好测，不碰网络、不碰 gpui）────────────────────

/// 导出一段文本：格式**就是** sources.json（`{v, sources:[...]}`），不发明第二种。
/// 每条只带 name / url / branch / prefix / version —— token、头像本来就不在 sources.json 里。
pub(crate) fn export_text(sources: &[Source]) -> String {
    #[derive(serde::Serialize)]
    struct Doc<'a> {
        v: u32,
        sources: &'a [Source],
    }
    serde_json::to_string_pretty(&Doc { v: 1, sources })
        .unwrap_or_else(|_| String::from("{\n  \"v\": 1,\n  \"sources\": []\n}"))
}

/// 把一段文本解析成订阅列表。格式 = sources.json；也认裸数组和单条对象（手写 / 从别处贴）。
/// 空文本 → 空表（不是错误）。解析失败尽量指到「哪一条」；不认识的字段走 `extra` 原样收着。
pub(crate) fn parse_import(text: &str) -> Result<Vec<Source>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let value: serde_json::Value = serde_json::from_str(trimmed)
        .map_err(|e| format!("JSON 解析失败：{e}"))?;
    let array = match value {
        serde_json::Value::Array(a) => a,
        serde_json::Value::Object(map) => {
            if let Some(serde_json::Value::Array(a)) = map.get("sources") {
                a.clone()
            } else if map.contains_key("name") && map.contains_key("url") {
                // 单条源对象，也认。
                vec![serde_json::Value::Object(map)]
            } else {
                return Err(String::from("这段不像 sources.json：缺 `sources` 数组"));
            }
        }
        _ => return Err(String::from("这段不像 sources.json：顶层应是数组或对象")),
    };
    let mut out = Vec::with_capacity(array.len());
    for (i, item) in array.into_iter().enumerate() {
        let n = i + 1;
        let source: Source = serde_json::from_value(item)
            .map_err(|e| format!("第 {n} 个源不对：{e}"))?;
        if source.name.trim().is_empty() {
            return Err(format!("第 {n} 个源缺名字（name）"));
        }
        if source.url.trim().is_empty() {
            return Err(format!("第 {n} 个源缺地址（url）"));
        }
        out.push(source);
    }
    Ok(out)
}

/// 一条导入候选和现有表比对出来的四态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MergeVerdict {
    /// `+` 新名字，可导入。
    New,
    /// `=` 已在、url + pin 都一致，跳过。
    Same,
    /// `≠` 已在、url 一样但 pin 不同，跳过（先删再导才覆盖）。
    Differs,
    /// `!` 名字被占但 url 不同，跳过。
    NameTaken,
}

impl MergeVerdict {
    pub(crate) fn mark(self) -> &'static str {
        match self {
            MergeVerdict::New => "+",
            MergeVerdict::Same => "=",
            MergeVerdict::Differs => "≠",
            MergeVerdict::NameTaken => "!",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct MergeItem {
    pub(crate) name: String,
    pub(crate) verdict: MergeVerdict,
    pub(crate) note: String,
    pub(crate) source: Source,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct MergePlan {
    pub(crate) items: Vec<MergeItem>,
    pub(crate) add: usize,
    pub(crate) skip: usize,
}

/// 合并计划：**只加不改** —— 同名的一律跳过，不管 pin 一不一样（预览里标出来，
/// 让用户自己决定要不要先删再导）。纯函数：现有表 + 导入表 → 逐条判断 + 新增/跳过计数。
pub(crate) fn plan_import(existing: &[Source], incoming: Vec<Source>) -> MergePlan {
    let mut plan = MergePlan::default();
    let mut seen: Vec<String> = Vec::new();
    for source in incoming {
        // 导入文本内部就重名：名字是主键，只认第一条。
        if seen.contains(&source.name) {
            plan.items.push(MergeItem {
                note: String::from("导入文本里重名，跳过"),
                name: source.name.clone(),
                verdict: MergeVerdict::NameTaken,
                source,
            });
            plan.skip += 1;
            continue;
        }
        seen.push(source.name.clone());
        let verdict = match existing.iter().find(|s| s.name == source.name) {
            None => MergeVerdict::New,
            Some(cur) => {
                if cur.url.trim() != source.url.trim() {
                    MergeVerdict::NameTaken
                } else if commit_of(cur) == commit_of(&source) {
                    MergeVerdict::Same
                } else {
                    MergeVerdict::Differs
                }
            }
        };
        let note = match verdict {
            MergeVerdict::New => String::from("可导入"),
            MergeVerdict::Same => String::from("已存在且一致，跳过"),
            MergeVerdict::Differs => String::from("已存在但版本不同，跳过（要覆盖先删再导）"),
            MergeVerdict::NameTaken => String::from("名字被占用（地址不同），跳过"),
        };
        match verdict {
            MergeVerdict::New => plan.add += 1,
            _ => plan.skip += 1,
        }
        plan.items.push(MergeItem {
            name: source.name.clone(),
            verdict,
            note,
            source,
        });
    }
    plan
}

/// 一条源「认的 commit」（没 pin 就是 None）。比较用。
fn commit_of(s: &Source) -> Option<&str> {
    s.version.as_ref().map(|v| v.commit.trim())
}

/// 把计划里 `New` 的那些并进现有表（同名已在的再挡一道，防并发下重名）。
fn merge_sources(existing: &[Source], plan: &MergePlan) -> Vec<Source> {
    let mut all: Vec<Source> = existing.to_vec();
    for item in &plan.items {
        if item.verdict == MergeVerdict::New && !all.iter().any(|s| s.name == item.source.name) {
            all.push(item.source.clone());
        }
    }
    all
}

/// E2 的「添加订阅」：先看货再订。表单在右栏，货在下面。
/// 凭证那一格（Nous#33）：下拉 = 匿名（默认）/ 现有的 credential 包（过期、缺值的
/// 露出来但灰掉）/ ＋ 新建一个凭证包…（跳元素页）。
///
/// **不是 `Input`**：填值的入口只有一个 —— 元素页。这里只挑现成的包，
/// 不在订阅页造第二个填 token 的框（票面的红线）。
///
/// 选中一颗后，地址域在凭证库里没有组时就地提示「为 <host> 新建一组」→ 跳元素页
/// （引擎按「组名 = 域」校验，挂错组 = mismatch 标红，不替用户搬）。
fn credential_field(desk: &Desktop, form: &AddForm, cx: &mut Context<Desktop>) -> AnyElement {
    let picks = credential_picks(desk.elements_state.data.as_ref());
    let selected = form.credential.as_deref();
    let mut col = div()
        .flex()
        .flex_col()
        .gap(t().d(5.))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(t().d(6.))
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.text_2))
                .child("凭证")
                .child(
                    div()
                        .text_size(t().fs(10.))
                        .text_color(rgb(t().p.faint))
                        .child("从元素页的凭证包里挑；不选 = 匿名"),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(t().d(6.))
                .children(
                    picks
                        .iter()
                        .map(|pick| {
                            credential_chip(
                                pick,
                                selected,
                                |this, cx| {
                                    if let Some(form) = this.upstream.add.as_mut() {
                                        form.credential = None;
                                    }
                                    cx.notify();
                                },
                                |id, this, cx| {
                                    if let Some(form) = this.upstream.add.as_mut() {
                                        form.credential = Some(id.to_string());
                                    }
                                    cx.notify();
                                },
                                cx,
                            )
                        })
                        .collect::<Vec<_>>(),
                ),
        )
        // 没有现成的可用（或库里干脆没有凭证包）时，尾行永远给一个
        // 「＋ 新建一个凭证包…」——跳元素页新建，不在订阅页内嵌输入框。
        .child(
            div()
                .id("up-cred-new")
                .h(t().d(26.))
                .flex()
                .items_center()
                .gap(t().d(4.))
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.accent))
                .hover(|el| el.text_color(rgb(text_color())))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.go_elements_new_credential(window, cx);
                }))
                .child("＋ 新建一个凭证包…"),
        );
    // 域提示：这颗包所在的域在元素库里还没有组时，就地给一条「建组」的口子。
    // 组名 = 域是引擎校验的（挂错组 mismatch 标红），这里只看「有没有同名组」，不自己判对错。
    // 票面：**地址的域**在凭证库里没有组时就地提示「为 <host> 新建一组」→ 跳元素页。
    // 组名 = 域是引擎校验的；这里只看「有没有同名组」，不判对错。ssh / 裸路径没有域
    //（`host_of_url` = None）就不提示 —— 不猜。
    let url_host = host_of_url(form.url.read(cx).value().trim());
    if let Some(host) = url_host {
        let has_group = desk
            .elements_state
            .data
            .as_ref()
            .is_some_and(|d| d.groups.iter().any(|g| g.name() == host));
        if !has_group {
            col = col
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(t().d(6.))
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.warn))
                        .child(format!("为 {host} 新建一组？凭证库里还没有叫「{host}」的组"))
                        .child(
                            div()
                                .id("up-add-cred-group")
                                .text_color(rgb(t().p.accent))
                                .hover(|el| el.text_color(rgb(text_color())))
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.go_elements_new_group(window, cx);
                                }))
                                .child("去元素页建一组 ›"),
                        ),
                );
        }
    }
    col.into_any_element()
}

/// 一颗凭证 chip。选中 = 强调色底；过期 / 缺值（引擎现算）= 灰但露出（看得见才想得起来去补）
///
/// `set_anon` / `set_pkg` 是点下去的动作（拿 `cx` 的事交给调用方 —— 这里只摆形状）。
fn credential_chip(
    pick: &CredentialPick,
    selected: Option<&str>,
    set_anon: impl Fn(&mut Desktop, &mut Context<Desktop>) + Clone + 'static,
    set_pkg: impl Fn(&str, &mut Desktop, &mut Context<Desktop>) + 'static,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    let CredentialPick::Package { id, label, state, usable } = pick else {
        let on = selected.is_none();
        let set_anon = set_anon.clone();
        return div()
            .id("up-cred-anon")
            .px(t().d(9.))
            .h(t().d(26.))
            .flex()
            .items_center()
            .rounded(t().r(5.))
            .text_size(t().fs(11.))
            .text_color(rgb(if on { t().p.accent_fg } else { t().p.text_2 }))
            .when(on, |el| el.bg(rgb(t().p.accent_soft)))
            .hover(|el| el.bg(rgb(if on { t().p.accent_soft_hover } else { t().p.hover })))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| set_anon(this, cx)))
            .child("匿名（默认）")
            .into_any_element();
    };
    let on = selected == Some(id.as_str());
    let dim = !*usable;
    let mut chip = div()
        .id(ElementId::Name(format!("up-cred-{id}").into()))
        .px(t().d(9.))
        .h(t().d(26.))
        .flex()
        .items_center()
        .gap(t().d(6.))
        .rounded(t().r(5.))
        .text_size(t().fs(11.))
        .text_color(rgb(if on {
            t().p.accent_fg
        } else if dim {
            t().p.faint
        } else {
            t().p.text_2
        }))
        .when(on, |el| el.bg(rgb(t().p.accent_soft)))
        .hover(|el| el.bg(rgb(if on { t().p.accent_soft_hover } else { t().p.hover })));
    if !dim {
        let id = id.clone();
        let set_pkg = set_pkg;
        chip = chip.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| set_pkg(&id, this, cx)));
    }
    chip = chip
        .child(format!("{label}（{id}）"))
        .when_some(
            state
                .as_ref()
                .map(|s| cred_state_label(s))
                .filter(|s| !s.is_empty()),
            |el, s| el.child(div().text_size(t().fs(9.5)).text_color(rgb(t().p.faint)).child(s)),
        );
    chip.into_any_element()
}

/// 引擎给的就绪档位 → chip 尾巴上那一小字。没回 `credential` 块 = 空（不画不猜）。
fn cred_state_label(state: &str) -> String {
    match state {
        "ready" => "就绪".into(),
        "missing" => "缺值".into(),
        other => other.to_string(),
    }
}

fn add_overlay(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(form) = desk.upstream.add.as_ref() else {
        return div().into_any_element();
    };
    let field = |label: &str, input: AnyElement| {
        div()
            .flex()
            .flex_col()
            .gap(t().d(5.))
            .child(
                div()
                    .text_size(t().fs(11.5))
                    .text_color(rgb(t().p.text_2))
                    .child(label.to_string()),
            )
            .child(input)
            .into_any_element()
    };
    let mut dialog = div()
        .flex()
        .flex_col()
        .gap(t().d(10.))
        .w(t().d(560.))
        .p(t().d(20.))
        .rounded(t().r(12.))
        .bg(rgb(t().p.overlay))
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .shadow_lg()
        .child(
            div()
                .text_size(t().fs(13.5))
                .child("添加订阅"),
        )
        .child(
            div()
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.muted))
                .child("订阅 = 一个仓，不是一个技能。先看货再订：这一步不写 sources.json、不留镜像。"),
        )
        .child(field(
            "仓库地址",
            div()
                .h(t().d(31.))
                .child(Input::new(&form.url).appearance(true))
                .into_any_element(),
        ))
        .child(
            div()
                .flex()
                .gap(t().d(8.))
                .child(
                    div()
                        .flex_1()
                        .child(field(
                            "名字（留空按地址取）",
                            div()
                                .h(t().d(31.))
                                .child(Input::new(&form.name).appearance(true))
                                .into_any_element(),
                        )),
                )
                .child(
                    div()
                        .flex_1()
                        .child(field(
                            "分支",
                            div()
                                .h(t().d(31.))
                                .child(Input::new(&form.branch).appearance(true))
                                .into_any_element(),
                        )),
                )
                .child(
                    div()
                        .flex_1()
                        .child(field(
                            "子目录（可空）",
                            div()
                                .h(t().d(31.))
                                .child(Input::new(&form.prefix).appearance(true))
                                .into_any_element(),
                        )),
                ),
        )
        // 凭证一格（Nous#33）：引用元素页里的一颗包，不在这里填值。
        .child(credential_field(desk, form, cx));
    if let Some(preview) = form.preview.as_ref() {
        // #30：看货区带 40 头像 —— 订之前就认出这是谁的仓（E2）。
        let owner = owner_of(form.url.read(cx).value().trim());
        dialog = dialog
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(t().d(10.))
                    .child(avatar_tile(desk, owner.as_deref(), 40.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .text_size(t().fs(12.))
                            .child(format!(
                                "看货 · {} 条含 SKILL.md 的目录 · {} · {}",
                                preview.entries,
                                format_bytes(preview.bytes),
                                preview.head.get(..7).unwrap_or(&preview.head)
                            )),
                    ),
            )
            .child(code_block(&preview.homes.iter().take(8).map(|h| {
                format!("{}  ({} 个文件)", h.home, h.files)
            }).collect::<Vec<_>>().join("\n")));
    }
    if let Some(err) = form.err.as_ref() {
        dialog = dialog.child(
            div()
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.danger_fg))
                .child(err.clone()),
        );
    }
    // 底下那行先说「还差什么」，再摆按钮：红了才知道下一步点哪儿。
    let name_now = form.name.read(cx).value().trim().to_string();
    let problem = name_problem(&name_now);
    let seen = form.preview.is_some();
    let hint: Option<String> = if form.busy {
        Some("正在问仓库……".into())
    } else if let Some(p) = problem {
        Some(p)
    } else if !seen {
        Some("还没看货 —— 点「先看货」，确认条数和名字对不对，再订".into())
    } else if desk
        .upstream
        .sources
        .as_ref()
        .is_some_and(|v| v.iter().any(|s| s.name == name_now))
    {
        Some(format!("已经有叫「{name_now}」的源了 —— 换个名字"))
    } else {
        None
    };
    let ready = hint.is_none();
    dialog = dialog.child(
        div()
            .flex()
            .items_center()
            .gap(t().d(8.))
            .child(
                div()
                    .flex_1()
                    .min_w(t().d(0.))
                    .text_size(t().fs(11.))
                    .text_color(rgb(if ready { t().p.muted } else { t().p.danger_fg }))
                    .child(hint.unwrap_or_default()),
            )
            .child(ghost("add-no", "取消", cx, |this, cx| this.upstream_close_add(cx)))
            .child(preview_btn(form.busy, cx))
            .child(if ready {
                pri("add-yes", "订阅", cx, |this, cx| this.upstream_do_add(cx))
            } else {
                pri_off("add-yes", "订阅")
            }),
    );
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(0x00000066))
        .child(dialog)
        .into_any_element()
}

/// 「先看货」这颗要 `window`（`InputState` 的读值不需要，但按钮的 listener 拿得到），
/// 所以单独写一颗，不复用不带宽度的 `ghost`。
fn preview_btn(busy: bool, cx: &mut Context<Desktop>) -> AnyElement {
    div()
        .id("up-add-preview")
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
        .hover(|h| h.bg(rgb(t().p.hover)))
        .child(if busy { "正在看…" } else { "先看货" })
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.upstream_preview_add(cx);
        }))
        .into_any_element()
}

// ── F1 / F2 的两块浮层 ────────────────────────────────────────

/// 导出层：只读文本框 + 复制 / 关闭。
fn export_overlay(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(view) = desk.upstream.export.as_ref() else {
        return div().into_any_element();
    };
    let count = desk.upstream.sources.as_ref().map(|s| s.len()).unwrap_or(0);
    let dialog = div()
        .flex()
        .flex_col()
        .gap(t().d(10.))
        .w(t().d(560.))
        .p(t().d(20.))
        .rounded(t().r(12.))
        .bg(rgb(t().p.overlay))
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .shadow_lg()
        .child(div().text_size(t().fs(13.5)).child("导出订阅"))
        .child(
            div()
                .text_size(t().fs(11.5))
                .line_height(t().d(18.))
                .text_color(rgb(t().p.muted))
                .child(format!(
                    "这是 {count} 个源的订阅表，格式就是 sources.json：name + url + 各自钉的 commit（pin 了才有）+ 子目录。不含 token、不含头像。已自动复制到剪贴板。"
                )),
        )
        .child(
            div()
                .h(t().d(220.))
                .rounded(t().r(7.))
                .border(t().d(1.))
                .border_color(rgb(t().p.line_soft))
                .child(
                    Textarea::new(&view.boxed)
                        .readonly(true)
                        .size_full()
                        .font_family("JetBrainsMono"),
                ),
        )
        .child(
            div()
                .flex()
                .justify_end()
                .gap(t().d(8.))
                .child(ghost("export-close", "关闭", cx, |this, cx| {
                    this.upstream_close_export(cx)
                }))
                .child(pri("export-copy", "复制", cx, |this, cx| {
                    this.upstream_copy_export(cx)
                })),
        );
    scrim(dialog)
}

/// 导入层：粘贴 → 解析 → 预览。点「导入」再开一道确认浮层。
fn import_overlay(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(view) = desk.upstream.import.as_ref() else {
        return div().into_any_element();
    };
    if view.confirming {
        return import_confirm_dialog(desk, cx);
    }
    let mut dialog = div()
        .flex()
        .flex_col()
        .gap(t().d(10.))
        .w(t().d(600.))
        .p(t().d(20.))
        .rounded(t().r(12.))
        .bg(rgb(t().p.overlay))
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .shadow_lg()
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(8.))
                .child(div().text_size(t().fs(13.5)).child("导入订阅"))
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(t().fs(11.))
                        .text_color(rgb(t().p.muted))
                        .child("只加不改：同名的一律跳过"),
                ),
        )
        .child(
            div()
                .text_size(t().fs(11.5))
                .line_height(t().d(18.))
                .text_color(rgb(t().p.muted))
                .child("把同事给的文本粘进来（就是 sources.json 那段），点「解析」。解析出的是预览，确认了才写盘。"),
        )
        .child(
            div()
                .h(t().d(160.))
                .rounded(t().r(7.))
                .border(t().d(1.))
                .border_color(rgb(t().p.line_soft))
                .child(Textarea::new(&view.text).size_full().font_family("JetBrainsMono")),
        );
    if let Some(err) = view.err.as_ref() {
        dialog = dialog.child(
            div()
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.danger_fg))
                .child(err.clone()),
        );
    }
    if let Some(plan) = view.plan.as_ref() {
        dialog = dialog.child(import_preview(plan));
    }
    let (add, skip) = view.plan.as_ref().map(|p| (p.add, p.skip)).unwrap_or((0, 0));
    let summary = match view.plan.as_ref() {
        None => String::from("还没解析"),
        Some(_) if add == 0 => String::from("没有可导入的源"),
        Some(_) => format!("将新增 {add} 个 · 跳过 {skip} 个"),
    };
    let ready = add > 0 && !view.busy;
    dialog = dialog.child(
        div()
            .flex()
            .items_center()
            .gap(t().d(8.))
            .child(
                div()
                    .flex_1()
                    .min_w(t().d(0.))
                    .text_size(t().fs(11.5))
                    .text_color(rgb(t().p.text_2))
                    .child(summary),
            )
            .child(ghost("import-no", "取消", cx, |this, cx| {
                this.upstream_close_import(cx)
            }))
            .child(pri("import-parse", "解析", cx, |this, cx| {
                this.upstream_parse_import(cx)
            }))
            .child(if ready {
                pri("import-yes", "导入", cx, |this, cx| {
                    this.upstream_ask_import(cx)
                })
            } else {
                pri_off("import-yes", "导入")
            }),
    );
    scrim(dialog)
}

fn import_preview(plan: &MergePlan) -> AnyElement {
    let mut list = div()
        .id(ElementId::Name("up-import-preview".into()))
        .flex()
        .flex_col()
        .gap(t().d(3.))
        .max_h(t().d(180.))
        .overflow_y_scroll()
        .child(
            div()
                .text_size(t().fs(11.))
                .text_color(rgb(muted()))
                .child("逐条预览：+ 新增 / = 一致跳过 / ≠ 版本不同跳过 / ! 名字被占用"),
        );
    for item in &plan.items {
        let highlight = item.verdict == MergeVerdict::New;
        list = list.child(
            div()
                .flex()
                .items_baseline()
                .gap(t().d(8.))
                .px(t().d(8.))
                .py(t().d(4.))
                .rounded(t().r(5.))
                .when(highlight, |el| el.bg(rgb(t().p.accent_soft)))
                .child(
                    div()
                        .w(t().d(12.))
                        .flex_none()
                        .text_size(t().fs(12.))
                        .text_color(rgb(if highlight {
                            t().p.accent_fg
                        } else {
                            t().p.muted
                        }))
                        .child(item.verdict.mark().to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .text_size(t().fs(12.))
                        .text_color(rgb(text_color()))
                        .child(item.name.clone()),
                )
                .child(
                    div()
                        .text_size(t().fs(11.))
                        .text_color(rgb(muted()))
                        .child(item.note.clone()),
                ),
        );
    }
    div()
        .flex()
        .flex_col()
        .gap(t().d(4.))
        .p(t().d(8.))
        .rounded(t().r(7.))
        .bg(rgb(t().p.hover))
        .child(list)
        .into_any_element()
}

fn import_confirm_dialog(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(view) = desk.upstream.import.as_ref() else {
        return div().into_any_element();
    };
    let (add, skip) = view.plan.as_ref().map(|p| (p.add, p.skip)).unwrap_or((0, 0));
    let dialog = div()
        .flex()
        .flex_col()
        .gap(t().d(10.))
        .w(t().d(420.))
        .p(t().d(20.))
        .rounded(t().r(12.))
        .bg(rgb(t().p.overlay))
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .shadow_lg()
        .child(div().text_size(t().fs(13.5)).child(format!("导入 {add} 个订阅？")))
        .child(
            div()
                .text_size(t().fs(12.))
                .line_height(t().d(18.))
                .text_color(rgb(t().p.text_2))
                .child(format!(
                    "会整份替换 sources.json（现有 + 新增，跳过 {skip} 个）。这一步不可逆 —— 想反悔只能手动删。导入后新源是「没镜像」，要自己点「拉镜像」。"
                )),
        )
        .child(
            div()
                .flex()
                .justify_end()
                .gap(t().d(8.))
                .child(ghost("import-confirm-no", "再想想", cx, |this, cx| {
                    this.upstream_cancel_import_confirm(cx)
                }))
                .child(pri(
                    "import-confirm-yes",
                    if view.busy { "导入中…" } else { "确认导入" },
                    cx,
                    |this, cx| this.upstream_do_import(cx),
                )),
        );
    scrim(dialog)
}

/// 换地址（#31）：一格输入 + 两颗按钮。存完会真的 `check` 一次、通了再重置旧镜像。
fn change_url_overlay(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(form) = desk.upstream.change_url.as_ref() else {
        return div().into_any_element();
    };
    let mut dialog = div()
        .flex()
        .flex_col()
        .gap(t().d(10.))
        .w(t().d(420.))
        .p(t().d(20.))
        .rounded(t().r(12.))
        .bg(rgb(t().p.overlay))
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .shadow_lg()
        .child(div().text_size(t().fs(13.5)).child(format!("换地址 · {}", form.name)))
        .child(
            div()
                .text_size(t().fs(11.5))
                .line_height(t().d(18.))
                .text_color(rgb(t().p.muted))
                .child(
                    "只改 sources.json 这行的 url：名字 / 分支 / 子目录 / 认的版本都不动。\
                     存完立刻问一次新地址；通了才重置旧镜像（镜像是 clone 时记住地址的）。",
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(t().d(5.))
                .child(
                    div()
                        .text_size(t().fs(11.5))
                        .text_color(rgb(t().p.text_2))
                        .child("仓库地址"),
                )
                .child(
                    div()
                        .h(t().d(31.))
                        .child(Input::new(&form.url).appearance(true)),
                ),
        );
    if let Some(err) = form.err.as_ref() {
        dialog = dialog.child(
            div()
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.danger_fg))
                .child(err.clone()),
        );
    }
    dialog = dialog.child(
        div()
            .flex()
            .items_center()
            .gap(t().d(8.))
            .child(
                div()
                    .flex_1()
                    .min_w(t().d(0.))
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.muted))
                    .child(if form.busy { "正在验新地址…" } else { "" }),
            )
            .child(ghost("url-no", "取消", cx, |this, cx| {
                this.upstream_close_change_url(cx)
            }))
            .child(pri("url-yes", "保存并检查", cx, |this, cx| {
                this.upstream_save_url(cx)
            })),
    );
    scrim(dialog)
}

/// 换凭证包（Desk#33 review）：auth-failed 死链的「换一个凭证包…」浮层。
/// 候选就是订阅表单那套 `credential_picks`（含过期/缺值灰显），选中后走
/// 既有 write_sources 腿改那一行的 `credential`，不跳元素页。
fn switch_cred_overlay(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(form) = desk.upstream.switch_cred.as_ref() else {
        return div().into_any_element();
    };
    let mut dialog = div()
        .flex()
        .flex_col()
        .gap(t().d(10.))
        .w(t().d(420.))
        .p(t().d(20.))
        .rounded(t().r(12.))
        .bg(rgb(t().p.overlay))
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .shadow_lg()
        .child(div().text_size(t().fs(13.5)).child(format!(
            "换凭证包 · {}",
            form.name
        )))
        .child(
            div()
                .text_size(t().fs(11.5))
                .line_height(t().d(18.))
                .text_color(rgb(t().p.muted))
                .child(
                    "从元素页现有的凭证包里挑一颗换上：只改 sources.json 那行的 credential，
                     别的都不动。过期 / 缺值的露出来但灰掉 —— 选了也挂不上点。",
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(t().d(6.))
                .children(
                    credential_picks(desk.elements_state.data.as_ref())
                        .iter()
                        .map(|pick| {
                            credential_chip(
                                pick,
                                form.picked.as_deref(),
                                |this, cx| {
                                    if let Some(f) = this.upstream.switch_cred.as_mut() {
                                        f.picked = None;
                                    }
                                    cx.notify();
                                },
                                |id, this, cx| {
                                    if let Some(f) = this.upstream.switch_cred.as_mut() {
                                        f.picked = Some(id.to_string());
                                    }
                                    cx.notify();
                                },
                                cx,
                            )
                        })
                        .collect::<Vec<_>>(),
                ),
        );
    if let Some(err) = form.err.as_ref() {
        dialog = dialog.child(
            div()
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.danger_fg))
                .child(err.clone()),
        );
    }
    dialog = dialog.child(
        div()
            .flex()
            .items_center()
            .gap(t().d(8.))
            .child(
                div()
                    .flex_1()
                    .min_w(t().d(0.))
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.muted))
                    .child(if form.busy { "正在写订阅表…" } else { "" }),
            )
            .child(ghost("cred-no", "取消", cx, |this, cx| {
                this.upstream_close_switch_cred(cx)
            }))
            .child(pri("cred-yes", "换上", cx, |this, cx| {
                this.upstream_save_switch_cred(cx)
            })),
    );
    scrim(dialog)
}

/// 浮层的共用外壳：铺满整块、灰色遮罩、居中放对话。
fn scrim(dialog: impl IntoElement) -> AnyElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(0x00000066))
        .child(dialog)
        .into_any_element()
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

// ── 删订阅的三步（纯函数，不碰 HTTP）────────────────────────────────────
//
// ① 逐条 purge（仅勾了「连镜像一起删」）→ ② 一次 write_sources 整份替换 →
// ③ 逐条摘脚标（写 `nous.json`）。内核的 `write_sources` 是整份替换、不合并 ——
// 所以剩下的表必须**全给**，只给一条会把其它订阅删掉。

/// 剩下的订阅表：顺序原样，`version` 等未知字段一起带走。
fn remaining_sources(sources: &[Source], drop: &HashSet<String>) -> Vec<Source> {
    sources
        .iter()
        .filter(|s| !drop.contains(&s.name))
        .cloned()
        .collect()
}

/// 这次要摘脚标的技能名：脚标 `mattpocock/research@7f3a1c2` 的源名在删除名单里。
fn feet_to_strip(skills: &[nous_engine::types::Skill], drop: &HashSet<String>) -> Vec<String> {
    skills
        .iter()
        .filter(|k| {
            k.upstream
                .as_deref()
                .and_then(UpstreamState::source_of)
                .is_some_and(|src| drop.contains(src))
        })
        .map(|k| k.name.clone())
        .collect()
}

/// 从 `nous.json` 正文里拿掉 `upstream` 键。`None` = 本来就没这个键（不用写回）。
fn strip_upstream(text: &str) -> Option<String> {
    let mut value: serde_json::Value = serde_json::from_str(text).ok()?;
    value.as_object_mut()?.remove("upstream")?;
    Some(format!("{}\n", serde_json::to_string_pretty(&value).ok()?))
}

// ── 技能页上的三处（01 是家）────────────────────────────────────────────

/// 一条技能「和上游什么关系」。**源级口径**：`GET …/upstream` 只按源给
/// `newer` / `drift`，没有「这条技能自己变没变」。
///
/// 逐条口径要一个聚合端点（一次问完所有导入过的技能），那是**另一个票**；
/// 在它落地前这里只敢说源级的话 —— 所以文案是「上游有新提交」，不是「这条变了」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Story {
    /// 这个源的远端已经死了（仓库没了 / 要凭证 / 连不上）。**优先级最高**：
    /// 远端都问不着了，说「上游有新提交」是假情报。
    Dead,
    /// 这个源远端比认的新。
    Newer,
    /// 这个源镜像和认的不一致（refresh 过还没 pin，或镜像工作树脏）。
    Drift,
    /// 脚标指向的源已不在订阅表（内核 `remote: orphan`）—— 这条技能永远比不了差异，
    /// 得让人看得见、自己决定摘不摘。
    Orphan,
}

impl UpstreamState {
    /// 脚标 → 源名。脚标长这样：`mattpocock/research@7f3a1c2`。
    pub(crate) fn source_of(foot: &str) -> Option<&str> {
        foot.split('/').next().map(str::trim).filter(|s| !s.is_empty())
    }

    /// 带子上那两个数：**逐条**有多少技能「上游有新提交」/「本地改过」。
    ///
    /// 没有 `states`（没订阅 / 还没读到）就返回 `None` —— 那时不画带子，
    /// 别拿源级计数冒充（那正是会误报的来源）。
    pub(crate) fn change_counts(&self) -> Option<(usize, usize)> {
        let states = self.states.as_ref()?;
        let newer = states.iter().filter(|s| s.remote == "changed").count();
        let drift = states.iter().filter(|s| s.local == "drift").count();
        Some((newer, drift))
    }

    /// 某条技能的脚标 → 逐条状态（`states`）。**逐条口径**，不是按源：
    /// 同一个源里 8 条，只有 1 条变了时，别给另外 7 条也挂 chip。
    ///
    /// 脚标 `mattpocock/research@7f3a1c2` 的 `source` + `path` 正好对上 `states` 里那两列。
    pub(crate) fn story_of_foot(&self, foot: &str) -> Option<Story> {
        let source = Self::source_of(foot)?;
        // 死链优先于「有新提交」：远端都没了，上游状态说什么都不算数。
        // 先查这个（而不是只靠 `remote: unknown`）—— 老内核的 `states` 对死链
        // 还没改口径时也得显示「上游失联」。
        if self.is_dead(source) {
            return Some(Story::Dead);
        }
        let rest = foot.split_once('/')?.1;
        let path = rest.split('@').next().unwrap_or(rest);
        let row = self
            .states
            .as_ref()?
            .iter()
            .find(|s| s.source == source && s.path == path)?;
        // 两个维度分开：远端变了 = 有新提交；本地和镜像不一致 = 本地改过。
        // 都成立时先说「上游有新提交」（那边有活要干），但保留 local 供详情用。
        if row.remote == "orphan" {
            Some(Story::Orphan)
        } else if row.remote == "changed" {
            Some(Story::Newer)
        } else if row.local == "drift" {
            Some(Story::Drift)
        } else {
            None
        }
    }

    /// 单条技能的逐条状态（详情里那行备注用）。
    pub(crate) fn state_of(&self, name: &str) -> Option<&nous_engine::upstream::SkillState> {
        self.states.as_ref()?.iter().find(|s| s.name == name)
    }

    /// 详情里给这行的**一句话**：只在这一条技能真有情况时才说，否则空串。
    ///
    /// 三个状态分开写：远端变了 / 本地改过 / 还没检查过。说「没变」不如不说 ——
    /// 天天写「和上游一致」的地方，人就不看了。
    pub(crate) fn detail_hint(&self, name: &str) -> &'static str {
        // 死链先说：技能正文还在，但「比谁」已经没意义了。
        if self
            .state_of(name)
            .is_some_and(|s| self.is_dead(&s.source))
        {
            return "这个源的上游失联了 —— 点「上游 ›」进去换地址或删订阅";
        }
        match self.state_of(name) {
            Some(s) if s.remote == "orphan" => {
                "上游源已不在订阅表里 —— 这个脚标是孤儿，重订同名源也接不回；不再追踪就删掉它"
            }
            Some(s) if s.remote == "changed" && s.local == "drift" => {
                "上游有新提交，本地也改过 —— 两边都动过，别整条覆盖"
            }
            Some(s) if s.remote == "changed" => "上游有新提交（这条真的变了，不是整个源）",
            Some(s) if s.local == "drift" => "本地改过 —— 和镜像里那一版不一样",
            Some(s) if s.remote == "unknown" => "还没检查过远端；点「上游 ›」进去点一次「检查更新」",
            _ => "",
        }
    }
}

/// 树里那一行「上游 N 个源」。**只在技能段出现**，而且空着也显示 ——
/// 它是「另一页的入口」，不是筛选（照 `trash_row` 那条规矩）。
pub(crate) fn entry_row(n: usize, cx: &mut Context<Desktop>) -> AnyElement {
    div()
        .id("res-upstream")
        .flex()
        .items_center()
        .gap(t().d(6.))
        .mt(t().d(6.))
        .px(t().d(10.))
        .py(t().d(5.))
        .rounded(t().r(5.))
        .text_size(t().fs(12.))
        .text_color(rgb(muted()))
        .hover(|el| el.bg(rgb(t().p.row_hover)))
        .child("上游")
        .child(
            div()
                .flex_1()
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.faint))
                .child(format!("{n} 个源")),
        )
        .child(div().text_color(rgb(t().p.faint)).child("›"))
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            let _ = window;
            this.upstream_open(UpMode::Govern, cx);
        }))
        .into_any_element()
}

/// 列表顶那条带子：**只在有变更时出现**（形态同 `repo_newer_banner`）。
pub(crate) fn banner(newer: usize, drift: usize, cx: &mut Context<Desktop>) -> AnyElement {
    let text = match (newer, drift) {
        (n, 0) => format!("{n} 条技能的上游有新提交"),
        (0, d) => format!("{d} 条技能本地改过"),
        (n, d) => format!("{n} 条上游有新提交 · {d} 条本地改过"),
    };
    div()
        .id("res-upstream-banner")
        .mx(t().d(10.))
        .flex()
        .items_center()
        .gap(t().d(6.))
        .px(t().d(8.))
        .py(t().d(6.))
        .bg(rgb(t().p.accent_soft))
        .text_size(t().fs(11.))
        .text_color(rgb(t().p.accent_fg))
        .hover(|el| el.bg(rgb(t().p.hover)))
        .child(text)
        .child(div().flex_1())
        .child("›")
        .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
            this.upstream_open(UpMode::Govern, cx);
        }))
        .into_any_element()
}

/// 详情里的第五行「上游」：脚标本身就是入口（点它去工作台）。
///
/// 三态分开写：**有脚标**（可点）、**只抄过一次**（`copiedFrom`，不比差异）、
/// **自建**（—）。把三种合成一句「没有上游」就分不出「我没抄过」和「我抄过但没追踪」。
pub(crate) fn detail_row(
    desk: &Desktop,
    skill: &nous_engine::types::Skill,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    // #30（F，可砍档）：16px 小头像 —— owner 从脚标源名反查概览行再取 url；
    // 概览没来 / 源已删就是首字母方块，不发请求。
    let foot_owner = |foot: &str| -> Option<String> {
        let source = foot.split('/').next()?;
        desk.upstream.row_of(source).and_then(|r| owner_of(&r.url))
    };
    let row = div()
        .flex()
        .gap(t().d(12.))
        .text_size(t().fs(12.))
        .child(
            div()
                .w(t().d(56.))
                .flex_none()
                .text_color(rgb(muted()))
                .child("上游"),
        );
    match skill.upstream.as_deref() {
        Some(foot) => {
            let owner = foot_owner(foot);
            row.child(
                div()
                    .flex_1()
                    .min_w(t().d(0.))
                    .flex()
                    .items_center()
                    .gap(t().d(6.))
                    .child(avatar_tile(desk, owner.as_deref(), 16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .id("res-upstream-row")
                            .font_family("JetBrainsMono")
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.link))
                            .hover(|el| el.underline())
                            .child(format!("{foot} ›"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.upstream_open(UpMode::Browse, cx);
                            })),
                    ),
            )
            .into_any_element()
        }
        None => {
            let copied = skill
                .extra
                .get("copiedFrom")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            row.child(
                div()
                    .flex_1()
                    .text_color(rgb(t().p.faint))
                    .child(match copied {
                        Some(from) => format!("—（只抄过一次：{from}，不比差异）"),
                        None => String::from("—（自建技能）"),
                    }),
            )
            .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        dead_copy, derive_name, export_text, feet_to_strip, license_line, name_problem, parse_import,
        plan_import, recommended_source, remaining_sources, source_tail, strip_upstream, Story,
        UpstreamState, LicenseLine, MergeVerdict, RecRow, RECOMMENDED,
    };
    use nous_engine::upstream::{SkillState, Source, SourceVersion, UpstreamOverview, UpstreamStatus};

    /// #30：owner 只从 http(s) 地址的第一段取；内网 ssh / 裸路径 → None，
    /// 意味着「不打代理端、直接首字母方块」。
    #[test]
    fn owner_只认_http_s_地址的第一段() {
        use super::owner_of;
        assert_eq!(
            owner_of("https://github.com/mattpocock/skills"),
            Some("mattpocock".into())
        );
        assert_eq!(
            owner_of("http://gitea.internal/owner/repo.git"),
            Some("owner".into())
        );
        // ssh 形式的内网仓：不打代理，直接兑底。
        assert_eq!(owner_of("git@host:owner/repo"), None);
        assert_eq!(owner_of("owner/repo"), None);
        assert_eq!(owner_of("https://github.com"), None);
    }

    /// #30：PNG 字节 → RenderImage（BGRA）。拿真编码器出一张 2×2 图回来解，
    /// 不拿实现自己算的值当期望值。
    #[test]
    fn 解码_png_出一张能用的图() {
        use image::{ImageBuffer, Rgba};
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(2, 2, Rgba([10u8, 20, 30, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let decoded = super::decode_png(bytes).expect("能解就要出图");
        let size = decoded.size(0);
        assert_eq!(size.width.0, 2);
        assert_eq!(size.height.0, 2);
        // RGBA→BGRA：第一像素的 R 通道应落到第三字节。
        let bgra = decoded.as_bytes(0).unwrap().to_vec();
        assert_eq!(&bgra[..4], &[30, 20, 10, 255]);
    }

    /// #30：解不动（不是 PNG / 空字节）出 None —— UI 落首字母方块，不许 panic。
    #[test]
    fn 解不动就是_none() {
        assert!(super::decode_png(Vec::new()).is_none());
        assert!(super::decode_png(b"not a png".to_vec()).is_none());
    }

    /// 概览的一行（只摆测试要看的那几格）。
    fn row(name: &str, mirror: &str, newer: bool, dead: bool, reason: Option<&str>) -> UpstreamStatus {
        UpstreamStatus {
            name: name.into(),
            url: format!("https://github.com/x/{name}"),
            branch: None,
            prefix: None,
            avatar: None,
            version: None,
            mirror: mirror.into(),
            mirror_head: None,
            pinned: None,
            newer,
            drift: false,
            bytes: 0,
            entries: 0,
            check: None,
            dead,
            dead_reason: reason.map(str::to_string),
            license: None,
            license_file: None,
            cur: None,
            cur_sha: None,
            latest: None,
            latest_sha: None,
            behind: 0,
            tag_orphan: false,
            extra: Default::default(),
        }
    }

    /// 带版本字段的行（#34）：`cur` 门面 + `behind` 落后数 + `latest`。
    fn vrow(
        name: &str,
        cur: Option<&str>,
        cur_sha: Option<&str>,
        latest: Option<&str>,
        behind: u64,
    ) -> UpstreamStatus {
        let mut base = row(name, "ready", false, false, None);
        base.cur = cur.map(str::to_string);
        base.cur_sha = cur_sha.map(str::to_string);
        base.latest = latest.map(str::to_string);
        base.behind = behind;
        base
    }

    /// 一条已导入技能的逐条状态。
    fn skill(name: &str, source: &str, path: &str, remote: &str) -> SkillState {
        SkillState {
            name: name.into(),
            source: source.into(),
            path: path.into(),
            local: String::from("same"),
            remote: remote.into(),
            extra: Default::default(),
        }
    }

    fn state(rows: Vec<UpstreamStatus>, skills: Vec<SkillState>) -> UpstreamState {
        let mut s = UpstreamState::new();
        s.overview = Some(UpstreamOverview {
            sources: rows,
            errors: Vec::new(),
            extra: Default::default(),
        });
        s.states = Some(skills);
        s
    }

    /// 死链的文案压过「有新版 / 没镜像」：常驻红标，不是一闪而过的 toast。
    #[test]
    fn 死链行尾文案压过有新版_镜像还在降一档() {
        assert_eq!(source_tail(&row("a", "ready", true, true, Some("repo-gone"))), "远端失联");
        assert_eq!(source_tail(&row("a", "missing", false, true, Some("auth-failed"))), "上游失联");
        // 没死时一切照旧。
        assert_eq!(source_tail(&row("a", "ready", true, false, None)), "有新版");
        assert_eq!(source_tail(&row("a", "missing", false, false, None)), "没镜像");
    }

    /// #35：adopt 确认层的协议一行。字段没有（旧引擎 / 老数据没判过）→ 不画，不猜。
    #[test]
    fn adopt协议行只认字段不猜() {
        assert_eq!(license_line(None), None, "缺字段 = 这行不显示");
        assert_eq!(license_line(Some("none")), Some(LicenseLine::Warn));
        assert_eq!(license_line(Some("custom")), Some(LicenseLine::Custom));
        assert_eq!(
            license_line(Some("MIT")),
            Some(LicenseLine::Known(String::from("MIT")))
        );
        assert_eq!(
            license_line(Some("Apache-2.0")),
            Some(LicenseLine::Known(String::from("Apache-2.0")))
        );
    }

    /// 死因翻成人话；不认识的 enum 值不编具体原因。
    #[test]
    fn 死因翻成人话_认不出的不猜() {
        assert_eq!(dead_copy(Some("repo-gone"), false).0, "仓库没了或改私有");
        assert_eq!(dead_copy(Some("auth-failed"), false).0, "这个仓要凭证");
        assert!(dead_copy(Some("unreachable"), true).0.contains("连不上"));
        assert_eq!(dead_copy(Some("future-kind"), false).0, "上游失联（内核给了个新原因）");
        assert_eq!(dead_copy(None, false).0, "上游失联");
        assert!(dead_copy(Some("repo-gone"), true).1.contains("本地镜像还能用"));
        assert!(dead_copy(Some("repo-gone"), false).1.contains("镜像也没了"));
    }

    /// 死链优先于「上游有新提交」：远端都没了，再说有新提交是假情报。
    #[test]
    fn 死链的_chip_优先于有新提交() {
        let dead = state(
            vec![row("gone", "ready", true, true, Some("repo-gone"))],
            vec![skill("research", "gone", "research", "changed")],
        );
        assert_eq!(dead.story_of_foot("gone/research@7f3a1c2"), Some(Story::Dead));

        // 没死时还是按行内口径说「有新提交」。
        let alive = state(
            vec![row("ok", "ready", true, false, None)],
            vec![skill("research", "ok", "research", "changed")],
        );
        assert_eq!(alive.story_of_foot("ok/research@7f3a1c2"), Some(Story::Newer));
    }

    /// 老内核没有 `dead` 键 → 一切照旧，不凭空标红。
    #[test]
    fn 老内核没_dead_字段时不标死() {
        let old = state(
            vec![row("ok", "ready", true, false, None)],
            vec![skill("research", "ok", "research", "changed")],
        );
        assert!(!old.is_dead("ok"));
        assert_eq!(old.story_of_foot("ok/research@7f3a1c2"), Some(Story::Newer));
    }

    /// #38：确认层的历史一行。空历史 / 老引擎没字段 → None（不画）；
    /// 有历史 → 一行 muted 文案，导过几次说几次、删了就说删了。
    #[test]
    fn 确认层历史行只认字段不猜() {
        use super::adopt_history_copy;
        use nous_engine::upstream::AdoptHistoryRow;
        let hist = |adopted: &str, removed: Option<&str>| AdoptHistoryRow {
            skill: String::from("demo"),
            source: String::from("skills"),
            sha: String::from("a1"),
            adopted_at: adopted.into(),
            removed_at: removed.map(Into::into),
            extra: Default::default(),
        };
        // 空历史 / 老引擎没字段：这一行不显示，一切照旧。
        assert_eq!(adopt_history_copy(&[]), None);
        // 只导过还在：说“导过”，不说“删了”。
        let copy = adopt_history_copy(&[hist("2026-11-02T10:00:00Z", None)]).unwrap();
        assert_eq!(copy.0, "上次");
        assert!(copy.1.contains("11-02"), "日期缩到月-日：{}", copy.1);
        assert!(!copy.1.contains("删"), "还在仓里就不是删除口吻：{}", copy.1);
        // 导过又删了：两个日子都在，提醒“防重复导入不自知”。
        let gone = adopt_history_copy(&[hist("2026-11-02T10:00:00Z", Some("2026-11-20T09:00:00Z"))])
            .unwrap();
        assert!(gone.1.contains("11-02") && gone.1.contains("11-20"), "导过与删除两个日子都在：{}", gone.1);
        assert!(gone.1.contains("删"), "删了要说删：{}", gone.1);
        // 日期不认识（不是 RFC3339 形状）→ 原样照抬，不猜不吞。
        let odd = adopt_history_copy(&[hist("前几天", None)]).unwrap();
        assert!(odd.1.contains("前几天"), "认不出的日期原样透传：{}", odd.1);
        // 多条历史：最近在前（内核口径），第一条就是“上次”。
        let twice = adopt_history_copy(&[
            hist("2026-11-28T10:00:00Z", None),
            hist("2026-11-02T10:00:00Z", Some("2026-11-20T09:00:00Z")),
        ])
        .unwrap();
        assert!(twice.1.contains("11-28"), "最近那条在前：{}", twice.1);
        // 只看第一行（最近一次），老的不掺和。
        assert!(!twice.1.contains("11-02"), "只说最近一次：{}", twice.1);
    }

    /// #38：确认层的邻居段判定 —— 只有 `present:false` 的才值得说；
    /// 全在 / 空 / 老引擎没字段 → None（段不出现，零打扰）。
    #[test]
    fn 邻居段只列缺的那些() {
        use super::missing_neighbors;
        use nous_engine::upstream::AdoptNeighbor;
        let n = |skill: &str, present: bool| AdoptNeighbor {
            skill: skill.into(),
            present,
            extra: Default::default(),
        };
        assert!(missing_neighbors(&[]).is_none(), "空 → 段不出现");
        assert!(missing_neighbors(&[n("grill", true)]).is_none(), "全在 → 段不出现");
        let miss = missing_neighbors(&[n("grill", false), n("tdd", true)]).unwrap();
        assert_eq!(miss.len(), 1, "在的不列，只列缺的");
        assert_eq!(miss[0].skill, "grill");
    }

    /// 确认层邻居滚动区的可见高度策略（真机教训：21 条缺失邻居把确认层撑出
    /// 800px 窗口，两颗按钮全被顶出去）。渲染层照这个上限给滚动容器挂 `max_h`，
    /// 表头和按钮区留在滚动区外。策略是编译期常量，直接用 `const` 块断言
    ///（运行时 assert 会被 clippy 打 `assertions_on_constants`）。
    #[test]
    fn 邻居滚动区高度有上限且不掉到零() {
        use super::ADOPT_NEIGHBORS_MAX_H;
        const { assert!(ADOPT_NEIGHBORS_MAX_H > 0., "上限得是正数，否则清单永远看不见") };
        // 上限得小到给表头 + 两颗按钮留出地：不撑破 800px 常见窗高。
        const { assert!(ADOPT_NEIGHBORS_MAX_H <= 260., "上限 ≤ 260 逻辑像素：给表头和按钮区留位") };
        // 测试体留一个对常量的真实使用，让这个 #[test] 不是空壳。
        assert!(ADOPT_NEIGHBORS_MAX_H.is_finite());
    }

    /// #39：起步推荐的三条都得「一键就能订」—— 地址合法、名字过内核校验、互相不撞。
    /// 文案写死在客户端（营销文案，不查不验），但名字是内核主键，撞了或非法就是订不上。
    #[test]
    fn 起步推荐三条都合法且名字互不撞() {
        assert_eq!(RECOMMENDED.len(), 3);
        let mut names: Vec<String> = Vec::new();
        for r in RECOMMENDED {
            assert!(r.url.starts_with("https://github.com/"), "{} 得是 GitHub 地址", r.url);
            let name = derive_name(r.url, &names);
            assert!(name_problem(&name).is_none(), "{name} 过不了内核校验");
            names.push(name);
        }
        assert_eq!(names.len(), 3, "三条名字互相不撞");
    }

    /// #39：一键订阅 = 既有 write_sources 腿 + 默认配置（不选分支、不选子目录），
    /// 名字从地址取、撞表自动退让 —— 和「添加订阅」同一套取名规则。
    #[test]
    fn 一键订阅走默认配置_名字撞表退让() {
        let s = recommended_source(0, &[]).expect("第一条");
        assert_eq!(s.url, "https://github.com/anthropics/skills");
        assert_eq!(s.name, "skills");
        assert!(s.branch.is_none() && s.prefix.is_none(), "默认配置：不选分支、不选子目录");

        let s2 = recommended_source(0, &taken(&["skills"])).expect("撞名退让");
        assert_eq!(s2.name, "anthropics-skills");
    }

    /// #39：推荐行的行内状态机 —— 默认闲、订上变 ✓、失败留话可重试。
    #[test]
    fn 推荐行状态机_闲_忙_成_败() {
        let mut st = UpstreamState::new();
        assert_eq!(st.rec.len(), RECOMMENDED.len());
        assert!(matches!(st.rec[1], RecRow::Idle));
        st.rec[1] = RecRow::Busy;
        st.rec[1] = RecRow::Done;
        assert!(matches!(st.rec[1], RecRow::Done));
        st.rec[1] = RecRow::Failed(String::from("401 token 不对"));
        match &st.rec[1] {
            RecRow::Failed(msg) => assert_eq!(msg, "401 token 不对"),
            _ => panic!("失败要留话"),
        }
    }

    fn src(name: &str, url: &str, commit: Option<&str>) -> Source {
        Source {
            name: name.into(),
            url: url.into(),
            branch: None,
            prefix: None,
            tag: None,
            avatar: None,
            credential: None,
            version: commit.map(|c| SourceVersion {
                commit: c.into(),
                at: String::new(),
            }),
            extra: Default::default(),
        }
    }

    fn taken(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// 地址 → 名字：拿仓名；撞了退成 `owner-repo`；还撞就编号。
    #[test]
    fn derive_name_from_url() {
        assert_eq!(derive_name("https://github.com/mattpocock/skills", &[]), "skills");
        assert_eq!(derive_name("https://github.com/mattpocock/skills.git", &[]), "skills");
        assert_eq!(derive_name("https://github.com/mattpocock/skills/", &[]), "skills");
        assert_eq!(derive_name("git@github.com:owner/repo.git", &[]), "repo");
        assert_eq!(derive_name("ssh://git@host:2222/owner/repo", &[]), "repo");
        assert_eq!(derive_name("https://github.com/mattpocock/skills", &taken(&["skills"])), "mattpocock-skills");
        assert_eq!(
            derive_name("https://github.com/mattpocock/skills", &taken(&["skills", "mattpocock-skills"])),
            "skills-2"
        );
        // 大写、怪字符都得收拾成内核认的那套（首字必须是小写字母）。
        assert_eq!(derive_name("https://github.com/Foo/Skill_Kit", &[]), "skill_kit");
        // 数字开头内核不收（首字必须小写字母），补 `s-`。
        assert_eq!(derive_name("https://github.com/foo/9lives", &[]), "s-9lives");
        assert_eq!(derive_name("", &[]), "source");
        assert_eq!(derive_name("https://github.com/foo/", &[]), "foo");
    }

    /// 名字校验和内核 `clean_name` 一条不差 —— 这份是镜像，改了要跟。
    #[test]
    fn name_rule_matches_core() {
        assert!(name_problem("mattpocock").is_none());
        assert!(name_problem("a.b_c-d1").is_none());
        assert!(name_problem("").is_some());
        assert!(name_problem("Upper").is_some(), "首字必须小写");
        assert!(name_problem("9lives").is_some(), "首字是数字内核不收");
        assert!(name_problem("有中文").is_some());
        assert!(name_problem(&"a".repeat(32)).is_none());
        assert!(name_problem(&"a".repeat(33)).is_some());
    }

    /// 导出一段文本 → 再解析回来：名字 / url / pin 都在。
    #[test]
    fn 导出再导入_名字_url_pin_都在() {
        let existing = vec![src(
            "mattpocock",
            "https://github.com/mattpocock/skills",
            Some("7f3a1c2"),
        )];
        let text = export_text(&existing);
        let parsed = parse_import(&text).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "mattpocock");
        assert_eq!(
            parsed[0].version.as_ref().unwrap().commit,
            "7f3a1c2"
        );
    }

    /// 空订阅也能导出（空数组）—— 给导入方一个「格式长这样」的样例。
    #[test]
    fn 空订阅导出空数组原样读回() {
        let text = export_text(&[]);
        assert!(text.contains("\"sources\": []"));
        assert!(parse_import(&text).unwrap().is_empty());
    }

    /// 垃圾文本报错、空文本是空表、顶层不是对象/数组也报错。
    #[test]
    fn 垃圾文本解析报错_空文本是空表() {
        assert!(parse_import("这不是 json {{{").is_err());
        assert!(parse_import("   ").unwrap().is_empty());
        assert!(parse_import("42").is_err());
    }

    /// 裸数组 / 单条对象都认；不认识的字段进 extra，不拒（透传规矩）。
    #[test]
    fn 裸数组和单条对象都认_未知字段忽略() {
        let arr = r#"[{"name":"a","url":"https://x/a","weird":123}]"#;
        let parsed = parse_import(arr).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "a");
        assert!(parsed[0].extra.contains_key("weird"));

        let one = r#"{"name":"b","url":"https://x/b"}"#;
        assert_eq!(parse_import(one).unwrap()[0].name, "b");
    }

    /// 合并只加不改：新增 / 一致跳过 / pin 不同跳过 / 名字被占（url 不同）跳过，各归位。
    #[test]
    fn 合并只加不改_四态各归位() {
        let existing = vec![
            src("same", "https://x/same", Some("aaa")),
            src("moved", "https://x/moved", Some("bbb")),
            src("occupied", "https://x/occupied", Some("ccc")),
        ];
        let incoming = vec![
            src("fresh", "https://x/fresh", Some("111")), // New
            src("same", "https://x/same", Some("aaa")),    // Same
            src("moved", "https://x/moved", Some("zzz")),  // Differs（pin 不同）
            src("occupied", "https://x/elsewhere", Some("ccc")), // NameTaken（url 不同）
        ];
        let plan = plan_import(&existing, incoming);
        assert_eq!(plan.add, 1);
        assert_eq!(plan.skip, 3);
        let verdicts: Vec<MergeVerdict> = plan.items.iter().map(|i| i.verdict).collect();
        assert_eq!(
            verdicts,
            vec![
                MergeVerdict::New,
                MergeVerdict::Same,
                MergeVerdict::Differs,
                MergeVerdict::NameTaken,
            ]
        );
    }

    /// 空导入：什么都不加，也不报错。
    #[test]
    fn 空导入什么都不加() {
        let plan = plan_import(&[], Vec::new());
        assert_eq!(plan.add, 0);
        assert_eq!(plan.skip, 0);
        assert!(plan.items.is_empty());
    }

    fn typed_skill(name: &str, foot: Option<&str>) -> nous_engine::types::Skill {
        let raw = match foot {
            Some(foot) => format!(r#"{{"name":"{name}","upstream":"{foot}"}}"#),
            None => format!(r#"{{"name":"{name}"}}"#),
        };
        serde_json::from_str(&raw).unwrap()
    }

    /// 一次 `write_sources` 是**整份替换**：剩下的表必须全给，顺序原样，pin 一起带走。
    #[test]
    fn 删订阅只删点名的那几行_顺序和_pin_都留着() {
        let table = vec![
            src("a", "https://x/a", Some("aaa")),
            src("b", "https://x/b", Some("bbb")),
            src("c", "https://x/c", None),
        ];
        let drop: std::collections::HashSet<String> =
            ["b".to_string()].into_iter().collect();
        let left = remaining_sources(&table, &drop);
        let names: Vec<&str> = left.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["a", "c"]);
        assert_eq!(left[0].version.as_ref().unwrap().commit, "aaa");
        assert!(left[1].version.is_none());
    }

    /// 摘脚标只认**源名**那一段：`mattpocock/research@sha` → `mattpocock`。
    /// 同名源名当 prefix 不能被误伤（`mattpocock-two/...`），自建技能不碰。
    #[test]
    fn 摘脚标按源名精确匹配() {
        let skills = vec![
            typed_skill("research", Some("mattpocock/research@7f3a")),
            typed_skill("tdd", Some("mattpocock/tdd@7f3a")),
            typed_skill("mine", None),
            typed_skill("other", Some("mattpocock-two/x@1")),
        ];
        let drop: std::collections::HashSet<String> =
            ["mattpocock".to_string()].into_iter().collect();
        assert_eq!(feet_to_strip(&skills, &drop), vec!["research", "tdd"]);
    }

    /// 摘键：没这个键返回 `None`（不该写回、不该 bump etag）；有就真去掉，别的键原样。
    #[test]
    fn 摘_upstream_键只动这一个键() {
        let with = r#"{"name":"research","summary":"","upstream":"mattpocock/research@7f3a","category":["调研"]}"#;
        let out = strip_upstream(with).expect("该有得摘");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(v.get("upstream").is_none());
        assert_eq!(v["category"][0], "调研");
        assert_eq!(v["name"], "research");
        assert!(out.ends_with('\n'));

        let without = r#"{"name":"mine","summary":""}"#;
        assert!(strip_upstream(without).is_none());
        assert!(strip_upstream("不是 JSON").is_none());
    }

    // ── #34：版本管理四块 UI 的纯逻辑 ──────────────────

    use super::{badge_count, capsule_copy, row_tail_version, SkipFile};

    /// #34 胶囊：有门面（cur）才有胶囊；落后带黄点；无 tag 退化成短哈希；
    /// tag_orphan 降级「上游已移除」；老内核没字段 → 不画（None）。
    #[test]
    fn 胶囊文案四档() {
        use super::Capsule;
        // 老内核：cur/cur_sha 都没有 → 不画胶囊。
        assert_eq!(capsule_copy(&vrow("m", None, None, None, 0)), None);
        // 正常：钉在 tag 上，落后 → 黄点。
        assert_eq!(
            capsule_copy(&vrow("m", Some("v2.3.0"), Some("7f3a1c2"), Some("v2.4.0"), 1)),
            Some(Capsule { text: "v2.3.0".into(), behind: true })
        );
        // 最新：没有黄点。
        assert_eq!(
            capsule_copy(&vrow("m", Some("v2.4.0"), Some("2d8cafe"), Some("v2.4.0"), 0)),
            Some(Capsule { text: "v2.4.0".into(), behind: false })
        );
        // 无 tag 仓：cur 没有、只有 cur_sha → 退化成短哈希（前 7 位）。
        assert_eq!(
            capsule_copy(&vrow("m", None, Some("4c1de20aa"), None, 0)),
            Some(Capsule { text: "4c1de20".into(), behind: false })
        );
        // tag_orphan：门面还在但上游删了。
        let mut orphan = vrow("m", Some("v2.3.0"), Some("7f3a1c2"), None, 0);
        orphan.tag_orphan = true;
        assert_eq!(
            capsule_copy(&orphan),
            Some(Capsule { text: "v2.3.0（上游已移除）".into(), behind: false })
        );
    }

    /// #34 左列行尾版本：落后黄 / 最新灰 / 无 tag 灰「无tag」/ 老内核不显示（回退原行为）。
    #[test]
    fn 行尾版本四档() {
        use super::TailVer;
        // 老内核：什么版本字段都没有 → None（行尾照旧显示「有新版」那套）。
        assert_eq!(row_tail_version(&vrow("m", None, None, None, 0)), None);
        // 落后：黄色。
        assert_eq!(
            row_tail_version(&vrow("m", Some("v2.3.0"), Some("7f3a1c2"), Some("v2.4.0"), 1)),
            Some(("v2.3.0 ↑1".into(), TailVer::Behind))
        );
        // 最新：灰色。
        assert_eq!(
            row_tail_version(&vrow("m", Some("v2.4.0"), Some("2d8cafe"), Some("v2.4.0"), 0)),
            Some(("v2.4.0".into(), TailVer::Current))
        );
        // 无 tag：灰「无tag」。
        assert_eq!(
            row_tail_version(&vrow("m", None, Some("4c1de20"), None, 0)),
            Some(("无tag".into(), TailVer::NoTag))
        );
        // 未钉 tag：cur=null、cur_sha=镜像 HEAD，但上游有 latest —— 灰显示那个 tag，
        // 不是「无tag」（真机实测 mattpocock/skills：cur=null / cur_sha=HEAD / latest=v1.3.2）。
        assert_eq!(
            row_tail_version(&vrow("m", None, Some("4c1de20"), Some("v1.3.2"), 0)),
            Some(("v1.3.2".into(), TailVer::Current))
        );
        // tag_orphan：黄（门面失效了得让人看见）。
        let mut orphan = vrow("m", Some("v2.3.0"), Some("7f3a1c2"), None, 0);
        orphan.tag_orphan = true;
        assert_eq!(
            row_tail_version(&orphan),
            Some(("v2.3.0 ↯".into(), TailVer::Behind))
        );
    }

    /// #34 左列头部角标：有新版的源数（behind>0 且有门面/锚可钉）。死链不算。
    #[test]
    fn 角标数有新版的源() {
        let rows = vec![
            vrow("a", Some("v2.3.0"), Some("7f3a1c2"), Some("v2.4.0"), 1),
            vrow("b", Some("v1.0.0"), Some("111"), Some("v1.0.0"), 0),
            vrow("c", None, Some("4c1de20"), None, 0),
            vrow("d", Some("v0.9.0"), Some("999"), Some("v1.0.0"), 2),
        ];
        assert_eq!(badge_count(&rows), 2);
        // 死链不报新版本（远端都问不着了，behind 是假情报）。
        let mut dead = vrow("e", Some("v0.9.0"), Some("999"), Some("v1.0.0"), 2);
        dead.dead = true;
        assert_eq!(badge_count(&[dead]), 0);
    }

    /// #34 跳过表（本地状态，不进内核）：load/save 的落盘形状，老文件 / 坏文件兑底。
    #[test]
    fn 跳过表读写兜底() {
        let dir = std::env::temp_dir().join(format!("nousdesk-skip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("skipped.json");
        let store = SkipFile { path: path.clone() };
        // 没文件：空表。
        assert_eq!(store.load(), serde_json::Map::new());
        // 写 + 读回。
        let mut table = serde_json::Map::new();
        table.insert(
            "mattpocock".into(),
            serde_json::json!({ "version": "v2.4.0", "at": "2026-11-28" }),
        );
        store.save(&table).unwrap();
        assert_eq!(store.load(), table);
        // 坏文件：空表，不 panic。
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(store.load(), serde_json::Map::new());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #34 选择器搜索：版本号 / 说明都认；空 query 全过；不区分大小写。
    /// 说明（note）不在 `Tag` 里 —— 搜索拿的是弹层自己的行（`PickerRow`）。
    #[test]
    fn 选择器搜索认版本号和说明() {
        use super::{filter_picker_rows, PickerRow};
        let rows = vec![
            PickerRow {
                t: "v2.4.0".into(),
                sha: "2d8cafe".into(),
                date: Some("11-28".into()),
                note: Some("research 重写：出处必须挂链接".into()),
                kind: None,
            },
            PickerRow {
                t: "v2.3.0".into(),
                sha: "7f3a1c2".into(),
                date: Some("11-12".into()),
                note: Some("grilling 拷问三档强度".into()),
                kind: None,
            },
            PickerRow {
                t: "v2.4.0-rc1".into(),
                sha: "1a9f3e2".into(),
                date: None,
                note: Some("预发：目录结构改版".into()),
                kind: Some("pre".into()),
            },
        ];
        assert_eq!(filter_picker_rows("", &rows).len(), 3, "空 query 全过");
        assert_eq!(filter_picker_rows("2.4", &rows).len(), 2);
        assert_eq!(filter_picker_rows("RC1", &rows).len(), 1, "大小写不敏感");
        assert_eq!(filter_picker_rows("grilling", &rows).len(), 1, "说明也认");
        assert_eq!(filter_picker_rows("不存在", &rows).len(), 0);
    }

    /// #34 横幅判定：第一个「有新版且没跳过」的源上横幅；跳过此版不再提，
    /// 下个版本再提；「稍后」只是本轮不提（下次 check 再提）；check unreachable 不提。
    /// 纯函数：概览行 + 跳过表 + dismissed → 该上横幅的那条。
    #[test]
    fn 横幅只认未跳过的源() {
        use super::pick_banner;
        let rows = vec![
            vrow("a", Some("v2.3.0"), Some("7f3a1c2"), Some("v2.4.0"), 1),
            vrow("b", Some("v1.0.0"), Some("111"), Some("v1.1.0"), 1),
            vrow("c", Some("v0.9.0"), Some("222"), Some("v1.0.0"), 0), // 没落后，不提
        ];
        // 没跳过：第一个落后的源。
        let banner = pick_banner(&rows, &serde_json::Map::new(), &[]).unwrap();
        assert_eq!(banner, ("a".to_string(), "v2.4.0".to_string(), 1));
        // 跳过 a 的 v2.4.0 → 下一个（b）。
        let mut skip = serde_json::Map::new();
        skip.insert(
            "a".into(),
            serde_json::json!({ "version": "v2.4.0", "at": "2026-11-28" }),
        );
        let banner = pick_banner(&rows, &skip, &[]).unwrap();
        assert_eq!(banner.0, "b");
        // a 出了 v2.5.0（没跳过）→ 又轮到 a。
        let rows2 = vec![
            vrow("a", Some("v2.3.0"), Some("7f3a1c2"), Some("v2.5.0"), 2),
            vrow("b", Some("v1.0.0"), Some("111"), Some("v1.1.0"), 0),
        ];
        let banner = pick_banner(&rows2, &skip, &[]).unwrap();
        assert_eq!(banner, ("a".to_string(), "v2.5.0".to_string(), 2));
        // 「稍后」：dismissed 里写着（源, 版本），本轮不提。
        let dismissed = vec![("a".to_string(), "v2.4.0".to_string())];
        let banner = pick_banner(&rows, &serde_json::Map::new(), &dismissed).unwrap();
        assert_eq!(banner.0, "b");
        // 全跳过 / 全稍后 / 全最新 → 不上横幅。
        let mut skip2 = serde_json::Map::new();
        skip2.insert(
            "a".into(),
            serde_json::json!({ "version": "v2.4.0", "at": "x" }),
        );
        skip2.insert(
            "b".into(),
            serde_json::json!({ "version": "v1.1.0", "at": "x" }),
        );
        assert_eq!(pick_banner(&rows, &skip2, &[]), None);
        // 死链不提（behind 是假情报）。
        let mut dead = vrow("dead", Some("v0.9.0"), Some("999"), Some("v1.0.0"), 2);
        dead.dead = true;
        assert_eq!(pick_banner(&[dead], &serde_json::Map::new(), &[]), None);
    }

    /// #34 requestId：同一个目标态（源 + 新锚）重试用同一个锚 —— 回包丢了再点一次
    /// 不会落第二条提交；切到别的版本就是新锚。与会话置顶同一套规矩。
    #[test]
    fn 切版本的_request_id_同目标态同锚() {
        use super::switch_request_id;
        assert_eq!(
            switch_request_id("mattpocock", "2d8cafe"),
            switch_request_id("mattpocock", "2d8cafe")
        );
        assert_ne!(
            switch_request_id("mattpocock", "2d8cafe"),
            switch_request_id("mattpocock", "7f3a1c2")
        );
        assert_ne!(
            switch_request_id("mattpocock", "2d8cafe"),
            switch_request_id("anthropic", "2d8cafe")
        );
        assert!(switch_request_id("mattpocock", "2d8cafe").starts_with("desk-up-"));
    }
}

/// Nous#33：订阅表单凭证下拉 + 死链出口的纯逻辑。
#[cfg(test)]
#[allow(non_snake_case)]
mod credential_tests {
    use super::{CredentialPick, credential_kind_label, credential_picks, host_of_url};
    use nous_engine::Elements;

    /// 一份最小回包：两颗凭证包（一颗就绪、一颗缺值）+ 一颗普通包 + 一个组。
    fn elements() -> Elements {
        serde_json::from_value(serde_json::json!({
            "kind": "elements",
            "repo": {"root": "/tmp/x", "present": true},
            "groups": [{ "id": "github-com", "state": "ok",
                "fields": {"id": "github-com", "name": "github.com", "packages": ["gh-pat", "gh-old"]} }],
            "packages": [
                { "kind": "packages", "id": "gh-pat", "etag": "e1", "state": "ok",
                  "fields": {"id": "gh-pat", "name": "只读 PAT", "kind": "credential",
                             "host": "github.com", "ckind": "token"},
                  "credential": {"state": "ready", "ckind": "token", "host": "github.com"} },
                { "kind": "packages", "id": "gh-old", "etag": "e2", "state": "ok",
                  "fields": {"id": "gh-old", "name": "旧机器人的", "kind": "credential",
                             "host": "github.com", "ckind": "ssh-key"} },
                { "kind": "packages", "id": "react-rules", "etag": "e3", "state": "ok",
                  "fields": {"id": "react-rules", "name": "React", "kind": "prompt" } },
            ],
            "resolved": {"groups": {}, "missing": []},
        }))
        .expect("形状")
    }

    /// 下拉的第一项永远是匿名；只有 credential 包进表（普通包不来）；
    /// 引擎给了 `credential` 块的才能判 usable —— 没给的不猜、但照样露出来。
    #[test]
    fn 下拉第一项匿名_只有凭证包_灰不灰听引擎() {
        let picks = credential_picks(Some(&elements()));
        assert_eq!(picks.len(), 3, "匿名 + 两颗凭证包；普通包不进表");
        assert!(matches!(picks[0], CredentialPick::Anonymous));
        match &picks[1] {
            CredentialPick::Package {
                id, usable, state, ..
            } => {
                assert_eq!(id, "gh-pat");
                assert!(*usable, "ready 才可选");
                assert_eq!(state.as_deref(), Some("ready"));
            }
            other => panic!("第二项该是包：{other:?}"),
        }
        match &picks[2] {
            CredentialPick::Package {
                id, usable, ..
            } => {
                assert_eq!(id, "gh-old");
                assert!(!*usable, "老引擎/没回状态块的不给选（缺值也会 401）");
            }
            other => panic!("第三项该是包：{other:?}"),
        }
    }

    /// faux 引擎 / 元素页还没拉到 → 表里只有匿名那一项，订阅页一切照旧。
    #[test]
    fn 没有元素数据时表里只有匿名() {
        assert_eq!(credential_picks(None).len(), 1);
        assert!(matches!(
            credential_picks(None)[0],
            CredentialPick::Anonymous
        ));
    }

    /// 凭证类型的中文标签：四个字面量翻成票面那四个词，未知照实透传，缺省「凭证」。
    #[test]
    fn 类型标签四档加兜底() {
        assert_eq!(credential_kind_label(Some("token")), "HTTPS token");
        assert_eq!(credential_kind_label(Some("ssh-key")), "SSH key");
        assert_eq!(credential_kind_label(Some("userpass")), "用户+密码");
        assert_eq!(credential_kind_label(Some("api-key")), "API key");
        assert_eq!(credential_kind_label(Some("pat")), "pat");
        assert_eq!(credential_kind_label(None), "凭证");
    }

    /// 地址 → 域（订阅表单「为这个域建组」提示的判定源）。
    /// http(s) 才有域；ssh / 裸路径 → None（不猜）。
    #[test]
    fn 域只认_http_s_带端口() {
        assert_eq!(
            host_of_url("https://github.com/acme/genui.git"),
            Some("github.com".into())
        );
        assert_eq!(
            host_of_url("http://git.acme.local:8080/scm/x.git"),
            Some("git.acme.local:8080".into())
        );
        assert_eq!(host_of_url("git@host:owner/repo"), None);
        assert_eq!(host_of_url("owner/repo"), None);
        assert_eq!(host_of_url(""), None);
    }
}

/// Desk#75：确认层「真 diff」那一块 —— 摘要行 / 文件清单 / truncated 的纯逻辑。
///
/// 只测不碰 GPUI 的部分：文案、点色、限高策略、失败后状态保留。渲染层
/// （`switch_confirm_overlay`）只消费这里的返回值，所以判据 1/3/4 能自动验。
#[cfg(test)]
#[allow(non_snake_case)]
mod diff_tests {
    use super::{
        diff_footer, diff_line, diff_list_max_h, diff_row, diff_toggle_visible, switch_dialog_est_h,
        switch_diff_unavailable, switch_go_enabled, switch_pin_failed, DiffLine, DiffMark, DiffState,
        SwitchConfirm, DIFF_LIST_MAX_H, DIFF_ROW_H, SWITCH_CHROME_H, SWITCH_DIALOG_VIEWPORT_FRAC,
    };
    use nous_engine::upstream::{DiffFile, DiffReport, DiffSummary};

    fn file(path: &str, state: &str, added: Option<u64>, deleted: Option<u64>) -> DiffFile {
        DiffFile {
            path: path.into(),
            state: state.into(),
            added,
            deleted,
            binary: false,
            from_path: None,
            extra: Default::default(),
        }
    }

    fn report(files: Vec<DiffFile>, totals: (usize, u64, u64), truncated: bool) -> DiffReport {
        DiffReport {
            name: "mattpocock".into(),
            from: Default::default(),
            to: Default::default(),
            summary: DiffSummary {
                files: totals.0,
                added: totals.1,
                deleted: totals.2,
                extra: Default::default(),
            },
            files,
            truncated,
            extra: Default::default(),
        }
    }

    fn confirm_with(diff: DiffState) -> SwitchConfirm {
        SwitchConfirm {
            source: "mattpocock".into(),
            tag: "v2.4.0".into(),
            pin: "2d8cafe".into(),
            cur_tag: Some("v2.3.0".into()),
            cur_sha: Some("7f3a1c2".into()),
            busy: false,
            err: None,
            bad_tags: None,
            diff,
            diff_open: false,
        }
    }

    /// 判据 1：老引擎没有 `diff` 端点（404）→ 摘要那块**只退化成一行小字**，
    /// 不铺开、不挡「切过去」；没有清单就不给「看完整 diff」按钮（点了没反应最差）。
    #[test]
    fn 老引擎_404_摘要退化成一行小字_其余照常能切() {
        let state = DiffState::Failed("内核回 404：没有这条端点".into());
        let line = diff_line(&state);
        let text = line.text();
        assert_eq!(text, "版本差异算不出来：内核回 404：没有这条端点");
        assert_eq!(text.lines().count(), 1, "一行小字，不铺开成整块");
        assert!(line.is_error(), "这行要按错误色画");

        let confirm = confirm_with(state);
        assert!(switch_go_enabled(&confirm), "切版本本身不需要 diff 成功");
        assert!(!diff_toggle_visible(&confirm), "算不出来就别给「看完整 diff」");
        assert!(!confirm.diff_open);
    }

    /// 判据 1 的另一半：加载中也是一行（占住同一行高），「切过去」照样可点。
    #[test]
    fn 比对中是一行且不挡切过去() {
        let line = diff_line(&DiffState::Loading);
        assert_eq!(line, DiffLine::Loading);
        assert!(!line.is_error());
        let confirm = confirm_with(DiffState::Loading);
        assert!(switch_go_enabled(&confirm));
        assert!(!diff_toggle_visible(&confirm), "数字还没来，先不给展开按钮");
    }

    /// 无旧锚（还没钉过一版）是**正常态**，不是错误：中性文案、不染红、不写「算不出来」，
    /// 「切过去」照旧可点、「看完整 diff」不给（没清单可展）。
    #[test]
    fn 无基准是中性态_不是错误() {
        let line = diff_line(&DiffState::NoBase);
        assert_eq!(line, DiffLine::NoBase);
        assert_eq!(line.text(), "还没有可比的基准版本");
        assert!(!line.is_error(), "无基准是正常态，不能按 danger 染红");
        let confirm = confirm_with(DiffState::NoBase);
        assert!(switch_go_enabled(&confirm), "没基准也不挡切版本");
        assert!(!diff_toggle_visible(&confirm), "没清单就别给展开按钮");
    }

    /// 断连时 diff 请求腿起步就落成失败行（不是空 return 把摘要永久停在骨架）：
    /// 文案是「版本差异算不出来：未连接引擎」，按错误色画，但**不挡「切过去」**。
    #[test]
    fn 断连时_diff_落成失败行_不停在骨架() {
        let mut confirm = confirm_with(DiffState::Loading);
        switch_diff_unavailable(&mut confirm);
        let line = diff_line(&confirm.diff);
        assert_eq!(line, DiffLine::Failed("未连接引擎".into()));
        assert_eq!(line.text(), "版本差异算不出来：未连接引擎");
        assert!(line.is_error());
        assert!(switch_go_enabled(&confirm), "diff 断连不挡切版本");
        assert!(!diff_toggle_visible(&confirm));
    }

    /// 判据 2 的文案半边：三个数字都**照回包**，客户端不自己加和
    ///（summary.files 是总数，`files` 可能被截断成 500 条 —— 别拿 len() 当总数）。
    #[test]
    fn 摘要数字来自回包_不自己加和() {
        let r = report(
            vec![file("a.md", "added", Some(40), Some(0)), file("b.md", "modified", Some(1), Some(2))],
            (12, 340, 88),
            false,
        );
        assert_eq!(diff_line(&DiffState::Ready(Box::new(r))).text(), "+340 −88 · 12 个文件");
    }

    /// 判据 2 的清单半边：added 绿点 / deleted 红点 / modified 灰点；
    /// 二进制行写「二进制」且**不带行数**（`None` 不是 0）；renamed 带 `from_path`。
    #[test]
    fn 文件行_三种标记与二进制_renamed() {
        let added = diff_row(&file("new/SKILL.md", "added", Some(40), Some(0)));
        assert_eq!(added.mark, DiffMark::Added);
        assert_eq!(added.path, "new/SKILL.md");
        assert_eq!(added.added.as_deref(), Some("+40"));
        assert_eq!(added.deleted.as_deref(), Some("−0"));
        assert_eq!(added.binary_label, None);

        let deleted = diff_row(&file("old/SKILL.md", "deleted", Some(0), Some(88)));
        assert_eq!(deleted.mark, DiffMark::Deleted);

        let modified = diff_row(&file("research/SKILL.md", "modified", Some(12), Some(3)));
        assert_eq!(modified.mark, DiffMark::Modified);
        assert_eq!(modified.added.as_deref(), Some("+12"));

        let bin = diff_row(&file("img/x.png", "modified", None, None));
        assert_eq!(bin.mark, DiffMark::Modified, "二进制行也是 modified 的灰点");
        assert_eq!(bin.added, None, "二进制不编成 +0");
        assert_eq!(bin.binary_label, None, "binary 判的是回包的 binary 键，不是行数缺没缺");

        let mut bin_file = file("img/x.png", "modified", None, None);
        bin_file.binary = true;
        let bin_row = diff_row(&bin_file);
        assert_eq!(bin_row.binary_label, Some("二进制"));
        assert_eq!(bin_row.added, None);
    }

    #[test]
    fn renamed_把_from_path_画成箭头() {
        let mut f = file("docs/now.md", "renamed", Some(3), Some(1));
        f.from_path = Some("docs/old.md".into());
        assert_eq!(diff_row(&f).path, "docs/old.md → docs/now.md");
    }

    /// 判据 3：内核 `truncated:true` → 清单底部**一行**「只列了前 500 个改动文件」；
    /// 没截断就一行都不画（不写「共 N 个」那种废话）。
    #[test]
    fn truncated_底部一行() {
        let many = report(vec![file("f.md", "modified", Some(1), Some(0))], (537, 10, 2), true);
        assert_eq!(diff_footer(&many), Some("只列了前 500 个改动文件"));
        let few = report(vec![file("f.md", "modified", Some(1), Some(0))], (1, 1, 0), false);
        assert_eq!(diff_footer(&few), None);
    }

    /// 判据 4：清单限高 + 整层上限（同 #38 口径）。26 个改动文件展开后整层仍然
    /// 不超出窗口（清单内部滚），而少数几行时清单按内容长、不占满。
    ///
    /// **注意这是循环论证**：`switch_dialog_est_h` / `diff_list_max_h` 和生产渲染用的是
    /// 同一批常量（`SWITCH_CHROME_H` / `DIFF_LIST_MAX_H` / `DIFF_ROW_H`），这里断言的只是
    /// 「这套算式自洽、常量没被改出矛盾」，**证明不了真实渲染高度**（GPUI 实际布局由内容
    /// 撑开，估算值只是限高策略的输入）。真实「26 行不超窗」靠判据 5 的 Wayland 真桌面
    /// 肉眼截图，票面留给用户。不要把这几个断言当成渲染高度的证据。
    #[test]
    fn 二十六行展开整层不超窗口_清单内部滚动() {
        for vh in [640f32, 800., 1080.] {
            let total = switch_dialog_est_h(26, vh);
            assert!(
                total <= vh * SWITCH_DIALOG_VIEWPORT_FRAC + 0.01,
                "{vh}px 窗里整层 {total} 超了 {}",
                vh * SWITCH_DIALOG_VIEWPORT_FRAC
            );
            let list = diff_list_max_h(vh);
            assert!(list > 0. && list <= DIFF_LIST_MAX_H, "{vh}px 窗清单高 {list} 越界");
        }
        // 常见窗高（800+）下吃到上限；矮窗（640）只能给剩下的预算 —— 下降而不是撑破。
        assert_eq!(diff_list_max_h(800.), DIFF_LIST_MAX_H);
        assert_eq!(diff_list_max_h(1080.), DIFF_LIST_MAX_H);
        assert!(diff_list_max_h(640.) < DIFF_LIST_MAX_H, "矮窗要缩，不能照 240 画");
        // 3 行时不撑满：清单高度跟着内容走（上限只是上限）。
        assert_eq!(switch_dialog_est_h(3, 800.), SWITCH_CHROME_H + 3. * DIFF_ROW_H);
        // 上限本身得是正数、且小于整层预算，否则「内部滚动」根本用不上。
        assert!((200.0..=260.0).contains(&DIFF_LIST_MAX_H));
    }

    /// 票面第 3 条改动：pin 失败后展开/收起与清单**都留着** —— 同一 requestId 重试
    /// 只重发 pin，不重新算 diff（否则重试一次就闪一次骨架）。
    #[test]
    fn 切失败后展开态与清单都留着() {
        let r = report(vec![file("a.md", "modified", Some(1), Some(0))], (1, 1, 0), false);
        let mut confirm = confirm_with(DiffState::Ready(Box::new(r)));
        confirm.diff_open = true;
        confirm.busy = true;
        switch_pin_failed(&mut confirm, "tag「v9.9.9」不在或不对".into());
        assert!(!confirm.busy, "失败后按钮要能再点");
        assert_eq!(confirm.err.as_deref(), Some("tag「v9.9.9」不在或不对"));
        assert!(confirm.diff_open, "展开态不许被失败清掉");
        match &confirm.diff {
            DiffState::Ready(r) => assert_eq!(r.summary.files, 1),
            other => panic!("清单不许被失败清掉/重算：{other:?}"),
        }
    }
}
