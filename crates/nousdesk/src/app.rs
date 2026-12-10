//! 应用主体。三栏：图标条 / 会话列表 / 聊天区。
//!
//! 桌面 IM 的骨架 + 几何极简的设计语言（见 `AGENTS.md` 那节「设计参考」）。
//! 流式在 `live.rs`：SSE 合帧到 16ms 再 `cx.notify()`，这里只管把帧画出来。

// 主题接线：所有硬编码色 / 尺寸都走这里。`t()` 取的是 `Desktop::render`
// 每帧从 `ActiveSkin` 拍下来的帧内快照，不是第二个真相。
fn t() -> crate::theme::Skin { crate::theme::cur() }

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, TextareaState};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Icon, Sizable as _, Size};
// 完整的 lucide 目录在 assets 里（component 的 IconName 只是一小撮兼容子集）。
use gpui_kit::assets::IconName;
// 可选中文本。`div().child(String)` 是死的 StyledText —— 鼠标拖不动，也就复制不出来。
// 用 gpui-base 那个原始 TextView，不是 gpui-component 的兼容包装：
// 包装层根本没开放 `code_block_highlighter`（它把高亮挂在自己的主题机制上，
// 而那个机制只在 tree-sitter 那条分支里才有），拿不到就没法给代码块上色。
use gpui_kit::base::text::TextView;
use gpui_kit::prelude::FluentBuilder as _;
// `on_hover` / `on_click` 这些不是 Div 自带的方法，是这条 trait 给的，得显式拿进来。
use gpui_kit::prelude::StatefulInteractiveElement as _;
use gpui_kit::*;
use nous_engine::link::Link;
use nous_engine::media::ColorMode;
use nous_engine::pins::PinClient;
use nous_engine::types::{ConfigPatch, Entry, ModelRef, Session, Unread};
use nous_engine::{EngineClient, EngineError};
use smol::Timer;

use crate::nav_ui::SessionNav;
use crate::rail_icons::RailIcon;
use crate::recent::Recent;

pub(crate) mod scrollbar;

/// 台账 / 摘要行里那些「点一下做一件事」的回调类型。
///
/// 写成别名是为了 `Option<...>` 能干净地穿过 `stop_group_head`：
/// clippy 的 `type_complexity` 对裸 `Option<Box<dyn Fn(..)>>` 会报（基线不新增）。
type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// 窗口窄到这个宽度以下就不画「你问过的」目录列了 —— 让出来的宽度给聊天区。
///
/// 图标条 60 + 会话列表 253 + 目录列 240 + 聊天区：960 时聊天区还剩 400 出头，
/// 再窄就只剩一格，不如把目录列收起来（窄窗里目录列不给，跳到哪一轮靠主视图滚动）。
///
/// **这是「没地方放」，不是「不想看」**：用户手动折叠走 [`nav_column_shown`] 的
/// `folded` 那一半（demo `demo/nav-collapse` 方案 1，见 `decisions.md`）。
/// 两件事不合并：窄窗是「没地方放」，手动折叠是「不想看」，各走各的判据。
pub(crate) const NAV_COLUMN_MIN_W: f32 = 960.;

/// 工具卡窄态的分界。**2026-12-07 起恒为无穷**：用户拍板「大屏小屏都要 demo
/// `desk-a2-narrow` 方案 B 那种」（每块一行半 + 点块弹明细浮层），宽态那套 11a/11
/// 的左列时刻 + 读数栏不再按宽度出现 —— 时间轴骨架还在，读数栏 / callId / 正文
/// 统一收进浮层。反悔点：想恢复按宽度分档，把它改回 520. 即可（分档代码原样保留）。
pub(crate) const TOOL_CARD_NARROW_W: f32 = f32::INFINITY;

/// 当前轮那张工具卡的身份键（历史轮用「这一轮第一个 callId」当键）。
pub(crate) const LIVE_ROUND: &str = "live";

/// 这一帧画不画「你问过的」目录列。
///
/// 两个闸串联：**手动折叠优先**（用户说了不想看），**其次才是窗口放不下**。
/// 渲染层只认这一处判定 —— `render()` 画不画这一列、聊天区算宽度要不要扣
/// `nav_ui::NAV_W`，都从这里取，别各写一遍 `if`。
pub(crate) fn nav_column_shown(viewport_w: f32, folded: bool) -> bool {
    !folded && viewport_w >= NAV_COLUMN_MIN_W
}

/// 收起之后那颗「展开目录」的入口画不画。
///
/// 窗口本来就放不下这一列时不画：点了只会立刻撞回 960 那道闸，等于骗人点一下。
pub(crate) fn nav_expand_shown(viewport_w: f32, folded: bool) -> bool {
    folded && viewport_w >= NAV_COLUMN_MIN_W
}

/// 「↻ 已重连」那条绿条在场多久（Desk#62）。一闪即隐，别让它变成常驻状态栏。
const LINK_FLASH: Duration = Duration::from_millis(1200);

/// 断线退避时「等一片」的长度。
///
/// 250ms 而不是一整段 `Timer::after(backoff)`：**「立即重试」得在人能感觉到的
/// 时间里生效**（点下去最多 250ms 就去连），倒计时也才有一秒一格的余地。
const LINK_SLICE: Duration = Duration::from_millis(250);

/// 窗口窄到这个宽度以下，Template 页的**类别树**就从常驻一栏收进「类别」抽屉。
///
/// 图标条 56 + 类别树 248 + 模板列表 300 = 604，1280 时右栏还剩 676 够画图；
/// 960 只剩 356，640 只剩 36 —— 图和新表单就全废了。收掉类别树把这 248 让给右栏。
pub(crate) const TREE_FOLD_W: f32 = 1000.;

/// 窄窗下 Template 页中间列在哪一层：列表 → 类别 → 某类别的条目。
///
/// 宽窗不看它：三栏常驻，中间列永远是列表。窄窗装不下「类别树 + 列表 + 详情」，
/// 所以不把类别整栏折掉（折掉就只剩一个 12px 的图标，等于藏起来），改成同一列往下钻。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NarrowCol {
    /// 预设列表（默认）。
    List,
    /// 类别树（点列表头的「类别」进来）。
    Tree,
    /// 某个类别的条目（点类别树里的一行进来）。
    Items,
}

/// 窄窗下钻的「退一层」：③ → ② → ①，到头就停着（Esc 连按不会退到别处去）。
pub(crate) fn pop_narrow(col: NarrowCol) -> NarrowCol {
    match col {
        NarrowCol::Items => NarrowCol::Tree,
        NarrowCol::Tree | NarrowCol::List => NarrowCol::List,
    }
}

/// 窄窗时模板列表的宽度（宽窗用皮肤里的 `template_list_w`，默认 300）。
/// 盘面算右格宽度时也得用这一份，否则 `pane_width` 会把右格算窄 60px。
pub(crate) const TEMPLATE_LIST_W_NARROW: f32 = 240.;

// 编译期钉住两条：最小窗口宽度下目录列必须已经让位（否则「半屏」时聊天区只剩一格）；
// 最小宽度也不能小于「会话列表 + 聊天区」装得下的下限。
const _: () = assert!(NAV_COLUMN_MIN_W > crate::MIN_WINDOW_W);
const _: () = assert!(crate::MIN_WINDOW_W >= 600.);

/// 哪块面板的滚动条。加新面板就往这儿加一个分支（`ALL` 里也补一行）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Bar {
    Chat,
    List,
    Tree,
    Presets,
    /// 设置页右栏（四页共用一份滚动位置，和设置页自己的切页状态一致）。
    Settings,
    /// 归档库整页。
    Archive,
    /// 数据监控室：左列拉片 / 中列那一屏 / 右列时间线，各一份。
    DataFilm,
    DataScreen,
    DataTl,
    /// 输入框左下角那颗 DNA 打开的面板（七页正文共用）。
    Cfg,
    /// 目录列（「你问过的」那条左栏）。
    Nav,
    /// New Manual 的两张清单（模型清单 / 供应商 sheet）。
    Sheet,
    /// 分支视图的左栏。
    Branch,
    /// 输入区（写字久了要自己滚，不能把聊天区顶到零）。
    Composer,
    /// 发件箱抽屉里那列条目（Desk#60）。
    Outbox,
}

impl Bar {
    /// 一个不落、顺序无所谓 —— 只用来定数组长度和初始化。
    pub(crate) const ALL: [Bar; 15] = [
        Bar::Chat,
        Bar::List,
        Bar::Tree,
        Bar::Presets,
        Bar::Settings,
        Bar::Archive,
        Bar::DataFilm,
        Bar::DataScreen,
        Bar::DataTl,
        Bar::Cfg,
        Bar::Nav,
        Bar::Sheet,
        Bar::Branch,
        Bar::Composer,
        Bar::Outbox,
    ];

    pub(crate) const COUNT: usize = Bar::ALL.len();

    pub(crate) fn idx(self) -> usize {
        self as usize
    }
}

use crate::config::Config;
use crate::live::Live;
use crate::md::{chat_md, code_copy_button, code_highlighter, md_style, strip_harness};

// 默认主题的几个固定色。
//
// ⚠️ 这几个是「默认主题」的取值：`theme.rs` 的 `Theme::DEFAULT` 抄了同样的数字，
// 并有测试钉住两边一致。只在这里改色 = 主题卡片的色块和界面不符。
#[allow(dead_code)]
pub(crate) const SIDEBAR_DARK: u32 = 0x2e2e2e;
#[allow(dead_code)]
pub(crate) const LIST_BG: u32 = 0xf7f7f7;
#[allow(dead_code)]
pub(crate) const CHAT_BG: u32 = 0xededed;
#[allow(dead_code)]
pub(crate) const BUBBLE_ME: u32 = 0x95ec69;
#[allow(dead_code)]
pub(crate) const BUBBLE_OTHER: u32 = 0xffffff;
pub(crate) const MUTED: u32 = 0x999999;
/// 默认主题的强调绿：左栏选中图标就是这个颜色。
pub(crate) const ACCENT_GREEN: u32 = 0x07c160;

// 三栏的固定宽度。**右格宽度靠它们算出来**（`board_art::pane_width`），
// 所以改这里就必须同步那份表 —— 不然 New Manual 盘面的 cqmin 会算错。
//
// ⚠️ 这四个是「默认主题」的栏宽：`theme.rs` 的 `Skin::DEFAULT` 抄了同样
// 的数字并有测试钉住。渲染层已经改成读 `t().rail_w` 等 token，这些常量
// 只留作测试基准，别再在别处引用。
#[allow(dead_code)]
pub(crate) const ICON_BAR_W: f32 = 60.;
#[allow(dead_code)]
pub(crate) const SESSION_LIST_W: f32 = 280.;
#[allow(dead_code)]
pub(crate) const PRESET_TREE_W: f32 = 248.;
#[allow(dead_code)]
pub(crate) const TEMPLATE_LIST_W: f32 = 300.;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Chats,
    Templates,
    Triggers,
    /// 数据监控室：六个数据屏 + 归档库搬进桌面端（`data_console.rs`）。
    Data,
    /// 资源：技能 / 提示词 / 扩展（方案 03：内容 / 扩展两段）。
    Resources,
    /// 元素库：组 / 包（方案 01：两段清单 + 右栏详情）。一份 JSON 一个元素。
    Elements,
}

/// 轻提示的性质：成功绿 / 失败红。
///
/// 用枚举而不是 `bool`：两个调用点都写 `true` / `false` 的时候，谁也看不出来
/// 那个 flag 是什么意思（评审 J1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoticeKind {
    /// 做成了 / 只是告知（绿）。
    Info,
    /// 失败了（红）。
    Error,
}

/// 全局轻提示的状态：文案 + 性质 + 一个代号。
///
/// 自动收起是「每弹一条挂一个 4 秒定时器」，难点在**连弹两条**：第一条的定时器
/// 不许在第二条头上把提示收掉。所以每条提示带一个代号，定时器只收自己等的那一条。
#[derive(Debug, Default)]
pub(crate) struct NoticeState {
    shown: Option<(String, NoticeKind)>,
    token: u64,
}

impl NoticeState {
    /// 弹一条，返回这次定时器该等的代号。旧定时器回来时代号对不上，什么都不做。
    pub(crate) fn show(&mut self, text: impl Into<String>, kind: NoticeKind) -> u64 {
        self.shown = Some((text.into(), kind));
        self.token += 1;
        self.token
    }

    /// 定时器到点：收掉自己等的那一条，返回收没收。
    pub(crate) fn expire(&mut self, token: u64) -> bool {
        if token != self.token || self.shown.is_none() {
            return false;
        }
        self.shown = None;
        true
    }

    /// 眼下在场的那条（文案 + 性质）。
    pub(crate) fn current(&self) -> Option<&(String, NoticeKind)> {
        self.shown.as_ref()
    }
}

/// 一次引擎调用的失败：引擎回了 `{error}`，还是任务本身挂了（tokio 那边）。
///
/// 两类的文案来源不同 —— 前者是引擎原文（一个字都不许改），后者是我们自己的
/// 「任务挂了」—— 所以由调用方决定画到哪（轻提示 / 归档库页头）。
enum EngineFailure {
    Engine(EngineError),
    Task(String),
}

/// 左栏这一帧画出来的「键盘可达顺序」：会话 id 和它在滚动容器里的孩子序号。
///
/// 渲染时写、按键时读。为什么不在按键时另算一遍：搜索模式下中间还插了分组标题
/// （「置顶 · 2」「更早 · 147」），行号≠孩子号，两份逻辑各自维护迟早对不上；
/// 而每帧重算一份也就 149 个 `i64`。
#[derive(Default, Debug)]
struct ListIndex {
    ids: Vec<i64>,
    /// 跟 `ids` 一一对应：这一行是滚动容器的第几个孩子（分组标题也占位置）。
    slots: Vec<usize>,
}

impl ListIndex {
    fn push(&mut self, id: i64, slot: usize) {
        self.ids.push(id);
        self.slots.push(slot);
    }

    fn pos(&self, id: i64) -> Option<usize> {
        self.ids.iter().position(|x| *x == id)
    }

    /// 从 `current` 往 `delta` 拇一格。到头就停在原地（不绕回），因为列表的
    /// 首尾有语义（最上面是「最近在聊」），绕回去等于把人吓一跳。
    /// `current` 不在名单里（选中的那条被搜索过滤掉了）时：向下 → 第一条，向上 → 最后一条。
    fn step(&self, current: Option<i64>, delta: i32) -> Option<(i64, usize)> {
        if self.ids.is_empty() {
            return None;
        }
        let last = self.ids.len() - 1;
        let next = match current.and_then(|id| self.pos(id)) {
            Some(p) if delta > 0 => (p + 1).min(last),
            Some(p) => p.saturating_sub(delta.unsigned_abs() as usize),
            None if delta > 0 => 0,
            None => last,
        };
        Some((self.ids[next], self.slots[next]))
    }
}

/// 聊天区底部那条红条（`turn_error`）：两种来源，重试语义不同。
///
/// - `Message`：这一轮生成失败 —— 重试 = 把上一条**原样**再发一遍（同锚重放）；
/// - `Stop`（Desk-A5）：停止请求失败（网络 / HTTP）—— 重试 = **原样再发一次 abort**。
///   引擎自己的幂等顶住重复（已有终态回同一个回执），Desk 不自造业务字段。
#[derive(Debug, Clone)]
enum TurnError {
    Message(String),
    Stop(String),
}

/// 最近一次「发出去的」那条消息（Desk#61）。
///
/// 锚只在这里生成一次，之后**重发、重试、红条上的「重试」全部原样复用** ——
/// 引擎拿同一个 `requestId` 认出这是同一次提交的重放，不会落第二条（`坑.md` 99）。
#[derive(Debug, Clone)]
struct Pending {
    session: i64,
    text: String,
    anchor: String,
}

/// Desk fork：确认面板要分叉的那一次调用。
///
/// 分叉点 = 这次调用的**结果 entry**（引擎 `at` 就是它，可见范围 `id <= at` 含它）。
/// 还在跑的调用没有结果 entry，不给入口 —— 引擎也只在会话空闲时才允许分叉（409）。
#[derive(Debug, Clone)]
pub(crate) struct ForkPoint {
    /// 从哪条会话分出去。
    session: i64,
    /// 分叉点那条 entry（工具结果）。
    entry: i64,
    /// 这次调用是谁（面板上写「从 bash 之后」）。
    tool: String,
    /// 父会话的名字（面板上写「从 test5」）。
    from: String,
    /// 新分支的名字（默认名打底，面板里可编辑；提交时 trim，空拦下）。
    name: String,
}

impl ForkPoint {
    /// 默认名：`父会话名 · 从 <工具> 分叉`。
    ///
    /// 2026-11-19 反转：面板里有输入框了（用户拍板），默认值只是初值 ——
    /// 要改就当场改，分叉完也能在会话列表右键「重命名」。
    fn default_name(from: &str, tool: &str) -> String {
        let tool = tool.trim();
        if tool.is_empty() {
            format!("{from} · 分叉")
        } else {
            format!("{from} · 从 {tool} 分叉")
        }
    }
}

/// Desk fork：一条分支会话的**继承段** —— 父会话里分叉点及之前的 entry。
///
/// 引擎不复制 entry、也不把父链历史放进 `entries[]`（0.1.50 实测：子会话 `entries: []`），
/// 所以这一段由客户端拉父会话 + 截到 `at`；**只读展示**，不写回本地历史、不参与分页。
#[derive(Debug, Clone)]
pub(crate) struct Inherited {
    parent: i64,
    at: i64,
    name: String,
    /// 老的在前（跟 `entries` 同一个方向）。
    entries: Vec<Entry>,
}

/// 重连等待里的一片之后，循环该干什么（`start_stream` 那条循环用）。
enum LinkStep {
    /// 还没到点，继续等。
    Wait,
    /// 到点了（退避走完 / 点了「立即重试」）：去连。
    Connect,
    /// 会话已经换掉 / 窗口没了：干净退场。
    Leave,
}

/// 一次发送的结局（`spawn_send` 的循环只产出这四种，Desk#61 + Desk#60）。
enum SendEnd {
    /// 送达：正文走 SSE。
    Sent,
    /// 没送出去，但**消息不能丢**：进发件箱（退避预算用完了仍在报网络错 / 5xx / 429）。
    Queued(nous_engine::EngineError),
    /// 请求本身被拒（4xx 一类）：红条照旧，不重试、不入队。
    Failed(nous_engine::EngineError),
    /// **结果未知**（评审 2026-12-05 P0-2）：`handle.spawn(...)` 的 `JoinError` —— 进程
    /// 在退、runtime 停了、任务 panic。可能已经落进引擎，也可能一个字都没发出去。
    /// 所以：**不许当 `Sent`**（那是把一句没发出去的话记成已发送），也不弹红条
    /// （没有证据说它失败）。只记日志，让「↻」自己退场。
    Unknown(String),
}

/// 等下一次重连：一片一片地喂状态机，直到「到点了」或「这条会话不归我们了」。
///
/// 返回 `true` = 可以再去连一次；`false` = 该退场。
async fn wait_link(this: &gpui::WeakEntity<Desktop>, cx: &mut gpui::AsyncApp, id: i64) -> bool {
    loop {
        Timer::after(LINK_SLICE).await;
        match this.update(cx, |this, cx| this.link_wait_step(id, LINK_SLICE, cx)) {
            Ok(LinkStep::Wait) => {}
            Ok(LinkStep::Connect) => return true,
            // `Leave`，或者实体没了（窗口关了）：都别再去连。
            _ => return false,
        }
    }
}

/// 启动时 `NOUS_DESKTOP_OPEN=triggers-*` 那个验界面钩子。
///
/// 五个值分别对应一件要截图对照 demo 的事：详情（Desk#37）、代码层编辑态（#66）、
/// **流水宽层**（#65）、**试跑宽层**（#40）、**引用宽层**（#69）。只为验界面，不是功能。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum VerifyHook {
    #[default]
    None,
    Detail,
    Code,
    Fires,
    Test,
    Refs,
}

impl VerifyHook {
    /// 环境变量的值 → 钩子。不认识的值（包括不设）就是 `None`。
    fn of_open(open_at_start: &str) -> Self {
        match open_at_start {
            "triggers-history" => Self::Detail,
            "triggers-validate" => Self::Code,
            "triggers-fires" => Self::Fires,
            "triggers-test" => Self::Test,
            "triggers-refs" => Self::Refs,
            _ => Self::None,
        }
    }
}

impl Desktop {
    /// 验界面钩子的**唯一**分发处（以前是五份逐字重复的 `if`）。
    ///
    /// 行为与以前逐个 `*_for_verify` 包装完全一致：详情 = 选中并进详情层；
    /// 代码 = 再进编辑态；流水 / 试跑 / 引用 = 选中后开对应宽层。
    fn run_verify_hook(
        &mut self,
        hook: VerifyHook,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match hook {
            VerifyHook::None => {}
            VerifyHook::Detail => self.select_trigger(name, cx),
            VerifyHook::Code => {
                self.open_code(name, window, cx);
                self.triggers.code.editing = true;
                cx.notify();
            }
            VerifyHook::Fires => {
                self.select_trigger(name, cx);
                self.open_fires(name, cx);
            }
            VerifyHook::Test => {
                self.select_trigger(name, cx);
                self.open_test(name, window, cx);
            }
            VerifyHook::Refs => {
                self.select_trigger(name, cx);
                self.open_refs(name, cx);
            }
        }
    }
}

pub struct Desktop {
    pub(crate) engine: Option<Arc<EngineClient>>,
    /// 上游工作台的状态（订阅 / 概览 / 挑选篮 / 结果单）。**不存订阅真相** ——
    /// 真相在技能私库的 `sources.json`，这里只是最近一次读回来的投影。
    pub(crate) upstream: crate::upstream::UpstreamState,
    pub(crate) sessions: Vec<Session>,
    /// 上面那份列表是什么时候拉回来的。引擎的 `busy` 只在**新鲜**时算「此刻在跑」
    /// （一轮跑完最多要 3 秒才从 `busy` 里消失）。
    pub(crate) sessions_at: Option<std::time::Instant>,
    pub(crate) selected: Option<i64>,
    entries: Vec<Entry>,
    entries_loading: bool,
    entries_error: Option<String>,
    /// Desk#100：`GET /v1/entries` 的分页（游标在 `paging::Paging` 里，**没有页码**）。
    /// 首屏一页，主视图滚到顶附近再往回翻；游标是引擎给的不透明串，原样回传。
    paging: crate::paging::Paging,
    /// Desk#100：内容前插之后要把视口钉回哪一条（按 durable id，不按下标）。
    anchor: Option<crate::paging::Anchor>,
    /// 挂锚时的帧号：`flush_anchor` 要等布局刷一帧才拿得到新坐标。
    anchor_frame: u64,
    /// 自增帧号（只在 `render` 里涨）。挂锚 / 补像素靠它判断「布局刷了没有」。
    frame: u64,
    pub(crate) error: Option<String>,
    /// **这一轮生成失败**（模型 400、task_failed、没答上来）：画在聊天区底部，
    /// 带「重试」。跟 `error`（连引擎失败、带「改哪个配置文件」提示）不是一条通道 ——
    /// 把「模型订阅过期」说成「连不上 + 去改配置」会把用户带到沟里（真踩过）。
    ///
    /// Desk-A5（#84）：停止失败也是这一条通道（`Stop` 变体，重试 = 原样再发一次
    /// abort，**不新造业务字段** —— 引擎自己的幂等：已有终态回同一个回执）。
    turn_error: Option<TurnError>,
    pub(crate) loading: bool,
    input: Entity<TextareaState>,
    /// 正在生成的那几条助手消息（流式；onYield 的多段各一条，#80）。
    live_messages: Vec<crate::session_state::MessageState>,
    /// 共享给 tokio 任务的流式状态。
    live_state: Live,
    /// 有没有一条流正在跑，防止重复点火。
    streaming: bool,
    /// 最近一次「发出去的」那条：会话 + 正文 + **幂等锚**。
    /// 红条上的「重试」与静默重发都复用它 —— 重放同一个 `requestId`，
    /// 引擎只答一次（`坑.md` 99）；换锚就是「再发一遍」= 两条用户消息。
    pending: Option<Pending>,
    /// 静默幂等重试（Desk#61）：此刻在不在退避、第几次、这一轮还作不作数。
    retry: crate::retry::State,
    /// Desk-A5（#84）：停止的本地状态机（可停止 / 请求中 / 收尾中 / 已停止 / 失败）。
    /// 停止是请求：收据与状态以引擎事件为准（run/task durable 终态），不凭本地布尔。
    stop: crate::stop_state::StopState,
    /// run 还在场吗（快照归账后更新；afterRun 期间 run 在场、输入区可发 ——
    /// 停止的可见性判据「run 在场」而不是 `streaming`，后者不含 afterRun）。
    run_live: bool,
    /// Desk-A5 修复：本轮还在等**第一份带 `run` 的基线**。
    /// 发送时置真；快照里看见 run 就清。老引擎轮内不补快照 —— 第一次收到助手侧
    /// 内容时主动断流重连换一份（见 16ms 循环的 `baseline_wanted` 那段）。
    baseline_wanted: bool,
    /// 本轮发送那一刻 `snapshots_applied` 的读数：判断手里的基线是不是**发送之后**
    /// 读的（`StopEvidence::snapshot_after_round`）。
    round_baseline_snapshots: u64,
    /// Desk-A5（#84）：停止的范围（run / afterRun / 工具 / 后台常驻 / 排队输入），
    /// 由快照派生（`stop_state::Scope::from_state`）。摘要行与台账只读这一份。
    stop_scope: crate::stop_state::Scope,
    /// 这次停止开始的时刻（收尾计时的起点；回执 ≠ 终态，所以从点下那一刻算）。
    stop_began: Option<std::time::Instant>,
    /// 这次停止尝试到第几次（失败卡的 `ATTEMPT n`；每次 `begin` +1）。
    stop_attempt: u32,
    /// 半截正文多少字（run 收场后 `live_messages` 会清掉，这里留一份给「半截 N 字已留」）。
    stop_partial: usize,
    /// 范围摘要行展开着没有（点开才是三段归属；点栏外 / Esc 收起）。
    stop_scope_open: bool,
    /// 运行台账（demo 方案 11 的二级视图，⌘.）开着没有。
    ledger_open: bool,
    /// 收尾计时的 1 秒循环在不在跑（只为刷新 `收尾 0:12`，不重画别的）。
    stop_ticking: bool,
    /// 乐观气泡账：submissionId（durable）→ 本地插的那条用户气泡正文。
    /// Desk-A5：abort 撤回排队输入（`onAbort: withdraw`）时凭它撤气泡 ——
    /// 靠 durable id 关联，不用正文匹配（同一条正文可以发两次）。
    /// `keep` 的项留在表里，下一轮被答时历史整份替换气泡，不重复。
    optimistic: std::collections::HashMap<i64, String>,
    /// 聊天区的滚动位置：新消息进来要跟着到底。
    scroll: ScrollHandle,
    /// 左栏会话列表的滚动句柄（列表以前是 `overflow_hidden`，压根不能滚）。
    list_scroll: ScrollHandle,
    /// Template 页列表的滚动句柄。
    pub(crate) presets_scroll: ScrollHandle,
    /// Template 页类别树的滚动句柄。
    pub(crate) tree_scroll: ScrollHandle,
    /// 设置页右栏的滚动句柄（四页共用一个位置，切页不重置）。
    pub(crate) settings_scroll: ScrollHandle,
    /// 分支视图左栏的滚动句柄。
    pub(crate) branch_scroll: ScrollHandle,
    /// 归档库整页的滚动句柄（切页/刷新不重置位置）。
    archive_scroll: ScrollHandle,
    /// 输入区的滚动句柄：字写多了在卡片里滚，不再把聊天区顶成零。
    composer_scroll: ScrollHandle,
    /// 每块滚动面板两位：鼠标在不在上面 / 滚动条在不在场（淡出那 250ms 里也得在场）。
    /// 按 `Bar` 索引 —— 加面板只加枚举项，不再加一堆平行字段。
    pub(crate) bars: [scrollbar::BarState; Bar::COUNT],
    /// 输入区悬停提示两位：鼠标在不在输入区上 / 提示字在不在场（淡出那 250ms 里也得在场）。
    composer_hover: bool,
    composer_hint: bool,
    /// 长粘贴选择条（Desk#63 · demo 08-B / Desk#73）：**按会话暂存**，切走不丢、换回来还在；
    /// 只有「整段入消息 / 转附件成功 / 取消 / 发送出去」才真的清掉（评审 2026-12-05 P0-1）。
    paste: crate::attachments::Stash,
    /// Desk#73：此刻在飞的那一次上传（状态机纯逻辑在 `attachments::Upload`）。
    /// `None` = 没在传。取消 / 切会话都会涨代号，迟到回包对不上就丢掉。
    paste_upload: Option<crate::attachments::Upload>,
    /// D3/D4：气泡卡片用的附件元数据，按 id 缓存。`GET /v1/resources/:id`
    /// 是这条数据的唯一来源；拉不到就不画 bytes/mime（正文引用仍照常渲染）。
    resource_meta: std::collections::HashMap<String, serde_json::Value>,
    /// 上传代号：每次起新的一趟 +1，取消也 +1（单调用来隔开迟到的回包）。
    paste_upload_gen: u64,
    /// 输入框上一次看到的**字数**：`on_paste` 没拦到时（异步剪贴板兜底）靠它算增量。
    paste_len: usize,
    /// 本机「最近打开过哪几条」：只喂排序，见 `recent.rs` 的模块注释。
    recent: Recent,
    /// 输入框草稿 + 清空/大改写前的快照（票 #59 · demo 02-C）。**纯本机**：
    /// 不写引擎、不上报、不进 `desktop.toml`，见 `draft_store.rs` 的模块注释。
    drafts: crate::draft_store::Store,
    /// 输入框里这段文字**属于哪个会话**。切会话靠它把旧文本存回正确的会话，
    /// 而不是记到刚点开的那条头上。`None` = 还没归过账。
    draft_for: Option<i64>,
    /// 上一次采样到的文本。判「清空 / 大改写」拿它当 `before`（快照存的是它，不是新文本）。
    draft_seen: String,
    /// 草稿有改动还没写盘。
    draft_dirty: bool,
    /// 上一次把草稿写盘的时刻（`None` = 这个进程还没写过）。配合
    /// `draft_store::should_flush` 做 400ms 节流。
    draft_flushed_at: std::cell::Cell<Option<std::time::Instant>>,
    /// 「补尾」定时器已经点着了没有：节流丢掉的那一次改动靠它在 400ms 后兑一次，
    /// 别一次输入起一堆定时器。
    draft_timer: bool,
    /// 切会话后要填回输入框的那段草稿。`set_value` 要 `&mut Window`，而切会话那条路
    /// （`select_session_inner`）拿不到 —— 所以在这里停一帧，`render` 开头搭上。
    draft_fill: Option<String>,
    /// 这一帧 `draft_fill` 装的是**新内容**（Desk#73 上传成功 / 失败回填），填完要记草稿；
    /// 切会话恢复旧草稿时是 `false`（那段本来就在盘上，别再存一份快照）。
    draft_fill_is_new: bool,
    /// 输入区上方那块「草稿历史」浮层面板开着没有。
    drafts_open: bool,
    /// 键盘是否停在会话列表上（↑↓ 换会话、↵ 回输入框、Esc 回搜索框）。
    /// 从搜索框按 ↓、或者鼠标点一行都会把它立起来。
    list_keys: bool,
    /// 这一帧画出来的行序（供键盘导航用）。`RefCell` 是因为渲染只有 `&self`。
    list_index: std::cell::RefCell<ListIndex>,
    /// 窗口几何上一次落盘的快照 + 时间。拖拽 / 缩放时每帧都在变，
    /// 不必每帧写盘 —— 变化且距上次写过 400ms 才写。关窗时 `on_app_quit` 再兑一次。
    ///
    /// `win_geom_at` 是 `Option`：`None` = 还没写过。初始化成 `Instant::now()` 会让
    /// **第一次** render（窗口还没动过）落在节流窗口里被丢掉 —— 而窗口静止之后就没有
    /// 下一帧了，于是永远不写（第一版就这么漏了）。
    win_geom: std::cell::Cell<Option<crate::window_state::WindowState>>,
    win_geom_at: std::cell::Cell<Option<std::time::Instant>>,
    /// 关闭前那次几何落盘。`Subscription` 掉了就取消，必须留字段。
    _quit_save: Option<Subscription>,
    /// 左栏的搜索框。**单行**的 `InputState`（输入区那个是多行 `TextareaState`）。
    /// 空着 = 不过滤，列表跟没有搜索这回事一样。
    search: Entity<InputState>,
    /// 输入区 `/` 面板的纯 UI 状态（光标注标 / Esc / 在途 / 写失败）。
    /// 光标由 `cmdpal` 管（命令 + 技能一条清单，同一个 ↑↓）。
    slash: crate::slash::Slash,
    /// `/` 面板的光标与收起（Desk-A7 / #86：命令 + 技能共用一条清单）。
    cmdpal: crate::commands::Palette,
    /// Desk-A7（#86）：压缩观察的当前视图。快照归账后从 `Drained.state` 抄一份
    /// （UI 只读，不在 render 里算状态）。
    compaction: crate::compaction_state::CompactionView,
    /// Desk-A7（#86）：会话级压缩设置 —— **只放引擎回包给过的那份**。
    /// 没有读端点（`wire.md`：只有 `POST :id/config` 一条），所以没写过之前这里是
    /// `None`，界面说「引擎默认」，绝不编一个数字。切会话就清（别把 A 的设置
    /// 显示在 B 头上）。
    compaction_cfg: Option<nous_engine::types::CompactionSettings>,
    /// 「自动压缩设置」浮层开着没有 / 在不在写 / 写失败那句话。
    compaction_open: bool,
    compaction_busy: bool,
    compaction_error: Option<String>,
    /// 压缩那张卡的几何（浮层挂在整窗，坐标靠它算，见 `drafts_overlay` 同一个理由）。
    compaction_anchor: ScrollHandle,
    /// `GET /v1/skills` 的结果。`None` = 还没拿到 / 拿失败；面板此时给一行提示。
    skills: Option<nous_engine::types::Skills>,
    /// 面板当前过滤出的行（命令 + 技能，一条清单）。每次 `render` 现算，
    /// 键盘 ↵ 和点击都认它 —— 「看到的」和「选中的」不会对不上。
    slash_rows: Vec<crate::commands::Row>,
    /// 上面那行里技能占几条（渲染时在命令段和技能段之间画分隔标题）。
    slash_skills: usize,
    /// `GET /v1/skills` 在不在路上。一次只发一笔，别在 render 里反复点火。
    skills_loading: bool,
    /// 清单拉失败的一句话。有它就不重试（否则「失败 → notify → 再拉」是个死循环）。
    skills_error: Option<String>,
    /// 设置页「默认模型」的数据源（`GET /v1/models`），连接时拉一次，
    /// 写成功用 `PUT /v1/default` 的回包覆盖 `default`（票 #17 判据 1）。
    pub(crate) default_models: Option<nous_engine::types::Models>,
    /// 输入区左下角那颗 DNA 图标点开的「这条对话的设置」。
    /// 这里只放界面状态（看哪页 / 清单 / 在途）；配置值本身在 `sessions` 里，那才是真相。
    cfg: crate::config_panel::Panel,
    /// 左栏当前页：聊天 / Template 页。
    pub(crate) tab: Tab,
    /// 底部「≡ 更多」菜单开着没有。
    pub(crate) menu_open: bool,
    /// 「从模板起」那张模板清单开着没有（`＋` 菜单的第二项）。
    /// 它是左栏里的一块浮层，不是第二级菜单 —— 见 `preset_pick_overlay`。
    pub(crate) preset_pick: bool,
    /// 「复制这条会话」在途。防连点：`Ctrl+D` 按住会自动重复，不挡的话一秒能建十条。
    pub(crate) copying: bool,
    /// 右栏是不是在显示全局设置（整页替换聊天区，左栏不动）。
    pub(crate) settings_open: bool,
    /// 设置页左边选的那一项。
    pub(crate) settings_tab: crate::settings::SettingsTab,
    /// 关于页的二级 tab（概览 / 插件）。
    pub(crate) about_tab: crate::settings::AboutTab,
    /// 插件页当前选中的条目名（引擎模块名 / 依赖图的节点名，不是显示名）。
    /// 可以是库（图里有、capabilities 里没有）—— 分类在 `plugin_page.rs`。
    pub(crate) about_selected: Option<String>,
    /// 窄窗时插件列表 → 详情的输入状态：详情开着时不画列表。
    pub(crate) about_detail_open: bool,
    /// 插件页的文档阅读列（方案 03「右滑阅读」）。缓存与状态在 `plugin_doc.rs`。
    pub(crate) plugin_doc: crate::plugin_doc::PluginDoc,
    /// 插件页的「关系」块（`GET /v1/modules/graph`）。只拉一次，状态在 `plugin_graph.rs`。
    pub(crate) plugin_graph: crate::plugin_graph::PluginGraph,
    /// 插件页的「版本对照」（`GET /v1/modules/updates`）。进页面拉一次、可手动重查，
    /// 状态与「怎么说」都在 `update_check.rs`。
    pub(crate) update_check: crate::update_check::UpdateCheck,
    /// 插件页搜索框（01）：常驻，敲字只重排列表、不发请求。
    pub(crate) plugin_search: Entity<InputState>,
    /// 只看有问题的（02）：开关状态，纯本地视图。
    pub(crate) plugin_only_problems: bool,
    /// 复制插件信息的预览浮层：模块名。`None` = 没开。
    pub(crate) plugin_copy: Option<String>,
    /// 正在飞的启停请求（模块名）。防连点；回来重拉 capabilities 才解锁。
    pub(crate) plugin_toggle_flying: Option<String>,
    /// 当前主题。启动时从 `theme.toml` 读进 `theme::ActiveSkin` 这个 Global；
    /// 这里留一份只是给设置页判断「哪张卡片在选中态」用。
    /// **渲染层不读这个字段**，一律 `crate::theme::cur()` 取帧内快照。
    pub(crate) theme_name: crate::theme::ThemeName,
    /// 声音偏好（`sound.toml`）。**这里是唯一的内存副本**：每次改动先落盘再改它。
    /// 渲染层不直接读它做判断 —— 判断在 `sound::chime` 里，这条只是给设置页画开关。
    pub(crate) sound: crate::sound::Prefs,
    /// 设置页底部的一行反馈：文案 + 是不是错。
    pub(crate) settings_msg: Option<(String, bool)>,
    /// 头像的图层缓存（`avatar.rs`）。按「实际画出来的那组图层 + 尺寸」缓存成品，
    /// 按 `(包, 层路径)` 缓存下载过的图层。
    ///
    /// `RefCell` 是因为渲染是 `&self`，而列表行 / 消息行现画头像要往成品缓存里写。
    /// 没有跨 await 借用（设置页那些 `&mut self.avatars` 都是同步调用），不会撞 borrowing 冲突。
    pub(crate) avatars: std::cell::RefCell<crate::avatar::AvatarCache>,
    /// 「头像」页的本地偏好（`avatar.toml`）：左轨位置、用哪套、哪种模式。
    pub(crate) avatar_prefs: crate::avatar::AvatarPrefs,
    /// 「头像」页里「人工挑选」那一列的选中：`(层序号, 形状序号, 配色)`。
    pub(crate) avatar_picks: Vec<(u32, u32, Option<String>)>,
    /// 「换一张」轮的种子序号（偏好只存模式与套装，不存这张脸）。
    pub(crate) avatar_seed: u32,
    /// 正在飞的取图请求（键是 `包/层路径`），防连点、防同图重复下载。
    pub(crate) avatar_flying: std::collections::HashSet<String>,
    /// 对话页头像要用的那套（`robohash-robots`）：清单问过没有、元素库读过没有。
    /// 设置页自己会拉；对话页不能指望用户先去设置页逛一圈（那才是黑头像的老坑）。
    pub(crate) chat_avatar_ready: bool,
    /// 元素库列表读过一次没有（对话页只拉一次，之后共用设置页的刷新）。
    pub(crate) chat_avatar_asked: bool,
    /// 对话页头像链路的诊断位（一次性日志用，避免每帧刷屏）：
    /// bit0=开始 bit1=元素库没数据 bit2=包已定 bit3=清单落地 bit4=齐了 bit5=解码失败。
    pub(crate) chat_avatar_stage: u8,
    /// 启动竞速的补拉机会（只有一次）：第一帧渲染时引擎往往还没连上，
    /// 那次 `load_elements` 直接报「还没连上引擎」就丢了 —— 连上后用这一位补一发。
    pub(crate) chat_avatar_retry: bool,
    /// 清单请求在路上（防每帧重复发：`asked` 要等回包才变 true）。
    pub(crate) chat_avatar_pkg_flying: bool,
    /// 归档库页开着没有（右栏整页）。优先级：设置 > 归档库 > New Manual > 聊天。
    pub(crate) archive_open: bool,
    /// 归档库页的状态（数据 / 载入中 / 错误原文 / 选中行）。
    pub(crate) archive: crate::archive_page::ArchivePageState,
    /// 数据监控室（左列第四个入口）的全部状态：五份数据 + 屏 + 拉片档 + 时间线。
    pub(crate) console: crate::data_console::ConsoleState,
    /// 版本不匹配横幅的「详情」展开了没有（方案 B：横幅一行 + 可展开的第二行）。
    pub(crate) contract_banner_open: bool,
    /// 「资源」页（一个图标、内容 / 扩展两段）的全部状态。
    pub(crate) resources: crate::resources::ResourceState,
    pub(crate) elements_state: crate::elements::ElementState,
    /// 「撕原件」危险确认的状态机（票 #3）。本票只负责把它接到引擎上。
    pub(crate) purge_confirm: crate::archive_confirm::PurgeConfirm,
    /// 「归档并撕原件」确认框的输入框。和 `rename_input` 同一个套路：
    /// `Desktop` 持有一份复用，打开时填当前会话名，不每开一次新建 `Entity`。
    pub(crate) purge_input: Entity<InputState>,
    /// 「重命名会话」弹层（居中对话框）。输入框单独存一个复用 —— 每开一次不新建
    /// `Entity`，焦点也好管。
    pub(crate) rename_box: crate::rename_box::RenameBox,
    pub(crate) rename_input: Entity<InputState>,
    /// Template 页：归档 / 彻底删的二确认（分步两屏）。
    pub(crate) preset_confirm: crate::preset_confirm::PresetConfirm,
    /// Template 页：改类别弹层。`Some` = 开着。
    pub(crate) cat_edit: Option<crate::templates::CatEditDraft>,
    /// Template 页的编辑器（C1 工作台）。`open == false` 时整块不画。
    pub(crate) editor: crate::editor::EditorState,
    /// 启动时（`NOUS_DESKTOP_OPEN=editor`）等列表回来就自动开编辑器，只为验界面。
    pub(crate) auto_editor: bool,
    /// 启动时（`NOUS_DESKTOP_OPEN=graph`）会话一到就进分支视图 + 开路线图。
    /// 只为验界面（真机上点两下才有弹窗，排错时省事）。
    pub(crate) auto_graph: bool,
    /// 启动时（`NOUS_DESKTOP_OPEN=upstream`）直接开在上游工作台：验死链红标 / 确认层用，
    /// 省得在 headless 里点两层。只为验界面，不是功能。
    pub(crate) auto_upstream: bool,
    /// `NOUS_AUTO_PUBLISH=1`：清单一到就把仓片抽屉拉开（只为验界面，跟 `auto_upstream` 同族）。
    pub(crate) autopublish_open: bool,
    /// 启动时（`NOUS_DESKTOP_OPEN=newcat` / `=newcat2`）把「新建类别」两步弹层直接拉起来：
    /// 1 / 2 是要停在哪一步，0 = 不拉。只为验界面（headless 点不动鼠标）。
    pub(crate) auto_newcat: u8,
    /// 启动时（`NOUS_DESKTOP_OPEN=triggers-*`）的验界面钩子。
    ///
    /// **一个枚举 + `render` 里一处 `match`**（以前是五个 `bool` + 五份逐字重复的 `if`，
    /// 加一层就再抄一遍）。清单一到就执行一次（`std::mem::take`），只为验界面，不是功能。
    pub(crate) verify_hook: VerifyHook,
    /// Template 页：正在跑的生命周期动作（归档 / 还原 / 彻底删）的一句话。
    ///
    /// 引擎那边要 commit + push，实测**几分钟**量级；这期间列表上必须常驻一行
    /// 「正在归档 asd…」，否则用户以为点空了（AGENTS：点了没反馈算 bug）。
    pub(crate) preset_busy: Option<String>,
    /// 全局轻提示（最上层）。自动收起靠定时器 + 代号，见 [`NoticeState`]。
    pub(crate) notice: NoticeState,
    /// 启动时读到的配置（保存后跟着换）。
    ///
    /// 不叫 `cfg` —— 那个名字已经被 `config_panel` 的界面状态占了。
    pub(crate) conn: Config,
    pub(crate) host_input: Entity<InputState>,
    /// 配置里那一个引擎地址 —— 只用来显示，不存盘。
    pub(crate) engine_url: Option<String>,
    /// 引擎版本（`GET /v1/device` 的 `node`）。
    pub(crate) engine_node: Option<String>,
    /// 一次连接拿到的完整设备信息。About 面板的七个字段 + DEMO 角标都读它，
    /// 不再从别处拼第二份。
    pub(crate) device: Option<nous_engine::types::Device>,
    /// 能力表：功能面的唯一真相。连接时拉一次，失败为 `None`（全部 Unknown）。
    pub(crate) caps: Option<nous_engine::Capabilities>,
    /// Desk#14：运行时 `GET /v1/_routes` 的条数与漂移提示。
    /// 探针失败 = `None` + 空清单：fail-open，不阻塞连接。
    pub(crate) route_count: Option<usize>,
    pub(crate) route_drift: Vec<String>,
    /// 窗口在不在前台。轮询只在聚焦时跑，后台一律不动。
    focused: bool,
    /// 输入框这一帧有没有键盘焦点。render 每帧刷新一次快照，
    /// 轮询（无 `&Window`）靠它决定「别在编辑时抢焦点」。
    input_focused: bool,
    /// 当前常连着 SSE 的会话。`None` = 没连。切会话就换一个，不叠加。
    stream_for: Option<i64>,
    /// SSE 这条订阅连上没有 / 下次重连还有多久（Desk#62）。
    ///
    /// 状态机在协议层（`nous_engine::link`：纯函数、不碰 IO、不读墙钟），
    /// 这里只存**驱动出来的那一份结果**给渲染读。为什么不塞进 `EngineClient`：
    /// 谁能拿到「切没切会话 / 该 notify 谁」谁才该驱动它，而那是 `start_stream`
    /// （`decisions.md` 里「重连状态机放协议层、驱动力留在 app.rs」）。
    link: Link,
    /// 「↻ 已重连」那条绿条还在不在（`Some(token)` = 在场，定时器到号自己收）。
    link_flash: Option<u64>,
    /// 离线发件箱（Desk#60 · demo 03-B 方案 B）：发不出去的消息先落这儿，
    /// 连接回到 `Online` 的那一次跃迁上按 `created_at` 升序补发。
    /// 盘上是 `~/.local/share/nousdesk/outbox.json`，见 `outbox.rs` 的模块注释。
    pub(crate) outbox: crate::outbox::Outbox,
    /// 发件箱抽屉开着没有（纯界面状态）。
    outbox_open: bool,
    /// 一次 flush 流水线在跑。**只许一路** —— 同一锚并发两次等于白等一次 HTTP，
    /// 而且「成功就出队」会互相踩。
    outbox_busy: bool,
    /// 抽屉里那条正文输入框（编辑用）。和 `rename_input` 同一个套路：复用一份。
    /// 这里是**多行**（`TextareaState`）：编的是一条消息，单行框改长文会一行滚到底。
    outbox_input: Entity<TextareaState>,
    /// 抽屉里那列条目的滚动位置 / 滚动条两位。
    outbox_scroll: ScrollHandle,
    /// Desk-A4（#83）：忙时投递面板（demo 2.0 方案 07「Ctrl K 投递面板」）。
    /// 纯界面状态（开着没有 / 哪个 tab / 光标行）；事实仍归 `outbox` / `session_state`。
    delivery: crate::delivery::Delivery,
    /// 上一次发送被引擎**拒收**（4xx）的证据：面板里那行「同锚重试」。
    /// 正文与锚的真相仍在 `pending`，这里只记状态码 + 引擎原话（不存第二份正文）。
    reject: Option<crate::delivery::Reject>,
    /// 展开了的工具卡片，按 key 记（历史卡 = entry id；本轮时间线 = callId）。
    /// **纯内存**：它不是事实，是「我眼下想看哪块」。
    pub(crate) open_tools: std::collections::HashSet<String>,
    /// 被用户手动收起过的工具卡（callId）。
    ///
    /// 默认展开是**按状态现算**的（运行中 / 失败的卡展开 —— 失败得一眼看见，
    /// `decisions.md` Desk-A2 判据 6），所以这里只记「我自己关掉的那些」，
    /// 不存一份「每张卡开没开」的镜像（那会跟状态变化打架）。
    closed_tools: std::collections::HashSet<String>,
    /// 这一轮的工具时间线展开了没有（`false` = 11a 式状态摘要卡，`true` = 11 式时间轴）。
    /// 纯界面状态：换会话 / 开新一轮就收回折叠态（一轮一张卡）。
    tools_tree_open: bool,
    /// 历史里那些轮**各自**展开了没有（键 = 这一轮第一个 callId）。
    /// 当前轮的状态仍在 `tools_tree_open`：换轮就该收回，历史轮各记各的。
    rounds_open: std::collections::HashSet<String>,
    /// 窄态（聊天区 < `TOOL_CARD_NARROW_W`）点开的那一块：callId。
    /// 浮层里给完整实参 / 输出 / 读数（demo 方案 B）。
    tool_detail: Option<String>,
    /// 明细浮层的滚动句柄（整块正文滚，不是每个输出各滚一个）。
    tool_detail_scroll: ScrollHandle,
    /// 浮层滚动条三位：元素在不在场 / 现在是「热」还是淡出中 / 这次闪烁的代号
    /// （连滚时旧定时器要作废，不能把新的那一次收掉 —— 苹果的 overlay 条也是这样）。
    detail_bar_shown: bool,
    detail_bar_hot: bool,
    detail_bar_gen: u64,
    /// Desk fork：确认面板正等着的是哪一次调用（`None` = 面板没开）。
    /// 用户拍板：入口 = 时间轴每块铭牌的「⑂ 分叉」+ 摘要卡卡头的「从这轮分叉」，
    /// 面板 = 居中弹窗，落点 = 开完**直接进新会话**（`decisions.md` 2026-12-18）。
    fork_at: Option<ForkPoint>,
    /// 分叉面板的名字输入框：刚打开那一帧要填默认名 + 抢焦点（跟
    /// `rename_box` 的 `fresh` 同一个套路 —— 填初值和抢焦点都要 `window`）。
    fork_fresh: std::cell::Cell<bool>,
    /// 路线图弹窗（Obsidian Graph View 风格，`graph_view.rs`）。
    pub(crate) graph_view: crate::graph_view::GraphView,
    /// 路线图画的是哪棵家族（打开时记下的根）。
    pub(crate) graph_root: Option<i64>,
    /// Desk fork：这条会话是从父会话分出来的话，继承段（父会话 `id <= at` 的那些 entry）。
    /// 引擎 0.1.50 不返回子会话的父链历史，所以由客户端拉父会话再截断。
    inherited: Option<Inherited>,
    /// 继承段的代号：换会话 / 再分叉就涨一格，迟到的回包不认。
    inherited_gen: u64,
    /// 正在生成的这一轮里调过的工具。只有实时流里有名字（历史里的 `pi.tool-result`
    /// 只存输出，见 `坑.md`）。
    pub(crate) live_tools: Vec<crate::live::ToolRun>,
    /// 每个会话的未读条数和水位。引擎按 EntryId 数好的，这边只画。
    pub(crate) unread: Unread,
    /// 后台心跳上一次看到的未读表。`None` = 还没有基线（刚启动 / 刚换过焦点）。
    ///
    /// **它不是第二份未读真相**：界面永远画 `self.unread`（前台轮询落下来的那份）。
    /// 这一份只回答"比上次多了几个会话"，回答完就没用了。
    bg_seen: Option<Unread>,
    /// 左栏是不是「分支视图」。默认 false = 全部主线会话。
    pub(crate) branches: bool,
    /// 分支视图的根。进视图时锁住：点分支里的会话只换右侧，列表不跟着塌。
    pub(crate) branch_of: Option<i64>,
    /// 「下次进分支视图该锁哪个根」的一次性提示。
    ///
    /// `新建分支` 成功后选中了新会话，手动点「⑂ 分支」时 `self.selected` 是**新叉**，
    /// 拿它当根会看到「还没有分支」（新叉自己没有子）。所以 fork 成功时把**父会话**
    /// 记在这儿，进视图时优先用，用完清掉 —— 一次性，不影响别的手动进入。
    fork_root_hint: Option<i64>,
    /// 分支视图里展开着的会话。纯内存，重启重置（它不是事实，是「我眼下看到哪」）。
    pub(crate) expanded: std::collections::HashSet<i64>,
    /// 这一轮是**用户自己按的停止**。abort 会让流断开，那不是错误，别弹红条。
    user_stopped: bool,
    /// 内核（qrd3wh）的置顶客户端：和会话/历史同一个地址，走 `/v1/sessions/:id/pin`。
    /// `None` = 内核还没连上 —— 这时不显示置顶功能，绝不弹错。
    pins_client: Option<Arc<PinClient>>,
    /// 置顶的会话 id，**顺序就是显示顺序**（来自内核 `GET /v1/sessions`）。
    pins: Vec<i64>,
    /// 每条会话最后一次置顶提交的版本（回包 `version`）。只用来给**下一次切换**
    /// 生成稳定的幂等锚：同一目标态重试用同一个 requestId，切回时带上版本就不撞旧锚。
    pin_seqs: std::collections::HashMap<i64, u64>,
    /// Template 页的两个段（同一个私仓，两套词表、两套条目）。
    /// 索引 0 = 会话模板（`Session-Template`），1 = 终极模板（`Ultimate-Template`）。
    pub(crate) sections: [crate::templates::Section; 2],
    /// 当前选中的段。
    pub(crate) section: usize,
    /// 组合开关清单。**组合只活在终极模板那一段**（引擎的段白名单只有一个值），
    /// 所以一份就够，不跟当前段走。开关状态只信引擎，不读 `preset.json` 的 `enabled`
    /// 自己算 —— spec §4.3 的硬规矩。`None` = 还没拉过；`Some(vec![])` = 真没组合。
    pub(crate) combos: Option<Vec<nous_engine::types::Combo>>,
    /// 正在翻开关的组合名（防连点：翻到一半再点会发出两条相反的 POST）。
    pub(crate) combo_flying: Option<String>,
    /// Template 页里选中的类别路径。`None` = 全部；`Some("∅")` = 未分类（不是词表里的类别）。
    pub(crate) preset_cat: Option<String>,
    /// 折叠着的类别路径。**纯内存**：它不是事实，是「我眼下展开到哪」。
    pub(crate) preset_closed: std::collections::HashSet<String>,
    /// 正在从模板开的那条（防连点 + 状态提示）。
    pub(crate) creating: Option<String>,
    /// 右栏关系图看的是哪条预设（37 节点图）。`None` = 什么也没选，右栏给空状态。
    pub(crate) picked_preset: Option<String>,
    /// 图上点了哪个节点（`dim:model` 这种 id）。只影响那一行说明。
    pub(crate) picked_node: Option<String>,
    /// 「新建一条」表单。`Some` = 右栏被表单占着，关系图让开。
    pub(crate) new_preset: Option<crate::templates::NewPresetDraft>,
    /// 「新建类别」弹层。
    pub(crate) new_cat: crate::templates::NewCatDraft,
    /// 模板列表的过滤词。**常驻**，不是点放大镜才出来 ——
    /// 找不到东西的人不会先去点那个图标。
    pub(crate) preset_filter: Entity<InputState>,
    /// 「复制成新的」弹层。`Some` = 开着。
    pub(crate) preset_copy: Option<crate::templates::CopyDraft>,
    /// 类别改名 / 删除弹层。`Some` = 开着。
    pub(crate) cat_dialog: Option<crate::templates::CatDialog>,
    /// 导入模板弹层（文件已读进来，只等名字）。`Some` = 开着。
    pub(crate) preset_import: Option<crate::templates::ImportDraft>,
    /// 模板重命名弹层。`Some` = 开着。
    pub(crate) preset_rename: Option<crate::templates::RenameDraft>,
    /// 此刻鼠标停在哪一条模板上（排序箭头只在悬停那行露出来）。
    pub(crate) preset_hover: Option<String>,
    /// 拖拽中悬停到哪一条上（落点线画在它上面）。
    pub(crate) preset_drop: Option<String>,
    /// 拖类别中悬停到哪条类别行上（整行高亮 + 「成为子类别」小标）。
    /// 跟 `preset_drop` 分开：拖预设 / 拖类别是两件不同的事，混一个槽会互相抹掉。
    pub(crate) cat_drop: Option<String>,
    /// 正在飞的那次「挪层级」：`(老路径, 新路径)`。同一时刻只许一个。
    pub(crate) cat_moving: Option<(String, String)>,
    /// 正在飞的那个排序请求（同一时刻只许一个）。
    pub(crate) preset_order_flying: Option<Vec<String>>,
    /// 飞着的时候又拖了一下 —— 排在这儿，回来再发。
    pub(crate) preset_order_next: Option<Vec<String>>,
    /// 窄窗下 Template 页的中间列在哪一层（宽窗常驻三栏，不用它）。
    pub(crate) narrow_col: NarrowCol,
    /// 这一帧是不是窄窗（`TREE_FOLD_W` 以下）。点击处理器要知道自己处在哪种布局里。
    pub(crate) narrow: bool,
    /// Template 页在看**归档区**（列表栏换成归档列表）。
    pub(crate) archive_view: bool,
    _subs: Vec<Subscription>,
    /// 「New Manual」盘面。只占右侧聊天区那一格（外形照 qrd3wh 的 hb7k3j 页）。
    pub(crate) newchat: crate::board::NewChat,
    /// 会话内跳转：按天分组的「你问过的」目录。纯内存的「我眼下看到哪」。
    pub(crate) nav: SessionNav,
    /// 「你问过的」目录列是不是被用户手动折起来了（demo `demo/nav-collapse` 方案 1）。
    ///
    /// **纯界面状态**：不落盘、不进引擎 —— 目录是目录，不是清单。
    /// 也不归 `SessionNav`：那一份会跟着切会话重置（窗口 / 折叠组 / 高亮），
    /// 而「这条列我嫌占地方」是窗口级的，换个会话不该跳回来。
    /// 画不画一律问 [`nav_column_shown`]。
    nav_folded: bool,
    /// Desk-A6R3（#95）：上下文条目级管理的本地态（勾选 / 幂等锚 / 上一次回执）。
    /// **不存灰态** —— 那是 #94 的投影，这里只存「我眼下勾了谁」。
    pub(crate) ctxedit: crate::context_edit::ContextEdit,
    /// 触发器工作台（清单 / 详情 / 代码 / 向导）。数据来自 n8qkkj，不是 qrd3wh。
    pub(crate) triggers: crate::triggers::State,
}

/// 读流那只 tokio 任务的收尾原因（Desk-A11 / #90 把「传输断」与「重同步断」分开）。
#[derive(Debug)]
enum ReadOutcome {
    /// 传输层断了（网络 / reset / 连不上）。
    Transport(String),
    /// JSON 解析错误：一帧看不懂。**断流重连拿新 snapshot**，不保留已知不完整的
    /// 状态（判据 6）；与传输层分开记 —— 传输是网络的事，解析错是协议漂了。
    Parse(String),
    /// 看不懂但会改关键状态的帧 → 主动断流重连（判据 3/4）。
    Resync(String),
}

impl ReadOutcome {
    fn is_resync(&self) -> bool {
        matches!(self, Self::Resync(_))
    }
}

impl std::fmt::Display for ReadOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(why) | Self::Parse(why) | Self::Resync(why) => why.fmt(f),
        }
    }
}

impl Desktop {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // 多行：3~8 行自动长高（最少 3 行：空框也占 3 行高，与常见写字区一致），
        // 超过就在框里滚。回车发送、Shift+回车换行。
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 8)
                // 回车=发送，不在这里插换行。少了这句，多行框里的回车会**先插一个换行**
                // 再发出去：文本被清空时看不出来，但 send() 提前返回时会留一个空行。
                .submit_on_enter(true)
            // 不设 placeholder：空框就该是空白。悬停的提示字由 composer 的 hint 层
            // 负责（Enter 发送 · Shift+Enter 换行），别在这里再叠一行永远挂着的灰字。
        });
        // 左栏的搜索框：单行，带搜索图标 + 一键清空。
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索会话"));
        let preset_filter = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜模板：名字 / 摘要 / 类别")
        });
        let plugin_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("名字 / vendor / crate / 端点路径")
        });
        // 「重命名会话」那个对话框里的输入框。复用一份，打开时把当前名字塞进去。
        let rename_input = cx.new(|cx| InputState::new(window, cx).placeholder("会话名字"));
        // 发件箱抽屉里「编辑」那条的输入框。同样复用一份（打开时填原文）。
        let outbox_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 6)
                .placeholder("改完保存会换锚重发")
        });
        // 资源页三段各自的搜索框（详见 resources.rs）。
        let resources = crate::resources::ResourceState::new(window, cx);
        let elements_state = crate::elements::ElementState::new(window, cx);
        let purge_input = cx.new(|cx| InputState::new(window, cx).placeholder("输入会话名字"));

        // 配置在这里同步读掉：设置页要立刻显示 host，不能等 tokio。
        // 读坏了也先拿默认值把窗口支起来，错误交给 connect() 报。
        let conn = Config::load().unwrap_or_default();
        let host_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("http://127.0.0.1:4790")
                .default_value(conn.host.clone())
        });
        // 调试用：启动就直接打开某个浮层，省得每次手点。
        // `NOUS_DESKTOP_OPEN=menu` / `=settings` / `=plugins` / `=templates` / `=resources` / `=elements`，
        // 别的值（包括不设）就是正常启动。
        let open_at_start = std::env::var("NOUS_DESKTOP_OPEN").unwrap_or_default();
        // `/` 面板的 ↑↓ / ↵ / Esc 要在**输入框组件之前**拿到。
        // 用 interceptor（`observe_keystrokes` 太晚，`on_key_down` 挂在祖先节点上也会被
        // input 的 key binding 抢先消费）：在它里面 `cx.stop_propagation()` 就同时挡掉了
        // 组件的 Enter action（否则回车会顺手把 `/deep` 当消息发出去）。
        // 只有输入框聚焦 + 面板在场时才拦，别把全窗口的方向键都吃掉。
        let weak = cx.weak_entity();
        let subs = vec![
            cx.observe_window_activation(window, |this, window, _cx| {
                // 在后台就别每 3 秒拉一次。
                this.focused = window.is_window_active();
                // 焦点一变，后台心跳的基线就作废：
                // - 切走时作废 → 失焦前就已经跑完的那些不再补响一次；
                // - 回来时作废 → 你正看着的那堆未读不该再响。
                this.bg_seen = None;
            }),
            cx.subscribe_in(&input, window, {
                move |this, _, event: &InputEvent, window, cx| {
                    match event {
                        // 内容变了要重画，否则「发送」按钮永远是灰的。
                        // `/` 面板的高亮/收起也跟着重置（只认输入框当前内容这一份真相）。
                        InputEvent::Change => {
                            this.slash.reset();
                            // `/` 面板跟着内容重新在场：Esc 收起只对**那一次**输入有效，
                            // 不然敲完 `/` 再敲一个字面板就再也不出来了。
                            this.cmdpal.reset();
                            // 02-C：每敲一个字采样一次（快照判定当场做，写盘 400ms 节流）。
                            this.draft_on_change(cx);
                            // Desk#63：长粘贴的兜底。正常走 `on_paste` 拦下来；这里只盯
                            // “一次多出一大截”（异步剪贴板 / 别的路径），不让大粘贴漏网。
                            this.note_pasted_growth(cx);
                            cx.notify();
                        }
                        InputEvent::PressEnter { secondary, shift } => {
                            if !*shift {
                                // Desk-A4（demo 07）：`Ctrl ⏎` = 追问一条就发（不弹面板，
                                // 等价于面板第一项）；裸 `⏎` 忙时弹面板、闲时直发。
                                if *secondary {
                                    this.send_follow_up(window, cx);
                                } else {
                                    this.send(window, cx);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }),
            cx.subscribe_in(&search, window, {
                move |_, _, event: &InputEvent, _, cx| {
                    // 每敲一个字都要重排列表（纯本地过滤，不请求引擎）。
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                }
            }),
            cx.subscribe_in(&preset_filter, window, {
                move |_, _, event: &InputEvent, _, cx| {
                    // 同上：模板列表的过滤也是纯本地，敲一个字重排一次。
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                }
            }),
            cx.subscribe_in(&plugin_search, window, {
                move |_, _, event: &InputEvent, _, cx| {
                    // Desk#25 · 01：搜索纯本地索引，敲一个字重排一次，不发请求。
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                }
            }),
            // 元素库：搜索框只触发重画；表单 / JSON 两个视图都写同一份 `draft`。
            cx.subscribe_in(&elements_state.search, window, {
                move |_, _, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) { cx.notify(); }
                }
            }),
            cx.subscribe_in(&elements_state.form_id, window, {
                move |this, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let v = input.read(cx).value().to_string();
                        crate::elements::on_id(this, v);
                        cx.notify();
                    }
                }
            }),
            cx.subscribe_in(&elements_state.form_name, window, {
                move |this, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let v = input.read(cx).value().to_string();
                        crate::elements::on_scalar(this, "name", v);
                        cx.notify();
                    }
                }
            }),
            cx.subscribe_in(&elements_state.form_desc, window, {
                move |this, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let v = input.read(cx).value().to_string();
                        crate::elements::on_scalar(this, "desc", v);
                        cx.notify();
                    }
                }
            }),
            cx.subscribe_in(&elements_state.form_body, window, {
                move |this, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let v = input.read(cx).value().to_string();
                        crate::elements::on_scalar(this, "body", v);
                        cx.notify();
                    }
                }
            }),
            cx.subscribe_in(&elements_state.form_refs, window, {
                move |this, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let v = input.read(cx).value().to_string();
                        crate::elements::on_list(this, "packages", v);
                        cx.notify();
                    }
                }
            }),
            cx.subscribe_in(&elements_state.form_tags, window, {
                move |this, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let v = input.read(cx).value().to_string();
                        crate::elements::on_list(this, "tags", v);
                        cx.notify();
                    }
                }
            }),
            // 凭证包那四个字段（Nous#33）：同一副骨架 —— 表单改动只写进 draft 那一个键。
            // `value` 也走 `on_scalar`：写入照收真值，引擎那侧打码（回包 *** 就是那格的回读）。
            cx.subscribe_in(&elements_state.form_host, window, {
                move |this, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let v = input.read(cx).value().to_string();
                        crate::elements::on_scalar(this, "host", v);
                        cx.notify();
                    }
                }
            }),
            cx.subscribe_in(&elements_state.form_ckind, window, {
                move |this, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let v = input.read(cx).value().to_string();
                        crate::elements::on_scalar(this, "ckind", v);
                        cx.notify();
                    }
                }
            }),
            cx.subscribe_in(&elements_state.form_value, window, {
                move |this, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let v = input.read(cx).value().to_string();
                        crate::elements::on_scalar(this, "value", v);
                        cx.notify();
                    }
                }
            }),
            cx.subscribe_in(&elements_state.form_scope, window, {
                move |this, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let v = input.read(cx).value().to_string();
                        crate::elements::on_scalar(this, "scope", v);
                        cx.notify();
                    }
                }
            }),
            cx.subscribe_in(&elements_state.json, window, {
                move |this, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let v = input.read(cx).value().to_string();
                        crate::elements::on_json(this, &v);
                        cx.notify();
                    }
                }
            }),
            // 资源页三段搜索框：名字 / 摘要纯本地过滤，敲一个字重排一次；
            // 正文（Desk#70）**只在词非空且这一段缓存没拉齐时**才发请求，拉齐后纯本地。
            cx.subscribe_in(&resources.search_boxes()[0], window, {
                move |this, _, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.resource_search_typed(cx);
                    }
                }
            }),
            cx.subscribe_in(&resources.search_boxes()[1], window, {
                move |this, _, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.resource_search_typed(cx);
                    }
                }
            }),
            cx.subscribe_in(&resources.search_boxes()[2], window, {
                move |this, _, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.resource_search_typed(cx);
                    }
                }
            }),
            cx.subscribe_in(&rename_input, window, {
                move |this, _, event: &InputEvent, window, cx| {
                    if this.fork_at.is_some() {
                        // 分叉面板的名字框（跟重命名共用这一份输入框 —— 两个弹层
                        // 不会同时开：分叉面板开着时遮罩盖住了右键菜单的入口）。
                        // 回车 = 开分支；改动实时同步进 `fork_at.name`，提交时 trim。
                        if let InputEvent::PressEnter { shift, .. } = event
                            && !*shift
                        {
                            this.do_fork(cx);
                            return;
                        }
                        if let InputEvent::Change = event {
                            let v = this.rename_input.read(cx).value().to_string();
                            if let Some(point) = this.fork_at.as_mut() {
                                point.name = v;
                            }
                        }
                        return;
                    }
                    // 输入框里按回车 = 点「完成」。`InputEvent` 是**额外**的一条路：
                    // Esc 走拦截器（那里要先于组件的 Esc action）。
                    if let InputEvent::PressEnter { shift, .. } = event
                        && !*shift
                    {
                        this.confirm_rename(window, cx);
                    }
                }
            }),
            cx.intercept_keystrokes(move |ev, window, app| {
                let key = ev.keystroke.key.as_str();
                // Desk-A5（#84）：运行台账（demo 方案 11 的 ⌘.）—— Ctrl+. / ⌘.
                // 在任何页面都只归这一件事；没有可看的行时开了也只是空表，不拦。
                if key == "."
                    && (ev.keystroke.modifiers.control || ev.keystroke.modifiers.platform)
                    && !ev.keystroke.modifiers.alt
                {
                    let _ = weak.update(app, |this, cx| this.toggle_ledger(cx));
                    app.stop_propagation();
                    return;
                }
                // 编辑器快捷键：Ctrl+S 存盘、Ctrl+K 命令面板。
                // 只在编辑器开着时接管 —— 别的地方 Ctrl+S 应该什么都不做。
                if ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.alt
                    && !ev.keystroke.modifiers.platform
                {
                    let handled = weak
                        .update(app, |this, cx| {
                            if this.tab == Tab::Triggers
                                && this.trigger_ctrl(key, window, cx)
                            {
                                return true;
                            }
                            // Desk-A4（demo 07）：只剩 `Ctrl 2` 切发件箱 tab（面板开着时）。
                            // `Ctrl K` 已退役（判错忙闲就没入口，入口改工具行按钮）。
                            // 放在编辑器之后 —— 编辑器开着时这些键仍是它自己的。
                            if !this.editor.open
                                && this.delivery_key(&ev.keystroke, window, cx)
                            {
                                return true;
                            }
                            if !this.editor.open {
                                return false;
                            }
                            match key {
                                "s" => {
                                    this.save_editor(cx);
                                    true
                                }
                                "k" => {
                                    this.open_palette(window, cx);
                                    true
                                }
                                _ => false,
                            }
                        })
                        .unwrap_or(false);
                    if handled {
                        app.stop_propagation();
                        return;
                    }
                    // 左栏「新建」那三条：Ctrl+N 空白 / Ctrl+Shift+N 从模板起 /
                    // Ctrl+D 复制当前这条。键帽在菜单里画着，这里是真按。
                    // **只在编辑器没开时**管 —— 编辑器开着时 Ctrl+N 该是它自己的事
                    // （那条分支上面已经挡掉了，走到这儿说明编辑器没吃它）。
                    let shift = ev.keystroke.modifiers.shift;
                    let handled = weak
                        .update(app, |this, cx| {
                            this.new_entry_shortcut(key, shift, window, cx)
                        })
                        .unwrap_or(false);
                    if handled {
                        app.stop_propagation();
                    }
                    // 别的 Ctrl 组合照旧不归这里管。
                    return;
                }
                // Desk-A4（demo 07）：投递面板开着时 ↑↓ / ⏎ / Alt ⏎ / Tab / Del / esc
                // 全归它 —— 必须排在下面那俩互斥的停靠点（盘面 / 会话行）之前：
                // 面板盖在聊天区上，esc 应该先收它，不该去关别的。
                if weak
                    .update(app, |this, cx| this.delivery_key(&ev.keystroke, window, cx))
                    .unwrap_or(false)
                {
                    app.stop_propagation();
                    return;
                }
                // New Manual 盘面：Tab 走站、⏎ 按下去、`← →` 在 Context 里分两半。
                // 走 interceptor 而不是挂在盘面根元素的 `on_key_down` 上 ——
                // 根元素的焦点会被输入框和窗口激活抢走，键盘流不能指望「焦点正好在根上」。
                if weak
                    .update(app, |this, cx| {
                        let ks = &ev.keystroke;
                        this.newchat.open && this.board_key(ks, cx)
                    })
                    .unwrap_or(false)
                {
                    app.stop_propagation();
                    return;
                }
                // 会话页「这个会话带什么」那四行：Tab 也要能走。它跟盘面共用一层 sheet，
                // 但盘面没开着 —— 所以是另一套停靠点（`SessRow`），不是 `board_key` 那条。
                // 插在这里是因为下面那条 `matches!` 只放行 up/down/enter/escape，
                // `tab` 会被提前挡掉。
                if weak
                    .update(app, |this, cx| this.sess_row_key(&ev.keystroke, cx))
                    .unwrap_or(false)
                {
                    app.stop_propagation();
                    return;
                }
                // 数据监控室：`T` 收起 / 展开右列时间线（键帽画在底栏）。
                // 这页没有输入框，所以不用像 `/` 面板那样挑「输入框聚焦时」才拦。
                if weak
                    .update(app, |this, cx| {
                        if this.tab != Tab::Data {
                            return false;
                        }
                        let ks = &ev.keystroke;
                        if key != "t" || ks.modifiers.control || ks.modifiers.alt || ks.modifiers.platform {
                            return false;
                        }
                        this.console.tl_open = !this.console.tl_open;
                        cx.notify();
                        true
                    })
                    .unwrap_or(false)
                {
                    app.stop_propagation();
                    return;
                }
                // `tab` 也要放进来：`/` 面板用它补全（`commands::Palette::complete`）。
                // 不放进来 Tab 会被 GPUI 当焦点遍历键吃掉，面板还开着、输入框已经失焦。
                if !matches!(key, "up" | "down" | "enter" | "escape" | "tab") {
                    return;
                }
                // 修饰键组合（Ctrl+Enter 之类）不归面板管。
                if ev.keystroke.modifiers.control
                    || ev.keystroke.modifiers.alt
                    || ev.keystroke.modifiers.platform
                {
                    return;
                }
                // 触发器页：Esc 逐层退、↑↓ 选卡片、Enter 打开详情。
                if weak
                    .update(app, |this, _| this.tab == Tab::Triggers)
                    .unwrap_or(false)
                {
                    let handled = weak
                        .update(app, |this, cx| this.trigger_key(key, window, cx))
                        .unwrap_or(false);
                    if handled {
                        app.stop_propagation();
                        return;
                    }
                }
                // 配置面板开着时 Esc 收起。它没有 ↑↓ 这类键，只看 Esc，
                // 也不要求输入框聚焦 —— 面板自己的清单才是焦点可能待着的地方。
                // 命令面板盖在最上面：↑↓⏎ 和 Esc 都先给它。
                if weak
                    .update(app, |this, _cx| this.editor.palette.is_some())
                    .unwrap_or(false)
                {
                    let handled = weak
                        .update(app, |this, cx| {
                            match key {
                                "up" => this.palette_move(false, cx),
                                "down" => this.palette_move(true, cx),
                                "enter" => this.palette_run(window, cx),
                                "escape" => {
                                    this.editor.palette = None;
                                    cx.notify();
                                }
                                _ => return false,
                            }
                            true
                        })
                        .unwrap_or(false);
                    if handled {
                        app.stop_propagation();
                        return;
                    }
                }
                // Desk-A7（#86）：自动压缩设置开着时 Esc 先收它（demo 的
                // `document Escape`），不要求输入框聚焦。
                if key == "escape" {
                    let closed = weak
                        .update(app, |this, cx| {
                            if !this.compaction_open {
                                return false;
                            }
                            this.compaction_close(cx);
                            true
                        })
                        .unwrap_or(false);
                    if closed {
                        app.stop_propagation();
                        return;
                    }
                }
                if key == "escape" {
                    // Desk-A5（#84）：聊天页最上面两层先拿 Esc —— 运行台账 → 范围展开。
                    // 和 demo 一致：Esc 一次只收一层，不顺手把设置页也关了。
                    let closed = weak
                        .update(app, |this, cx| {
                            if this.close_ledger(cx) {
                                return true;
                            }
                            if this.stop_scope_open {
                                this.stop_scope_open = false;
                                cx.notify();
                                return true;
                            }
                            false
                        })
                        .unwrap_or(false);
                    if closed {
                        app.stop_propagation();
                        return;
                    }
                    // 资源页的 Esc 逐层退，一次只收一层：
                    // 批量结果面板 → 换类别弹层 → 确认层（归档 / 真删 / 回滚 / 批量三条）
                    // → 发布历史整页 → 选择模式。
                    // 都不动数据（票面：Esc / 退出不动数据），也都不让 Esc 再落下去关
                    // 设置页 / 发件箱抽屉。
                    //
                    // **这一层只决定「谁来处理」，不直接改别人的私有字段**：每一层
                    // 都调那个模块自己的出口函数（评审 B5）。以前这里直接
                    // `batch.result.take()` / `batch.picker.take()` / `hist.plan = None`，
                    // 于是同一个出口长出两份实现，改一处忘一处。
                    let closed = weak
                        .update(app, |this, cx| {
                            if this.tab == Tab::Resources {
                                if this.resources.batch.result.is_some() {
                                    this.ext_batch_ack(cx);
                                    return true;
                                }
                                if this.ext_batch_close_picker(cx) {
                                    return true;
                                }
                            }
                            if this.resources.confirm.is_some() {
                                // 回滚的确认层压在历史整页上面：一起收（plan 由历史模块自己清）。
                                this.resource_confirm_no(cx);
                                return true;
                            }
                            // 仓片的类别菜单（仓片抽屉里的类别行右键出来的）先收。
                            if this.resources.cat_menu.is_some() {
                                this.resource_cat_menu_close(cx);
                                return true;
                            }
                            // 单条发布的小表单 → 仓片抽屉：各收一层，不顺手把两层一起关。
                            if this.resources.publish.one {
                                this.resource_publish_one_close(cx);
                                return true;
                            }
                            if this.resources.publish.open {
                                this.close_publish_drawer(cx);
                                return true;
                            }
                            if this.ext_history_esc(cx) {
                                return true;
                            }
                            if this.tab == Tab::Resources && this.resources.batch.mode {
                                this.ext_batch_exit(cx);
                                return true;
                            }
                            false
                        })
                        .unwrap_or(false);
                    if closed {
                        app.stop_propagation();
                        return;
                    }
                    // 插件复制浮层比文档阅读列更上面：Esc 先收它。
                    if weak
                        .update(app, |this, cx| {
                            let was_open = this.plugin_copy.take().is_some();
                            if was_open { cx.notify(); }
                            was_open
                        })
                        .unwrap_or(false)
                    {
                        app.stop_propagation();
                        return;
                    }
                    // 插件文档阅读列盖在设置页最上面：Esc 先收它，别再往下关设置页。
                    if weak
                        .update(app, |this, cx| {
                            let was_open = this.plugin_doc.close();
                            if was_open {
                                cx.notify();
                            }
                            was_open
                        })
                        .unwrap_or(false)
                    {
                        app.stop_propagation();
                        return;
                    }
                    // 会话页的「带什么」弹层：它跟盘面共用一层 sheet，但这时盘面没开着。
                    if weak
                        .update(app, |this, cx| {
                            // 规矩在 board 那边（`sheet_esc`）：子弹层退回摘要，
                            // 摘要在最上面才真关。这里只管「这个 Esc 归不归它」。
                            this.sheet_esc(cx)
                        })
                        .unwrap_or(false)
                    {
                        app.stop_propagation();
                        return;
                    }
                    // 盖在最上面的两层先拿 Esc：「撕原件」确认只关不撕；归档库页只收页。
                    // 都走 `stop_propagation`，不让 Esc 再落到下面去关别的面板。
                    let closed = weak
                        .update(app, |this, cx| {
                            // 编辑器里的小弹层比编辑器本身更靠上：先收弹层，再关编辑器。
                            if this.editor.palette.is_some() {
                                this.editor.palette = None;
                                cx.notify();
                                return true;
                            }
                            if this.editor.picker.is_some() {
                                this.editor.picker = None;
                                cx.notify();
                                return true;
                            }
                            if this.editor.text_edit.is_some() {
                                this.editor.text_edit = None;
                                cx.notify();
                                return true;
                            }
                            if this.editor.publish_msg.is_some() {
                                this.editor.publish_msg = None;
                                cx.notify();
                                return true;
                            }
                            // 编辑器是最上面一层：Esc 先关它（有改动时 close 自己会拦一次）。
                            if this.editor.open {
                                this.close_editor(false, cx);
                                return true;
                            }
                            if this.preset_confirm.is_open() {
                                this.preset_confirm.on_esc();
                                cx.notify();
                                return true;
                            }
                            if this.rename_box.is_open() {
                                this.rename_box.on_esc();
                                cx.notify();
                                return true;
                            }
                            if this.purge_confirm.is_open() {
                                this.purge_confirm.on_esc();
                                cx.notify();
                                return true;
                            }
                            if this.archive_open {
                                this.archive_open = false;
                                cx.notify();
                                return true;
                            }
                            // 分叉面板（居中弹窗，跟遮罩同一套 Esc 语义）。
                            if this.fork_at.is_some() {
                                this.close_fork(cx);
                                return true;
                            }
                            // 路线图弹窗：Esc 关，不动底下任何状态。
                            if this.graph_view.is_open() {
                                this.graph_view.on_esc();
                                cx.notify();
                                return true;
                            }
                            false
                        })
                        .unwrap_or(false);
                    if closed {
                        app.stop_propagation();
                        return;
                    }
                    let closed = weak
                        .update(app, |this, cx| {
                            if !this.drafts_open {
                                return false;
                            }
                            this.drafts_open = false;
                            cx.notify();
                            true
                        })
                        .unwrap_or(false);
                    if closed {
                        app.stop_propagation();
                        return;
                    }
                    let closed = weak
                        .update(app, |this, cx| {
                            if !this.cfg_visible() {
                                return false;
                            }
                            this.cfg.open = false;
                            cx.notify();
                            true
                        })
                        .unwrap_or(false);
                    if closed {
                        app.stop_propagation();
                        return;
                    }
                    // 页面 / 列表层：`≡` 菜单 → 设置页 → 分支视图。
                    //
                    // 按「谁的浮层更大谁先」排：菜单是压在左栏底部的一块，设置页是换掉右栏、
                    // 分支视图是换掉左栏，所以菜单在最前。三者都有别的出口（点外 / 返回按钮 /
                    // 再点一次那个按钮），Esc 只是补齐第三条 —— 缺 Esc 的时候最难受：
                    // 明明满屏都是自己点开的东西，按 Esc 一点反应都没有。
                    let closed = weak
                        .update(app, |this, cx| {
                            // 「从模板起」那张卡：盖在左栏里、比 `≡` 菜单更靠上（它是从菜单
                            // 点出来的），所以先收它。
                            if this.preset_pick {
                                this.close_preset_pick(cx);
                                return true;
                            }
                            if this.menu_open {
                                this.close_menu(cx);
                                return true;
                            }
                            if this.settings_open {
                                this.close_settings(cx);
                                return true;
                            }
                            if this.branches {
                                this.exit_branches(cx);
                                return true;
                            }
                            false
                        })
                        .unwrap_or(false);
                    if closed {
                        app.stop_propagation();
                        return;
                    }
                    // Template 页：Esc 先收节点说明，再收整张图（两段，不是一步收光）。
                    let closed = weak
                        .update(app, |this, cx| {
                            if this.tab != Tab::Templates {
                                return false;
                            }
                            if this.cat_edit.is_some() {
                                this.cat_edit = None;
                                cx.notify();
                                return true;
                            }
                            // 窄窗下钻的层级先退（③ → ② → ①），别一步收光。
                            if this.narrow && this.narrow_col != NarrowCol::List {
                                this.narrow_col = pop_narrow(this.narrow_col);
                                cx.notify();
                                return true;
                            }
                            if this.preset_copy.is_some() {
                                this.close_copy(cx);
                                return true;
                            }
                            if this.cat_dialog.is_some() {
                                this.close_cat_dialog(cx);
                                return true;
                            }
                            if this.preset_import.is_some() {
                                this.close_import(cx);
                                return true;
                            }
                            if this.preset_rename.is_some() {
                                this.close_preset_rename(cx);
                                return true;
                            }
                            if this.new_cat.input.is_some() {
                                // 两步弹层：Esc 先退回第一步（别一键把两步都收了）。
                                if this.new_cat.step == 2 {
                                    this.new_cat_set_step(1, window, cx);
                                } else {
                                    this.close_new_category(cx);
                                }
                                return true;
                            }
                            // 搜索词比「选中」更强：Esc 先把搜索框清掉，别一键把整页都收了。
                            if !this.preset_filter.read(cx).value().is_empty() {
                                this.preset_filter.update(cx, |input, cx| {
                                    input.set_value("", window, cx)
                                });
                                cx.notify();
                                return true;
                            }
                            if this.new_preset.take().is_some() {
                                cx.notify();
                                return true;
                            }
                            if this.picked_node.take().is_some() {
                                cx.notify();
                                return true;
                            }
                            if this.picked_preset.take().is_some() {
                                cx.notify();
                                return true;
                            }
                            false
                        })
                        .unwrap_or(false);
                    if closed {
                        app.stop_propagation();
                        return;
                    }
                }
                let handled = weak
                    .update(app, |this, cx| {
                        if !this.slash_visible(cx) || this.slash.busy {
                            return false;
                        }
                        if !this.input.read(cx).focus_handle(cx).is_focused(window) {
                            return false;
                        }
                        match key {
                            "up" | "down" => {
                                let delta = if key == "up" { -1 } else { 1 };
                                let len = this.slash_rows.len();
                                this.cmdpal.move_by(delta, len);
                            }
                            "escape" => this.cmdpal.dismissed = true,
                            // Desk-A7（#86）：Tab 补全成完整命令名 / `/技能名`。
                            "tab" => {
                                if let Some(text) = this.cmdpal.complete(&this.slash_rows) {
                                    this.input
                                        .update(cx, |input, cx| input.set_value(text, window, cx));
                                    // `set_value` 不发 `Change`：面板自己重算一次。
                                    this.slash.reset();
                                    this.refresh_slash(cx);
                                }
                            }
                            "enter" => {
                                // `enter()` 只读行与能力表：先把结论算成自有值，
                                // 借用到此为止，下面才能 &mut self 去执行。
                                let chosen = {
                                    let gate = this.command_gate();
                                    crate::commands::enter(
                                        &this.slash_rows,
                                        this.cmdpal.cursor,
                                        &gate,
                                    )
                                };
                                match chosen {
                                    crate::commands::Enter::Run(action) => {
                                        this.run_command(action, window, cx)
                                    }
                                    crate::commands::Enter::Skill(ix) => {
                                        this.apply_skill(ix, window, cx)
                                    }
                                    crate::commands::Enter::Blocked(why) => {
                                        this.notify(why, NoticeKind::Error, cx)
                                    }
                                    crate::commands::Enter::Nothing => {}
                                }
                            }
                            _ => unreachable!(),
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                // 拦下的键不许再走到 input 组件：尤其 Enter，不然会把 `/deep`
                // 当成一条用户消息发出去。
                if handled {
                    app.stop_propagation();
                    return;
                }
                // 会话列表的键盘导航（↑↓ / ↵ / Esc）。排在 `/` 面板之后：
                // 正在敲命令时方向键归命令面板；有浮层开着时这一段自己让路（见 `list_nav_key`）。
                let handled = weak
                    .update(app, |this, cx| this.list_nav_key(key, window, cx))
                    .unwrap_or(false);
                if handled {
                    app.stop_propagation();
                    return;
                }
                // 发件箱抽屉：Esc 先退编辑，再收抽屉（Desk#60）。画在聊天区上层，
                // 最上面那层该先拿 Esc。
                let closed = weak
                    .update(app, |this, cx| this.outbox_esc(cx))
                    .unwrap_or(false);
                if closed {
                    app.stop_propagation();
                    return;
                }
                // Desk-A6R3（#95）：勾选模式开着时 Esc 退它（清空选择，不发请求）。
                // 排在发件箱之后：勾选是目录列的事，比发件箱小一圈。
                // `Act::Clear` 不走能力门 —— Esc 永远能退出。
                let closed = weak
                    .update(app, |this, cx| {
                        if !this.ctxedit.picking.on {
                            return false;
                        }
                        this.context_act(crate::context_edit::Act::Clear, cx);
                        true
                    })
                    .unwrap_or(false);
                if closed {
                    app.stop_propagation();
                    return;
                }
            }),
        ];

        let mut this = Self {
            engine: None,
            upstream: crate::upstream::UpstreamState::new(),
            sessions: vec![],
            sessions_at: None,
            selected: None,
            entries: vec![],
            entries_loading: false,
            entries_error: None,
            paging: crate::paging::Paging::default(),
            anchor: None,
            anchor_frame: 0,
            frame: 0,
            error: None,
            turn_error: None,
            loading: true,
            input,
            menu_open: open_at_start == "menu",
            preset_pick: false,
            copying: false,
            // `=plugins`：直接开在「关于 → 插件」（验关系块用，跟 `=settings` 同一个钩子）。
            settings_open: matches!(open_at_start.as_str(), "settings" | "plugins"),
            // `NOUS_DESKTOP_OPEN=editor`：列表一拉回来就打开第一条的编辑器（验编辑器用）。
            auto_editor: open_at_start == "editor",
            auto_graph: open_at_start == "graph",
            auto_upstream: open_at_start == "upstream",
            autopublish_open: false,
            auto_newcat: match open_at_start.as_str() {
                "newcat" => 1,
                "newcat2" => 2,
                _ => 0,
            },
            verify_hook: VerifyHook::of_open(&open_at_start),
            settings_tab: if open_at_start == "plugins" {
                crate::settings::SettingsTab::About
            } else {
                crate::settings::SettingsTab::Connection
            },
            about_tab: if open_at_start == "plugins" {
                crate::settings::AboutTab::Plugins
            } else {
                crate::settings::AboutTab::Overview
            },
            about_selected: None,
            about_detail_open: false,
            plugin_doc: crate::plugin_doc::PluginDoc::default(),
            plugin_graph: crate::plugin_graph::PluginGraph::default(),
            update_check: crate::update_check::UpdateCheck::default(),
            plugin_search,
            plugin_only_problems: false,
            plugin_copy: None,
            plugin_toggle_flying: None,
            theme_name: crate::theme::ThemeName::load(),
            sound: crate::sound::Prefs::load(),
            settings_msg: None,
            avatars: std::cell::RefCell::new(crate::avatar::AvatarCache::default()),
            avatar_prefs: crate::avatar::AvatarPrefs::load(),
            avatar_picks: Vec::new(),
            avatar_seed: 1,
            avatar_flying: std::collections::HashSet::new(),
            chat_avatar_ready: false,
            chat_avatar_asked: false,
            chat_avatar_stage: 0,
            chat_avatar_retry: true,
            chat_avatar_pkg_flying: false,
            archive_open: false,
            archive: crate::archive_page::ArchivePageState::new(),
            console: crate::data_console::ConsoleState::new(),
            contract_banner_open: false,
            resources,
            elements_state,
            purge_confirm: crate::archive_confirm::PurgeConfirm::new(),
            purge_input,
            rename_box: crate::rename_box::RenameBox::new(),
            rename_input, // 上面 `cx.new` 建好的那个
            preset_confirm: crate::preset_confirm::PresetConfirm::new(),
            cat_edit: None,
            preset_busy: None,
            editor: crate::editor::EditorState::new(),
            notice: NoticeState::default(),
            conn,
            host_input,
            engine_url: None,
            caps: None,
            route_count: None,
            route_drift: Vec::new(),
            engine_node: None,
            device: None,
            live_messages: vec![],
            live_state: Live::new(),
            streaming: false,
            pending: None,
            retry: crate::retry::State::default(),
            stop: crate::stop_state::StopState::default(),
            run_live: false,
            baseline_wanted: false,
            round_baseline_snapshots: 0,
            stop_scope: crate::stop_state::Scope::default(),
            stop_began: None,
            stop_attempt: 0,
            stop_partial: 0,
            stop_scope_open: false,
            ledger_open: false,
            stop_ticking: false,
            optimistic: std::collections::HashMap::new(),
            scroll: ScrollHandle::new(),
            list_scroll: ScrollHandle::new(),
            presets_scroll: ScrollHandle::new(),
            tree_scroll: ScrollHandle::new(),
            settings_scroll: ScrollHandle::new(),
            branch_scroll: ScrollHandle::new(),
            archive_scroll: ScrollHandle::new(),
            composer_scroll: ScrollHandle::new(),
            bars: [scrollbar::BarState::default(); Bar::COUNT],
            composer_hover: false,
            composer_hint: false,
            paste: crate::attachments::Stash::default(),
            paste_upload: None,
            paste_upload_gen: 0,
            resource_meta: std::collections::HashMap::new(),
            paste_len: 0,
            search,
            recent: Recent::load(),
            // 草稿在 `Desktop::new` 末尾启一次恢复（那里有 `&mut Window`）。
            drafts: crate::draft_store::Store::load(),
            draft_for: None,
            draft_seen: String::new(),
            draft_dirty: false,
            draft_flushed_at: std::cell::Cell::new(None),
            draft_timer: false,
            draft_fill: None,
            draft_fill_is_new: false,
            drafts_open: false,
            list_keys: false,
            list_index: std::cell::RefCell::new(ListIndex::default()),
            win_geom: std::cell::Cell::new(None),
            win_geom_at: std::cell::Cell::new(None),
            _quit_save: None,
            slash: crate::slash::Slash::default(),
            cmdpal: crate::commands::Palette::default(),
            compaction: crate::compaction_state::CompactionView::default(),
            compaction_cfg: None,
            compaction_open: false,
            compaction_busy: false,
            compaction_error: None,
            compaction_anchor: ScrollHandle::new(),
            skills: None,
            slash_rows: vec![],
            slash_skills: 0,
            skills_loading: false,
            skills_error: None,
            default_models: None,
            cfg: crate::config_panel::Panel::default(),
            // `=templates` 直接落在 Template 页：验右键菜单 / 生命周期时省一次点击。
            tab: if matches!(open_at_start.as_str(), "templates" | "newcat" | "newcat2") {
                Tab::Templates
            } else if matches!(
                open_at_start.as_str(),
                "triggers"
                    | "triggers-history"
                    | "triggers-validate"
                    | "triggers-fires"
                    | "triggers-test"
                    | "triggers-refs"
            ) {
                Tab::Triggers
            } else if open_at_start == "data" {
                Tab::Data
            } else if matches!(open_at_start.as_str(), "resources" | "upstream") {
                Tab::Resources
            } else if open_at_start == "elements" {
                Tab::Elements
            } else {
                Tab::Chats
            },
            focused: true,
            input_focused: false,
            stream_for: None,
            link: Link::Offline,
            link_flash: None,
            // 队列从盘上读回来：进程重启前没送出去的那几条，等 `Link` 变 Online 就补发。
            outbox: crate::outbox::Outbox::load(),
            outbox_open: false,
            outbox_busy: false,
            outbox_input,
            outbox_scroll: ScrollHandle::new(),
            delivery: crate::delivery::Delivery::new(),
            reject: None,
            open_tools: std::collections::HashSet::new(),
            closed_tools: std::collections::HashSet::new(),
            tools_tree_open: false,
            live_tools: vec![],
            rounds_open: std::collections::HashSet::new(),
            tool_detail: None,
            tool_detail_scroll: ScrollHandle::new(),
            detail_bar_shown: false,
            detail_bar_hot: false,
            detail_bar_gen: 0,
            fork_at: None,
            fork_fresh: std::cell::Cell::new(false),
            graph_view: crate::graph_view::GraphView::default(),
            graph_root: None,
            inherited: None,
            inherited_gen: 0,
            unread: Unread::default(),
            bg_seen: None,
            branches: false,
            branch_of: None,
            fork_root_hint: None,
            expanded: std::collections::HashSet::new(),
            user_stopped: false,
            pins_client: None,
            pins: vec![],
            pin_seqs: std::collections::HashMap::new(),
            sections: [
                crate::templates::Section::new(0),
                crate::templates::Section::new(1),
            ],
            triggers: crate::triggers::State::new(window, cx),
            section: 0,
            combos: None,
            combo_flying: None,
            preset_cat: None,
            preset_filter,
            preset_copy: None,
            cat_dialog: None,
            preset_import: None,
            preset_rename: None,
            preset_hover: None,
            preset_drop: None,
            cat_drop: None,
            cat_moving: None,
            preset_order_flying: None,
            preset_order_next: None,
            preset_closed: std::collections::HashSet::new(),
            creating: None,
            picked_preset: None,
            picked_node: None,
            new_preset: None,
            new_cat: crate::templates::NewCatDraft::default(),
            narrow_col: NarrowCol::List,
            narrow: false,
            archive_view: false,
            newchat: crate::board::NewChat::new(window, cx),
            nav: SessionNav::new(),
            nav_folded: false,
            ctxedit: crate::context_edit::ContextEdit::default(),
            _subs: subs,
        };
        // 02-C：重开之后把「最近编辑过的那条草稿」放回输入框。验收就是
        // 「打半句 → 杀进程 → 重开，草稿原样」。**不发明「上次打开哪个会话」**
        // 这份额外状态：只认 `drafts.json` 里 `at` 最新的那条，等 selection 同步过来
        // 时 `select_session_inner` 自己会把账对齐。
        this.draft_restore_on_start(window, cx);
        this.bootstrap(cx);
        // 退出前补两笔落盘（**同步写**，失败只 log —— 退出路径上没人能处理错误，
        // 更不能拦退出）：
        // 1. 窗口几何：`render` 里那 400ms 节流可能刚好错过「调完窗口立刻关掉」那一下；
        // 2. 草稿 + 发件箱（Desk#59 / #60）：最后那几个字不许留在内存里 ——
        //    以前这里只存几何，打完最后一个字就关窗 = 那 400ms 里的字没了。
        let me = cx.entity();
        this._quit_save = Some(cx.on_app_quit(move |_, cx| {
            let state = cx.windows().into_iter().find_map(|handle| {
                handle
                    .update(cx, |_, window, _| {
                        crate::window_state::WindowState::from_bounds(window.window_bounds())
                    })
                    .ok()
            });
            if let Some(state) = state
                && let Err(e) = state.save()
            {
                log::warn!("窗口几何没存下：{e}");
            }
            let desktop = me.read(cx);
            if let Err(e) = desktop.drafts.save() {
                log::warn!("退出前草稿没存下：{e}");
            }
            if let Err(e) = desktop.outbox.save() {
                log::warn!("退出前发件箱没存下：{e}");
            }
            async {}
        }));
        this
    }

    /// 启动：起轮询 + 连一次。
    fn bootstrap(&mut self, cx: &mut Context<Self>) {
        // 轮询是个死循环，只能起一次 —— 所以它留在这儿，不在 connect 里。
        self.start_poll(cx);
        // 后台那条轻心跳同理：只起一次，跟着窗口活。
        self.start_attend(cx);
        self.connect(cx);
    }

    /// 连引擎。启动走一次；「重新连接」和设置页保存后也走这里。
    ///
    /// 只做「连上 + 重拉数据」，不碰轮询（见上）。
    pub(crate) fn connect(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.error = None;
        self.engine_url = None;
        // 换引擎（改地址 / 设置页保存 / 手动重连）：上一条流的状态一句都不作数了。
        self.link = Link::Offline;
        self.link_flash = None;
        self.device = None;
        self.caps = None;
        self.route_count = None;
        self.route_drift.clear();
        // 关系图属于某个引擎 release，换引擎就得重新拉。
        self.plugin_graph.reset();
        // 版本对照的一半是「这个产物装着什么」，换引擎同样作废。
        self.update_check.reset();
        // 换引擎 = 换一份模块清单：本地视图（筛选 / 复制预览 / 在途开关）作废。
        // 搜索词留在输入框里（这里没有 window，拿不到 set_value；下一帧过滤仍按它走）。
        self.plugin_only_problems = false;
        self.plugin_copy = None;
        self.plugin_toggle_flying = None;
        cx.notify();

        let cfg = self.conn.clone();
        let recent = self.recent.clone();
        cx.spawn(async move |this, cx| {
            let handle = crate::TOKIO.get().cloned();
            let outcome = match handle {
                Some(h) => match h.spawn(load_engine(cfg, recent)).await {
                    Ok(Ok(v)) => Ok(v),
                    Ok(Err(e)) => Err(e),
                    Err(e) => Err(format!("任务挂了：{e}")),
                },
                None => Err("tokio 没起".to_string()),
            };

            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match outcome {
                    Ok((engine, sessions, device, url, caps, route_count, route_drift)) => {
                        this.engine = Some(engine);
                        this.sessions = sessions;
                        this.engine_node = device.as_ref().and_then(|d| d.node.clone());
                        this.device = device;
                        this.engine_url = Some(url.clone());
                        this.caps = caps;
                        this.route_count = route_count;
                        this.route_drift = route_drift.clone();
                        for line in &route_drift {
                            log::warn!("路由漂移：{line}");
                        }
                        // 换了盘之后，原来选中的那条可能不在新引擎上 —— 别留个空壳。
                        if this
                            .selected
                            .is_some_and(|id| !this.sessions.iter().any(|s| s.id == id))
                        {
                            this.selected = None;
                            this.entries.clear();
                            this.entries_error = None;
                            this.paging.clear();
                            this.anchor = None;
                        }
                        // 引擎连上之前如果点过 Template 页，「还没连上引擎」那句得自己消掉。
                        this.load_all_sections(false, cx);
                        // 触发器入口由 capability 守卫；client 已落地，能力表说可用才拉。
                        this.load_triggers(cx);
                        // 直接开在数据监控室（`NOUS_DESKTOP_OPEN=data`）时，五份数据也得
                        // 自己拉一遍 —— `switch_tab` 只在「切过去」那一刻触发。
                        if this.tab == Tab::Data {
                            this.load_console(false, cx);
                        }
                        if this.tab == Tab::Resources {
                            this.load_resources(false, cx);
                            // 验界面用：`NOUS_AUTO_CAT_MENU=Basics` 直接把类别右键菜单摆出来
                            // （headless / 截图时点不动鼠标，跟 `=newcat` 是同一族钩子）。
                            if let Ok(word) = std::env::var("NOUS_AUTO_CAT_MENU") {
                                this.resources.auto_cat_menu = Some(word);
                            }
                            // 验界面用：`NOUS_AUTO_PUBLISH=1` 把仓片抽屉拉开
                            // （headless 点不动仓片，跟上面同一族钩子）。
                            // 这一层是 `cx.spawn` 的 update，手里没有 `window`，
                            // 所以只置开关，由 `render`（每帧都有 `&mut Window`）去开。
                            if std::env::var("NOUS_AUTO_PUBLISH").is_ok() {
                                this.autopublish_open = true;
                            }
                        }
                        if this.auto_upstream {
                            this.auto_upstream = false;
                            this.upstream_open(crate::upstream::UpMode::Browse, cx);
                        }
                        if this.tab == Tab::Elements {
                            this.load_elements(false, cx);
                        }
                        // 置顶来自内核，地址就是这一个引擎地址 ——
                        // 手机端停不停都跟置顶无关。
                        this.load_pins(cx, url.clone());
                        // 设置页「默认模型」那一行的数据源；能力门在 load 里判定。
                        this.load_default_models(cx);
                        // `/` 面板的技能清单：失败就认了（面板给提示）。
                        this.load_skills(cx);
                        // 调试用：`NOUS_OPEN_BOARD=1` 一启动就开在 New Manual 盘面上，
                        // 省得每次手点。只是开关，不是功能。
                        if std::env::var("NOUS_OPEN_BOARD").is_ok() && !this.newchat.open {
                            log::info!("NOUS_OPEN_BOARD：直接开在 New Manual 盘面上");
                            this.newchat.open = true;
                            this.request_focus();
                            this.board_load(cx);
                            // 再给一个梯子：直接开在某个弹层上，省得每次手点。
                            match std::env::var("NOUS_OPEN_SHEET").as_deref() {
                                Ok("model") => {
                                    this.newchat.sheet = Some(crate::board::Sheet::Model)
                                }
                                Ok("skills") => {
                                    this.newchat.sheet = Some(crate::board::Sheet::Skills)
                                }
                                Ok("prompt") => {
                                    this.newchat.sheet = Some(crate::board::Sheet::Prompt)
                                }
                                Ok("dir") => this.newchat.sheet = Some(crate::board::Sheet::Dir),
                                Ok("machine") => {
                                    this.newchat.sheet = Some(crate::board::Sheet::Machine)
                                }
                                _ => {}
                            }
                        }
                    }
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 从内核拿置顶。**失败就静默降级**：`pins_client` 留 `None`，
    /// 界面上没有置顶功能，但不影响聊天。地址就是配置里那一个引擎地址 ——
    /// 不再单独 resolve 手机端那块，它停不停都跟置顶无关。
    fn load_pins(&mut self, cx: &mut Context<Self>, engine_url: String) {
        // token 跟聊天走同一条注入（`EngineClient` 那颗）：少了它，配了 token 的机器上
        // 置顶就是 401 → 这里静默降级 → 界面上「置顶等于没有」（#10）。
        let token = self.conn.resolve_token();
        let client = match PinClient::with_token(&engine_url, Duration::from_secs(8), token.as_deref())
        {
            Ok(c) => Arc::new(c),
            Err(e) => {
                log::warn!("置顶客户端建不起来：{e}");
                return;
            }
        };
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let ids = {
                let c = client.clone();
                handle.spawn(async move { c.pinned_ids().await }).await
            };
            let _ = this.update(cx, |this, cx| match ids {
                Ok(Ok(ids)) => {
                    log::info!("置顶读到了：{ids:?}");
                    this.pins_client = Some(client);
                    this.pins = ids;
                    this.pin_seqs.clear(); // 服务端重排过，旧版本不再当锚用
                    cx.notify();
                }
                Ok(Err(e)) => log::info!("置顶读不到，功能关掉：{e}"),
                Err(e) => log::info!("置顶任务挂了，功能关掉：{e}"),
            });
        })
        .detach();
    }

    /// Desk-A9 判据 4：注册表发布（装 / 卸 / reload）之后**重探 capabilities**。
    ///
    /// 为什么不重启 Desk：`toggle_module` 那条路已经证明「写穿后重拉 caps →
    /// 圆点 / 汇总 / 筛选从这一份对齐」是通的；扩展注册表同理 —— `agent.extensions`
    /// 随注册表发布变化（`agent.extensions.registryRefresh` 声明的就是这件事）。
    /// 判定**仍然只在 capability.rs 单点**：这里只做「把新 caps 换上去」，
    /// 按钮 / 键盘 Action 下一帧自动按新 caps 判，不需重启、不另存一份。
    ///
    /// 失败只记日志：caps 还是上一份，界面照旧（跟没探过一样），不拿旧值充新值。
    pub(crate) fn refresh_capabilities(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else { return };
        let Some(h) = crate::TOKIO.get().cloned() else { return };
        cx.spawn(async move |this, cx| {
            let got = h.spawn(async move { engine.capabilities().await }).await;
            let _ = this.update(cx, |this, cx| match got {
                Ok(Ok(caps)) => {
                    this.caps = Some(caps);
                    cx.notify();
                }
                Ok(Err(e)) => log::warn!("重探 capabilities 失败：{e}（沿用上一份）"),
                Err(e) => log::warn!("重探 capabilities 任务挂了：{e}（沿用上一份）"),
            });
        })
        .detach();
    }

    /// 设置页「默认模型」那一行的数据源。**只信引擎**：能力门说 Device 不可用就不拉
    /// （老引擎没有 `PUT /v1/default`，不能猜）；拿失败就留 `None`，UI 给一句人话。
    fn load_default_models(&mut self, cx: &mut Context<Self>) {
        if !self.feature_enabled(crate::capability::Feature::Device) {
            return;
        }
        let Some(engine) = self.engine.clone() else { return };
        let Some(h) = crate::TOKIO.get().cloned() else { return };
        cx.spawn(async move |this, cx| {
            let got = h.spawn(async move { engine.models().await }).await;
            let _ = this.update(cx, |this, cx| match got {
                Ok(Ok(models)) => {
                    this.default_models = Some(models);
                    cx.notify();
                }
                Ok(Err(e)) => log::info!("默认模型编目拉不到：{e}"),
                Err(e) => log::warn!("默认模型任务挂了：{e}"),
            });
        })
        .detach();
    }

    /// 设置页选中一个默认模型：`PUT /v1/default`，**回包里的 default 才是落盘真相**，
    /// 抄回本地状态（负向哨兵：删掉那一行，重启后这行显示旧值）。
    /// 引擎拒绝（400 / 401）就把原文写进设置页反馈，不假装成功。
    pub(crate) fn set_default_model(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.caps.as_ref().is_some_and(|caps| {
            crate::capability::endpoint_enabled(caps, "PUT", "/v1/default")
        }) {
            return;
        }
        let Some((provider, model_id)) = key.split_once('/') else { return };
        let model = nous_engine::types::ModelRef {
            provider: provider.to_string(),
            model_id: model_id.to_string(),
            extra: Default::default(),
        };
        let Some(engine) = self.engine.clone() else { return };
        let Some(h) = crate::TOKIO.get().cloned() else { return };
        cx.spawn(async move |this, cx| {
            let got = h
                .spawn(async move { engine.set_default_model(&model).await })
                .await;
            let _ = this.update(cx, |this, cx| match got {
                Ok(Ok(receipt)) => {
                    if let Some(models) = this.default_models.as_mut() {
                        // 抄回包，不抄请求值：服务端可能把别名、大小写规范化。
                        apply_default_receipt(models, receipt.default);
                    }
                    this.settings_msg = Some(("默认模型已保存".into(), false));
                    cx.notify();
                }
                Ok(Err(e)) => {
                    this.settings_msg = Some((crate::app::error_notice(&e), true));
                    cx.notify();
                }
                Err(e) => {
                    this.settings_msg = Some((format!("任务挂了：{e}"), true));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 置顶 / 取消置顶。**乐观更新**：界面先动，写失败再退回去（手机端同一套语义）。
    fn toggle_pin(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(client) = self.pins_client.clone() else {
            return;
        };
        let want = !self.pins.contains(&id);
        let before = self.pins.clone();
        if want {
            self.pins.retain(|x| *x != id);
            self.pins.insert(0, id); // 新置顶的排最前
        } else {
            self.pins.retain(|x| *x != id);
        }
        cx.notify();

        // 幂等锚：**同一个会话、同一个目标态**就同一个 requestId —— 回包丢了再点一次
        // 也不会落第二条提交。时间戳不行：那会把重试变成新的一次决定。
        let version = self.pin_seqs.get(&id).copied().unwrap_or(0);
        let request_id = format!("desk-pin-{id}-{}-{version}", if want { "on" } else { "off" });

        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else {
                return;
            };
            let res = handle
                .spawn(async move { client.set_pin(id, want, &request_id).await })
                .await;
            let failed = match res {
                Ok(Ok(receipt)) => {
                    if receipt.pinned == want {
                        log::info!("置顶写进去了：{id} -> {want}（version {}）", receipt.version);
                        let _ = this.update(cx, |this, _cx| {
                            this.pin_seqs.insert(id, receipt.version);
                        });
                        false
                    } else {
                        log::warn!("置顶回包不是要的状态：{id} -> {}", receipt.pinned);
                        true
                    }
                }
                Ok(Err(e)) => {
                    log::warn!("置顶没写进去：{id} -> {want}：{e}");
                    true
                }
                Err(e) => {
                    log::warn!("置顶任务挂了：{id}：{e}");
                    true
                }
            };
            if failed {
                // 回滚：绝不显示「已置顶」然后其实没存上。
                let _ = this.update(cx, |this, cx| {
                    this.pins = before;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// 后台那条**轻心跳**：你不在窗口前的时候，替你盯着"有会话跑完了"。
    ///
    /// ## 为什么非得有这么一条
    ///
    /// 上面那条 `start_poll` 的门槛是 `focused && !streaming` —— 窗口一失焦，
    /// 连未读都不拉了。于是"发出去、切去干别的、它跑完了"这件事，客户端**没有任何
    /// 数据源**，提示音也就无从响。这一条补的只是这个洞，别的什么都不管。
    ///
    /// ## 三条约束
    ///
    /// - **只拉 `/v1/unread`**（一个平铺 map，几百字节），不拉 `/v1/sessions`。
    /// - **只在失焦时跑**：前台那条轮询已经在拉了，两条一起跑就是白花 RTT。
    /// - **失败退避**：连不上就别每 5 秒捶一次，退到 8 秒；回前台立刻复位。
    ///
    /// ## 这是临时的
    ///
    /// `decisions.md` 2026-11-16 写了反悔点：引擎一有全局事件流
    /// （`/v1/events` 或 `sessions` 带 `lastActivityAt`），这条心跳**必须删掉**。
    /// 客户端不该为了响一声去轮询，更不该自己"猜"一轮完成了。
    fn start_attend(&mut self, cx: &mut Context<Self>) {
        const BEAT: Duration = Duration::from_secs(5);
        const BACKOFF: Duration = Duration::from_secs(8);

        cx.spawn(async move |this, cx| {
            let mut wait = BEAT;
            loop {
                Timer::after(wait).await;
                let go = this
                    .update(cx, |this, _| !this.focused && this.engine.is_some())
                    .unwrap_or(false);
                if !go {
                    // 回到前台（或还没连上）：前台那条轮询接手，这里歇着。
                    wait = BEAT;
                    continue;
                }
                let engine = match this.update(cx, |this, _| this.engine.clone()) {
                    Ok(Some(engine)) => engine,
                    _ => {
                        wait = BEAT;
                        continue;
                    }
                };
                let Some(h) = crate::TOKIO.get().cloned() else {
                    break;
                };
                match h.spawn(async move { engine.unread().await }).await {
                    Ok(Ok(unread)) => {
                        wait = BEAT;
                        let _ = this.update(cx, |this, _| this.attend(unread));
                    }
                    // 断了 / 超时：退避。不记每条 —— 人不在电脑前，日志刷屏没用。
                    _ => wait = BACKOFF,
                }
            }
        })
        .detach();
    }

    /// 一次后台心跳拿回来的未读表：只看"比上次多了几个会话"，然后决定响不响。
    ///
    /// 只管**完成**。出错不会让未读变多（一轮失败没有新消息），所以后台不响错误音 ——
    /// 那一声留给前台：你真在看的时候，红条自己会跳出来。
    fn attend(&mut self, next: Unread) {
        let prev = self.bg_seen.replace(next.clone());
        // 第一次睁眼只记基线。切走的那一刻本来就挂着一堆没读的，不该"补响"。
        let Some(prev) = prev else {
            return;
        };
        // 正在流的那条会话不算：它的"完成"由 SSE 那条路（`drained.run_settled`）响，
        // 这里再算一次就是两声。
        let bumped = bumped_ids(&prev, &next, self.stream_for);
        if bumped.is_empty() {
            return;
        }
        // Desk-A10（#89）判据 9：未读角标与桌面通知**同一个数**（都来自引擎
        // `/v1/unread` 的水位）：一次水位上涨 = 一次提示，重复轮询不再响。
        let mut names: Vec<String> = bumped
            .iter()
            .filter_map(|id| self.sessions.iter().find(|s| s.id == *id))
            .map(|s| s.name.clone())
            .collect();
        if names.is_empty() {
            names.push(format!("{} 条会话", bumped.len()));
        }
        crate::notifier::deliver(crate::notifier::unread_notice(&names, bumped.len() as u64));
        crate::sound::chime_background(self.sound, bumped.len());
    }

    /// 定时重读 `/v1/sessions`。聚焦才拉、流式中不拉。
    ///
    /// 内容没变就不 `cx.notify()` —— 每 3 秒重绘一次窗口是白烧 CPU。
    fn start_poll(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                Timer::after(Duration::from_secs(3)).await;
                let targets = this
                    .update(cx, |this, _| {
                        poll_targets(
                            this.focused,
                            this.streaming,
                            this.input_focused,
                            this.engine.is_some() && this.feature_enabled(crate::capability::Feature::Selection),
                        )
                    })
                    .unwrap_or(PollTargets { sessions: false, unread: false, selection: false });
                if !targets.sessions && !targets.unread && !targets.selection {
                    continue;
                }
                let (engine, selected, recent) =
                    match this.update(cx, |this, _| {
                        (this.engine.clone(), this.selected, this.recent.clone())
                    }) {
                        Ok(v) => v,
                        Err(_) => break,
                    };
                let Some(engine) = engine else { continue };
                let Some(h) = crate::TOKIO.get().cloned() else {
                    break;
                };
                // 会话和未读一起拉：两个都是小 JSON，分两次反而多一次 RTT。
                let got = h
                    .spawn(async move {
                        let sessions = if targets.sessions { Some(engine.sessions().await) } else { None };
                        let unread = if targets.unread { Some(engine.unread().await) } else { None };
                        // 失焦 / 编辑 / 流式时这一项根本不发起：不是拉回来再丢掉。
                        let selection = if targets.selection { Some(engine.selection().await) } else { None };
                        (sessions, unread, selection)
                    })
                    .await;
                let Ok((sessions, unread, selection)) = got else {
                    continue;
                };
                let Some(sessions) = sessions else { continue };
                let Ok(list) = sessions else {
                    // 断一下就等下一轮，不打断 UI。
                    continue;
                };

                let mut next = active_sessions(list.items);
                sort_sessions(&mut next, &recent);
                let _ = this.update(cx, |this, cx| {
                    // 每次成功轮询都记时刻（不是「内容变了才记」）：`busy` 只在新鲜时
                    // 算数，而「内容没变」不等于「引擎那边停下来了」。
                    this.sessions_at = Some(std::time::Instant::now());
                    // 选中的那条被别人写了：重拉它的历史。
                    let stale_entries = selected.is_some_and(|id| {
                        let before = this.sessions.iter().find(|s| s.id == id).map(sig_of);
                        let after = next.iter().find(|s| s.id == id).map(sig_of);
                        before != after
                    });
                    // 未读变了也要重画（红点上不上、消不消）。
                    if let Some(Ok(u)) = unread
                        && this.unread != u
                    {
                        this.unread = u;
                        cx.notify();
                    }
                    if this.sessions.iter().map(sig_of).ne(next.iter().map(sig_of)) {
                        this.sessions = next;
                        // 日志里能对上：「列表怎么不动了」先看这行还在不在跳；
                        // 「怎么没跳到最上面」就看置顶那条和水位。
                        log::info!(
                            "列表刷新：{} 行，置顶「{}」（last.id={:?}, busy={:?}）",
                            this.sessions.len(),
                            this.sessions
                                .first()
                                .map(|s| s.name.as_str())
                                .unwrap_or("-"),
                            this.sessions.first().and_then(|s| sig_of(s).2),
                            this.sessions
                                .first()
                                .map(|s| s.busy.as_ref().map(|b| b.to_string()))
                                .unwrap_or(None),
                        );
                        cx.notify();
                    }
                    // 另一个窗口切了会话 → 这边跟着换（3 秒一轮）。
                    // 远端 id 从 `{"id":...}` 里读；故障/空值不当「清空本地」。
                    let remote_id = selection
                        .and_then(|r| r.ok())
                        .and_then(|v| v.get("id").and_then(|id| id.as_i64()));
                    if should_adopt_remote_selection(
                        this.selected,
                        remote_id,
                        this.streaming,
                        this.input_focused,
                    ) && let Some(id) = remote_id {
                        log::info!("selection 同步：{:?} → {id}", this.selected);
                        this.select_session_inner(id, false, cx, false);
                    }
                    if stale_entries && let Some(id) = selected {
                        this.select_session(id, true, cx);
                    }
                    // 人正停在某个会话上：新进来的也算读过，红点不该一直挂着。
                    if let Some(id) = this.selected {
                        this.mark_read(id, cx);
                    }
                });
            }
        })
        .detach();
    }

    /// 人在左栏点了一条会话 = 明确离开 New Manual 盘面。
    /// **只有人点才走这里**：poll / SSE / 停止按钮那些内部刷新仍然直接调
    /// `select_session`，否则后台每 3 秒一次刷新会把人正在配的盘面悄悄关掉。
    pub(crate) fn choose_session(&mut self, id: i64, cx: &mut Context<Self>) {
        self.board_close(cx);
        self.select_session(id, false, cx);
    }

    /// 左栏的键盘导航：↑↓ 换会话、↵ 把焦点送回输入框、Esc 回搜索框。
    ///
    /// 返回 `true` = 这个键归列表管，调用方要 `stop_propagation`。
    ///
    /// 三条门（缺一个就会抢别人的键）：
    /// - **输入框在打字时让路**：多行输入里 ↑↓ 是移光标，回车是发送。
    /// - **只看会话这一页，且没有浮层**：设置页 / 模板页 / 归档库 / 编辑器 / ≡ 菜单 /
    ///   新建盘面 / 发件箱抽屉开着时，方向键都属于人家。
    /// - 要么键盘已经在列表上（`list_keys`），要么焦点在搜索框（↓ 才把它接过来）。
    fn list_nav_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.input.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        if self.tab != Tab::Chats
            || self.cfg_visible()
            || self.editor.open
            || self.archive_open
            || self.settings_open
            || self.menu_open
            || self.newchat.open
            || self.outbox_open
        {
            return false;
        }
        let search_focus = self.search.read(cx).focus_handle(cx).is_focused(window);
        if !search_focus && !self.list_keys {
            return false;
        }
        match key {
            "down" | "up" => {
                let delta = if key == "down" { 1 } else { -1 };
                // 搜索框里按 ↑：不动。上面没东西，别把焦点往上拽。
                if !self.list_keys && delta < 0 {
                    return false;
                }
                // 从搜索框按 ↓ 进列表 = 走到第一条（不是「选中项的下一条」）：
                // 搜索框在上，往下走就是列表起点。
                let from = if self.list_keys { self.selected } else { None };
                let next = self.list_index.borrow().step(from, delta);
                self.list_keys = true;
                if let Some((id, slot)) = next {
                    let changed = self.selected != Some(id);
                    if changed {
                        self.select_session(id, false, cx);
                    }
                    // 一屏放不下 149 行：选中行要跟着键盘走（跟鼠标点击不同 ——
                    // 鼠标点的那行本来就在眼前）。滚最小量，居中不管。
                    self.list_scroll.scroll_to_item(slot);
                    if !changed {
                        cx.notify();
                    }
                }
                true
            }
            "enter" => {
                if !self.list_keys {
                    return false;
                }
                // 选中即打开（上面那条），回车只干一件事：把焦点交给输入框，
                // 接着就能打字。不给回车另加「打开」动作 —— 那会变成要按两次。
                self.list_keys = false;
                // 用组件自己的 `focus()`：它顺手把光标闪烁起起来。只 `window.focus()`
                // 焦点是过去了，但 caret 不闪 —— 看起来像没生效（这一版实锤踩过）。
                self.input
                    .update(cx, |state, cx| state.focus(window, cx));
                cx.notify();
                true
            }
            "escape" => {
                if !self.list_keys {
                    return false;
                }
                // 回搜索框：整条链路是「搜索 → ↓ 进列表 → ↑↓ 挑 → ↵ 打字 → Esc 回搜索」。
                // 不清空搜索词 —— 清空是搜索框自己那颗 ✕ 的事。
                self.list_keys = false;
                self.search
                    .update(cx, |state, cx| state.focus(window, cx));
                cx.notify();
                true
            }
            _ => false,
        }
    }

    /// 记一笔「本机刚打开过这条」，然后落盘。
    ///
    /// 写盘失败不拦人：排序退化成老样子，用户照样能用 —— 只往日志里扔一行。
    /// 文件很小（几百条 = 几 KB），点开会话本来就不是高频动作，不值得上防抖队列。
    fn touch_recent(&mut self, id: i64) {
        self.recent.touch(id);
        if let Err(e) = self.recent.save() {
            log::warn!("最近打开记不下来：{e}");
        }
    }

    pub(crate) fn select_session(&mut self, id: i64, force: bool, cx: &mut Context<Self>) {
        self.select_session_inner(id, force, cx, true);
    }

    /// `publish` = 要不要把这次切换写回 `POST /v1/selection`。
    /// 本地操作（人点、键盘、创建会话）写；远端同步过来那一次不写，省一次回环。
    fn select_session_inner(
        &mut self,
        id: i64,
        force: bool,
        cx: &mut Context<Self>,
        publish: bool,
    ) {
        if self.selected == Some(id) && !force {
            return;
        }
        // D2（评审）：切会话先作废在飞的上传。只涨代号、拿走 `Upload`；原文由紧随其后
        // 的 `paste.switch(id)` 按现有语义收进旧会话名下（切回来还在，不静默丢）。
        // 迟到的回包对不上代号，就不会写进新会话的输入框。
        if self.selected != Some(id) {
            crate::attachments::invalidate_upload_on_switch(
                &mut self.paste_upload,
                &mut self.paste_upload_gen,
            );
            // Desk-A4：面板 / 被拒那行讲的是**上一条会话**的事，切走就收 ——
            // 否则新会话里会挂着一行不相干的 409（正文与锚仍在 `pending`，切回来还在）。
            self.delivery.close();
            self.reject = None;
        }
        // 02-C：先把旧会话的文本存回**旧会话**，再把新会话的草稿排到下一帧填进输入框。
        // 必须放在 `self.selected = Some(id)` 之前 —— `draft_for` 跟的是「这段字属于谁」。
        self.draft_switch(id, cx);
        self.selected = Some(id);
        if publish
            && self.caps.as_ref().is_some_and(|caps| {
                crate::capability::endpoint_enabled(caps, "POST", "/v1/selection")
            })
        {
            let engine = self.engine.clone();
            if let (Some(engine), Some(h)) = (engine, crate::TOKIO.get().cloned()) {
                cx.spawn(async move |_, _| {
                    match h.spawn(async move { engine.set_selection(Some(id)).await }).await {
                        Ok(Ok(_)) => {}
                        Ok(Err(e)) => log::warn!("selection 没写进去（不影响本地）：{e}"),
                        Err(e) => log::warn!("selection 任务挂了（不影响本地）：{e}"),
                    }
                })
                .detach();
            }
        }
        // 记一笔「本机什么时候打开过它」。只喂排序（`sort_sessions`），不写引擎。
        self.touch_recent(id);
        self.nav.reset();
        self.entries.clear();
        self.entries_error = None;
        // Desk#100：换会话 = 上一会话的分页游标 / 滚动锚一律作废（迟到的页也不认）。
        self.paging.clear();
        self.anchor = None;
        self.turn_error = None;
        // Desk-A7（#86）：压缩观察与设置跟着会话走 —— 视图等这一条的快照回来再填；
        // 设置缓存清空（没有读端点，宁可显示「引擎默认」，也不把上一条会话的值
        // 显示在这条头上）。
        self.compaction = crate::compaction_state::CompactionView::default();
        self.compaction_cfg = None;
        self.compaction_open = false;
        self.compaction_busy = false;
        self.compaction_error = None;
        // 换会话 = 上一轮的停止过程作废（没有跨会话的停止；在飞的那条由
        // 引擎自己收敛，重连后新会话的快照从头归账）。
        self.reset_stop_ui();
        self.run_live = false;
        self.optimistic.clear();
        // 长粘贴那条属于**哪条会话**就跟着哪条会话：切走只是收进暂存，切回来还在。
        // 以前这里无条件 `paste = None`，`Bar::Ask` 暂存的几千字被静默丢掉
        // （违反 decisions「取消是唯一允许粘贴文本消失的出口」）。
        self.paste.switch(id);
        // 换会话 = 上一轮的重试就此作废（退避中的任务自己退场，不往新会话写红条）。
        self.retry.idle();
        self.entries_loading = true;
        self.streaming = false;
        self.cfg.open = false;
        self.live_tools.clear();
        self.open_tools.clear();
        self.closed_tools.clear();
        self.tools_tree_open = false;
        self.tool_detail = None;
        self.fork_at = None;
        // Desk fork：继承段跟着会话走，切走就作废（拉回来之前不显示上一条的）。
        self.inherited = None;
        self.inherited_gen = self.inherited_gen.wrapping_add(1);
        // 选中就常连：别的写出方（另一个终端、面板页）进这一条，这边会自己长出来。
        self.start_stream(cx);
        // Desk fork：分支会话把父会话到分叉点为止的历史拉过来（只读，见 `load_inherited`）。
        self.load_inherited(id, cx);
        self.mark_read(id, cx);
        cx.notify();

        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let handle = crate::TOKIO.get().cloned();
            let result: Option<Result<nous_engine::types::Entries, nous_engine::EngineError>> =
                match (engine, handle) {
                    (Some(e), Some(h)) => {
                        h.spawn(async move {
                            e.entries_page(id, Some(crate::paging::PAGE), None).await
                        })
                        .await
                        .ok()
                    }
                    _ => None,
                };
            let _ = this.update(cx, |this, cx| {
                // 换过会话了：这一页是上一条会话的，不许写进新会话。
                if this.selected != Some(id) {
                    return;
                }
                this.entries_loading = false;
                match result {
                    Some(Ok(entries)) => {
                        // Desk#100：首屏这一页的 `next` 是往后翻的**唯一**入口
                        // （不透明游标，原样回传；没有就永远不翻）。
                        let next = entries.next.clone();
                        // 引擎给的新的在前，聊天区要旧的在上。
                        let incoming: Vec<Entry> = entries.items.into_iter().rev().collect();
                        // Desk-A10（#89）判据 1：历史整份替换时按 durable id 去重、
                        // 与乐观气泡对账 —— `run.inputs` 已收下的 submission 不再
                        // 补本地气泡（它的真实 entry 已经在历史里），未接管的才补。
                        // Desk-A11（#90）判据 7 的「未 durable 气泡不许被吞」仍成立：
                        // 未 placed 的那条正是补进来的。轮子收场后的重拉乐观账已清。
                        let optimistic: Vec<(i64, String)> = if this.run_live || this.streaming {
                            this.optimistic
                                .iter()
                                .map(|(id, text)| (*id, text.clone()))
                                .collect()
                        } else {
                            Vec::new()
                        };
                        let placed: std::collections::HashSet<i64> =
                            this.live_state.placed_inputs().into_iter().collect();
                        // Desk-A7（#86）：这一页里有 `pi.compaction` 摘要 = 见过摘要
                        // （失败该清；只增不减，翻旧页不会倒退）。
                        for entry in incoming.iter().filter(|e| e.kind == "pi.compaction") {
                            if let Some(summary) = entry.id.as_i64() {
                                this.live_state.observe_compaction_summary(summary);
                            }
                        }
                        this.entries = crate::history::replace(&incoming, &optimistic, &placed);
                        this.paging.reset(&next);
                        this.sync_nav_floor();
                        // D4：气泡卡片的 bytes/mime 真相在 `GET /v1/resources/:id`。
                        // entries 到手后再按正文里的引用补元数据（缓存命中不重复拉）。
                        this.load_resource_refs(cx);
                        // 目录默认高亮最新一轮：主视图停在底部，别从第一条亮起。
                        let groups = this.nav_groups();
                        this.nav.current = groups
                            .iter()
                            .flat_map(|g| g.rounds.iter())
                            .last()
                            .map(|r| r.index)
                            .unwrap_or(0);
                        this.scroll.scroll_to_bottom();
                    }
                    Some(Err(e)) => {
                        this.entries = vec![];
                        this.paging.clear();
                        this.entries_error = Some(e.to_string());
                    }
                    None => {
                        this.paging.clear();
                        this.entries_error = Some("任务没跑完".to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 「我读到这儿了」。有未读才推，别每 3 秒空推一次水位。
    ///
    /// 回执里带着引擎算好的 `unread: 0`，直接抄回表里 —— 水位的真相在服务端，
    /// 客户端不自己减。
    fn mark_read(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.unread.count(id) == 0 {
            return;
        }
        let Some(engine) = self.engine.clone() else {
            return;
        };
        let Some(h) = crate::TOKIO.get().cloned() else {
            return;
        };
        log::info!("标已读：会话 {id}（{} 条未读）", self.unread.count(id));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(r)) = h.spawn(async move { engine.mark_read(id).await }).await {
                let _ = this.update(cx, |this, cx| {
                    this.unread.apply(&r);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    // ── 输入区 `/` 技能命令 ─────────────────────────────────────────

    /// 面板在不在场。只看输入框当前内容这一份真相（不另存 query）：
    /// `/` 开头且是纯 token（技能名），或者整段是某条内置命令的前缀
    /// （`/compact status` 中间有空格，所以不能只认 token）；没被 Esc 收起过。
    fn slash_visible(&self, cx: &App) -> bool {
        !self.cmdpal.dismissed
            && self.selected.is_some()
            && !self.newchat.open
            && !self.cfg.open
            && crate::commands::query(&self.input.read(cx).value()).is_some()
    }

    /// `GET /v1/skills` 只拉一次。失败也不重试 —— render 里若每次失败都 notify，
    /// 就成了「失败 → 重画 → 再拉」的死循环；记一句话，面板给提示。
    fn load_skills(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        if self.skills_loading || self.skills.is_some() || self.skills_error.is_some() {
            return;
        }
        self.skills_loading = true;
        cx.spawn(async move |this, cx| {
            let Some(h) = crate::TOKIO.get().cloned() else {
                return;
            };
            let got = h.spawn(async move { engine.skills().await }).await;
            let _ = this.update(cx, |this, cx| {
                this.skills_loading = false;
                match got {
                    Ok(Ok(list)) => {
                        log::info!("技能清单读到了：{} 条", list.skills.len());
                        this.skills = Some(list);
                    }
                    Ok(Err(e)) => this.skills_error = Some(format!("技能清单拉不到：{e}")),
                    Err(e) => this.skills_error = Some(format!("技能清单拉不到：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 每次 render 重算一次过滤结果。放 render 里而不是订阅里：清单是异步回来的，
    /// 回来那一刻也得重算，render 天然覆盖两种时机。
    fn refresh_slash(&mut self, cx: &App) {
        if !self.slash_visible(cx) {
            self.slash_rows.clear();
            self.slash_skills = 0;
            return;
        }
        let value = self.input.read(cx).value().to_string();
        let q = crate::commands::query(&value).unwrap_or("");
        let all = self
            .skills
            .as_ref()
            .map(|s| s.skills.as_slice())
            .unwrap_or(&[]);
        // 技能那一半的过滤口径仍只在 `slash::matches`（可加载 + 非 hidden + 排序）。
        let skills = crate::slash::matches(all, q);
        let rows = crate::commands::rows(q, skills);
        self.slash_skills = rows.skills;
        self.slash_rows = rows.rows;
        self.cmdpal.clamp(self.slash_rows.len());
    }

    /// 一条 `/` 命令今天能不能按（`None` = 能）。判定只在 `capability.rs`，
    /// 这里只把它包成面板认的形状（`&dyn Fn`），不另判一次。
    fn command_gate(&self) -> impl Fn(crate::commands::Action) -> Option<String> + '_ {
        move |action| {
            use crate::commands::Action;
            let Some(caps) = self.caps.as_ref() else {
                return Some("还没连上引擎".to_string());
            };
            match action {
                // Desk-A6R3（#95）：`/context` 的能力门。没声明就是整条灰（Enter
                // 会被 Blocked 接住，不会发请求）；键盘与鼠标共用这条结论。
                Action::Context => {
                    self.disabled_reason(crate::capability::Feature::ContextExclusions)
                }
                // 手动压缩 / 重试都是「发起一次压缩」，同一件声明（`manual`）。
                Action::Compact | Action::Retry => {
                    crate::capability::compaction_manual_reason(caps)
                }
                // 只读 / 打开浮层：不需要声明（本地就能回答已经观察到的状态）。
                Action::Status | Action::Config | Action::Help => None,
            }
        }
    }

    /// 当前会话挂着哪些技能。**以 `sessions` 为准**（3 秒轮询会把它刷成引擎的真相），
    /// 不自己另存一份 —— 那会跟真相分叉。
    ///
    /// `#77`：算相对改法的基准都走这里（`slash` 面板与 `board` 的 config 推送共用一处），
    /// 别让「选中会话」与「新建面板 target」两套取法各自演化。
    fn session_skill_names(&self) -> Vec<String> {
        self.selected
            .map(|id| self.skills_of(id))
            .unwrap_or_default()
    }

    /// 某条会话当前挂着的技能（`#77`：算差集的唯一基准）。
    ///
    /// 面板走 [`Self::session_skill_names`]（选中会话），新建盘面走 `newchat.target` ——
    /// 两条入口都得从这里取，别各写一份 `sessions.iter().find(...)`。
    pub(crate) fn skills_of(&self, id: i64) -> Vec<String> {
        self.sessions
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.skills.clone())
            .unwrap_or_default()
    }

    /// 点一项 / ↵：算出**相对改法**（`{add,remove}` 差集）→ POST /config → 拿回生效值覆盖本地。
    ///
    /// **不做乐观更新**：会话配置是真相，写失败就还是原样，别让界面先骗人。
    fn apply_skill(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.slash.busy {
            return;
        }
        // 光标是**一条清单**（命令在前、技能在后）的下标：点到命令不当技能处理。
        let Some(crate::commands::Row::Skill(skill)) = self.slash_rows.get(ix) else {
            return;
        };
        let skill = skill.clone();
        let Some(id) = self.selected else { return };
        let Some(engine) = self.engine.clone() else {
            return;
        };
        let change = crate::slash::toggle_change(&self.session_skill_names(), &skill.name);
        self.slash.busy = true;
        self.slash.error = None;
        cx.notify();
        log::info!("技能配置：会话 {id} → add={:?} remove={:?}", change.add, change.remove);

        cx.spawn_in(window, async move |this, cx| {
            let Some(h) = crate::TOKIO.get().cloned() else {
                return;
            };
            let patch = nous_engine::types::ConfigPatch {
                skills: Some(change),
                ..Default::default()
            };
            let got = h
                .spawn(async move { engine.config(id, &patch).await })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.slash.busy = false;
                match got {
                    Ok(Ok(back)) => {
                        // 回包是**生效值**。覆盖本地会话，界面立刻对上真相。
                        if let Some(s) = this.sessions.iter_mut().find(|s| s.id == id) {
                            s.skills = back.skills.clone();
                        }
                        // 选完把 `/xxx` 从输入框里清掉，别让它留着挡下一次输入。
                        this.input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        // `set_value` 不发 `Change`：草稿账自己对齐（命令不算正文）。
                        this.draft_note_cleared(cx);
                        this.slash.reset();
                        this.cmdpal.dismissed = true;
                    }
                    Ok(Err(e)) => this.slash.error = Some(format!("没写进去：{e}")),
                    Err(e) => this.slash.error = Some(format!("没写进去：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 画 `/` 面板（或 `None`）：内置命令 + 技能，一条清单。
    fn slash_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.slash_visible(cx) {
            return None;
        }
        let q = crate::commands::query(&self.input.read(cx).value())
            .unwrap_or("")
            .to_string();
        // 「清单还没回来」只在**空查询**时才值得说：打了过滤词还一条都没有，
        // 那就是「没匹配」，不该拿「正在等引擎」糊过去。
        let empty_note = if !q.is_empty() {
            None
        } else if let Some(e) = &self.skills_error {
            Some(e.clone())
        } else if self.skills.is_none() {
            Some("正在等引擎回技能清单".to_string())
        } else {
            None
        };
        let skills = self.slash_skills;
        let on_pick: crate::commands::OnPick = std::rc::Rc::new(cx.listener(
            |this, ix: &usize, window, cx| match this
                .slash_rows
                .get(*ix)
                .map(|row| matches!(row, crate::commands::Row::Skill(_)))
            {
                Some(true) => this.apply_skill(*ix, window, cx),
                _ => {
                    // 先算结论、再执行：`command_gate()` 借的是 `&self`，
                    // 直接嵌在 `if let` 里会把 `&mut self` 的借用卡住。
                    let chosen = {
                        let gate = this.command_gate();
                        crate::commands::enter(&this.slash_rows, *ix, &gate)
                    };
                    if let crate::commands::Enter::Run(action) = chosen {
                        this.run_command(action, window, cx)
                    }
                }
            },
        ));
        let gate = self.command_gate();
        Some(crate::commands::panel(
            &q,
            &self.slash_rows,
            skills,
            self.cmdpal.cursor,
            &gate,
            self.slash.busy,
            self.slash.error.clone(),
            empty_note,
            on_pick,
        ))
    }

    // ── Desk-A7（#86）：压缩卡 / 自动压缩设置 / `/compact` 命令 ─────────

    /// 压缩卡画不画：选中了会话、而且不在「新对话」盘面上。
    ///
    /// 不画 = 不占高度（不是画一条空的）：压缩是**输入的伴生状态**，没有会话就
    /// 没有上下文可压，摆一条空卡只会让人以为能点。
    fn compaction_visible(&self) -> bool {
        self.selected.is_some() && !self.newchat.open && !self.settings_open
    }

    /// 方案 20 那张卡（与输入卡同宽、同左沿，叠在它上面）。
    fn compaction_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.compaction_visible() {
            return None;
        }
        let on_open = std::rc::Rc::new(cx.listener(|this, _: &ClickEvent, _window, cx| {
            this.toggle_compaction(cx)
        }));
        Some(crate::compaction_ui::card(
            &self.compaction,
            &self.compaction_cfg,
            self.compaction_open,
            on_open,
        ))
    }

    /// 点卡：开 / 关设置浮层。三块浮层不共存（命令面板 / 对话设置）。
    fn toggle_compaction(&mut self, cx: &mut Context<Self>) {
        self.compaction_open = !self.compaction_open;
        if self.compaction_open {
            self.cmdpal.dismissed = true;
            self.cfg.open = false;
            self.compaction_error = None;
            self.slash.reset();
        }
        cx.notify();
    }

    fn compaction_close(&mut self, cx: &mut Context<Self>) {
        self.compaction_open = false;
        cx.notify();
    }

    /// 写会话级压缩设置：**整份**发回去（引擎是整值替换，漏一个键就把那个键清掉），
    /// 回来用引擎给的生效值覆盖缓存 —— 不把请求值写上去冒充「已生效」。
    fn compaction_write(
        &mut self,
        next: nous_engine::types::CompactionSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.compaction_busy {
            return;
        }
        let Some(id) = self.selected else {
            return;
        };
        let gate = match self.caps.as_ref() {
            Some(caps) => crate::capability::compaction_configure_reason(caps),
            None => Some("还没连上引擎".to_string()),
        };
        if let Some(why) = gate {
            self.compaction_error = Some(why);
            cx.notify();
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.compaction_error = Some("还没连上引擎".to_string());
            cx.notify();
            return;
        };
        let Some(handle) = crate::TOKIO.get().cloned() else {
            self.compaction_error = Some("后台线程没就绪".to_string());
            cx.notify();
            return;
        };
        self.compaction_busy = true;
        self.compaction_error = None;
        cx.notify();
        log::info!("压缩设置：会话 {id} → {next:?}");
        cx.spawn_in(window, async move |this, cx| {
            let patch = nous_engine::types::ConfigPatch {
                compaction: Some(next),
                ..Default::default()
            };
            let got = handle
                .spawn(async move { engine.config(id, &patch).await })
                .await;
            let _ = this.update_in(cx, |this, _window, cx| {
                this.compaction_busy = false;
                match got {
                    Ok(Ok(back)) => {
                        log::info!("压缩设置已生效：会话 {id} → {:?}", back.compaction);
                        // 回包是生效值：只覆盖**同一条会话**的缓存（切走了就不写别人头上）。
                        if this.selected == Some(id) {
                            this.compaction_cfg = back.compaction;
                        }
                    }
                    Ok(Err(e)) => this.compaction_error = Some(format!("没写进去：{e}")),
                    Err(e) => this.compaction_error = Some(format!("没写进去：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn compaction_step(
        &mut self,
        knob: crate::compaction_ui::Knob,
        delta: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = crate::compaction_ui::step(&self.compaction_cfg, knob, delta);
        self.compaction_write(next, window, cx);
    }

    fn compaction_set(
        &mut self,
        knob: crate::compaction_ui::Knob,
        value: Option<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = crate::compaction_ui::set(&self.compaction_cfg, knob, value);
        self.compaction_write(next, window, cx);
    }

    fn compaction_enabled(
        &mut self,
        value: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = crate::compaction_ui::set_enabled(&self.compaction_cfg, value);
        self.compaction_write(next, window, cx);
    }

    /// 设置浮层挂在**整窗**这一层（跟配置面板 / 草稿历史同一个理由：塞进输入区，
    /// 超出那一段的 hitbox 会被裁掉，画得出来点不到）。锚点是卡自己的几何。
    fn compaction_overlay(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.compaction_open || !self.compaction_visible() {
            return None;
        }
        let b = self.compaction_anchor.bounds();
        // 第一帧卡还没摆好：先不画，下一帧再说（别画到 (0,0)）。
        let (w, h) = (b.size.width.as_f32(), b.size.height.as_f32());
        if w <= 0. || h <= 0. {
            return None;
        }
        let vh = window.viewport_size().height.as_f32();
        let vw = window.viewport_size().width.as_f32();
        // demo：`right:0; bottom:100%; margin-bottom:7`，宽 404 但不宽过卡片。
        let width = 404f32.min(w).max(300.);
        let right = (vw - (b.origin.x.as_f32() + w)).max(8.);
        let bottom = (vh - b.origin.y.as_f32() + 7.).max(8.);
        let max_h = (vh - bottom - 8.).max(160.);

        // `cx.listener` 只认「事件在最后一个参数」的签名；这里要的是
        // `Fn(Knob, i64, &mut Window, &mut App)` 这种多参形状，所以把 listener
        // 包一层，事件打成一个元组递进去（不改 `Hooks` 的签名）。
        let close = cx.listener(|this, _: &ClickEvent, _window, cx| {
            this.compaction_close(cx)
        });
        let enabled = cx.listener(|this, value: &Option<bool>, window, cx| {
            this.compaction_enabled(*value, window, cx)
        });
        let step_ev = cx.listener(
            |this, ev: &(crate::compaction_ui::Knob, i64), window, cx| {
                this.compaction_step(ev.0, ev.1, window, cx)
            },
        );
        let set_ev = cx.listener(
            |this,
             ev: &(crate::compaction_ui::Knob, Option<i64>),
             window,
             cx| this.compaction_set(ev.0, ev.1, window, cx),
        );
        let hooks = crate::compaction_ui::Hooks {
            on_close: std::rc::Rc::new(move |event: &ClickEvent, window: &mut Window, cx: &mut App| {
                close(event, window, cx)
            }),
            on_enabled: std::rc::Rc::new(
                move |value: Option<bool>, window: &mut Window, cx: &mut App| {
                    enabled(&value, window, cx)
                },
            ),
            on_step: std::rc::Rc::new(
                move |knob: crate::compaction_ui::Knob, delta: i64, window: &mut Window, cx: &mut App| {
                    step_ev(&(knob, delta), window, cx)
                },
            ),
            on_set: std::rc::Rc::new(
                move |knob: crate::compaction_ui::Knob,
                      value: Option<i64>,
                      window: &mut Window,
                      cx: &mut App| { set_ev(&(knob, value), window, cx) },
            ),
        };
        let gate = self
            .caps
            .as_ref()
            .and_then(crate::capability::compaction_configure_reason);
        // 点空白收起（demo 的 `document click`）：一层透明罩子垫在浮层下面。
        // 罩子本身**不挡**浮层的点击 —— 两者是兄弟，浮层画在后面。
        let scrim = div()
            .id(ElementId::Name("compaction-scrim".into()))
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _window, cx| this.compaction_close(cx)),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .child(scrim)
                .child(
                    div()
                        .absolute()
                        .right(px(right))
                        .bottom(px(bottom))
                        .child(crate::compaction_ui::popover(
                            &self.compaction,
                            &self.compaction_cfg,
                            gate.as_deref(),
                            self.caps
                                .as_ref()
                                .is_some_and(crate::capability::compaction_auto_enabled),
                            self.compaction_busy,
                            self.compaction_error.as_deref(),
                            self.selected,
                            width,
                            max_h,
                            hooks,
                        )),
                )
                .into_any_element(),
        )
    }

    /// `/compact …` 的一条命令落地。
    ///
    /// 手动压缩**没有按钮**，这里是唯一入口。能力门已经拦过一遍（灰行不执行），
    /// 「没有任何东西在跑」这类判断也照旧留在这里 —— 键盘 Action 和点击走的是
    /// 同一条函数，不会再各自演化一份。
    fn run_command(
        &mut self,
        action: crate::commands::Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::commands::Action;
        match action {
            Action::Compact | Action::Retry => {
                if let Some(why) = self
                    .caps
                    .as_ref()
                    .and_then(crate::capability::compaction_manual_reason)
                {
                    self.notify(why, NoticeKind::Error, cx);
                    return;
                }
                if matches!(action, Action::Retry) && self.compaction.failure.is_none() {
                    self.notify(
                        "没有可重试的失败：失败会保留到下一次成功摘要，直接 /compact 就是一次新的压缩",
                        NoticeKind::Info,
                        cx,
                    );
                    return;
                }
                // 端点归插件（`wire.md`）：Desk 还没有这条 `/v1` 调用 —— **不伪造成功**，
                // 也不在客户端自己起一次压缩（判据：Desk 不发起、不结算）。
                // 引擎把 `features.compaction.manual` 翻成 true 并挂出路由之后，
                // 在这里接 `client` 的那一个方法即可（入口/文案/灰态都不用动）。
                log::warn!("/compact：引擎声明了手动压缩，但 Desk 侧还没有这条 /v1 调用");
                self.notify(
                    "手动压缩的 /v1 入口还没接（端点归插件）；现在只能等阈值 / 溢出触发",
                    NoticeKind::Error,
                    cx,
                );
            }
            Action::Status => {
                let line = crate::compaction_ui::status_line(&self.compaction, &self.compaction_cfg);
                log::info!("/compact status：{line}");
                self.notify(line, NoticeKind::Info, cx);
            }
            Action::Config => {
                // 打开浮层本身就是反馈：不再叠一条轻提示（免得跟浮层抢注意力）。
                self.compaction_open = true;
                self.compaction_error = None;
                self.cfg.open = false;
            }
            Action::Help => self.notify(
                "命令：/context · /compact · /compact status · /compact config · /compact retry · /compact help",
                NoticeKind::Info,
                cx,
            ),
            // Desk-A6R3（#95）：`/context` = 进 / 出目录勾选模式。能力门在
            // `command_gate`（Enter 之前就拦）；能走到这里说明门是开的。
            Action::Context => {
                self.context_act(crate::context_edit::Act::Picking, cx);
                if self.ctxedit.picking.on {
                    self.notify(
                        "勾选模式：目录里点选轮次，底部批量条里排除 / 恢复；Esc 退出",
                        NoticeKind::Info,
                        cx,
                    );
                }
            }
        }
        // 命令执行完：面板收掉、输入框清空（`/compact` 不是一条要发出去的消息）。
        self.cmdpal.dismissed = true;
        if crate::commands::query(&self.input.read(cx).value()).is_some() {
            self.input
                .update(cx, |input, cx| input.set_value("", window, cx));
            // `set_value` 不发 `Change`：草稿账自己对齐（命令不算正文）。
            self.draft_note_cleared(cx);
        }
        cx.notify();
    }

    // ── 长粘贴（Desk#63 · demo 08-B「粘贴前询问」） ──────────────

    /// 记一条选择条，归到「输入框里这段字属于谁」名下（`draft_for` 优先，
    /// 没归过账就用当前选中的会话）。两处都 `None`（刚启动、还没选会话）就挂在
    /// 「无主」位上 —— 收进某条会话名下才是记错了账。
    fn paste_put(&mut self, bar: crate::attachments::Bar) {
        let owner = self.draft_for.or(self.selected);
        self.paste.put(owner, bar);
    }

    /// 剪贴板里有什么、这次粘贴走哪条路（挂在 `Textarea::on_paste` 上）。
    ///
    /// 返回 `true` = **吃掉这次粘贴**（库不插任何字）。只有「文本 + 超阈值」才吃：
    /// 短文本与图片 / 文件一律放行 —— 不静默吞掉用户的粘贴。
    /// 判定本身在 `attachments::intake`（纯函数，单测钉住）。
    fn on_paste(&mut self, item: &gpui::ClipboardItem, cx: &mut Context<Self>) -> bool {
        match crate::attachments::intake(item.text().as_deref()) {
            crate::attachments::Intake::Insert => false,
            crate::attachments::Intake::NotText => {
                // 图片 / 文件：库有它自己的默认行为（插图片 / 路径），这里只补一句话。
                log::info!("粘贴的不是文本（图片 / 文件）：保持库的默认行为");
                self.paste_put(crate::attachments::Bar::Note(
                    "剪贴板里不是文本（图片 / 文件）：暂时只支持文本转附件".into(),
                ));
                cx.notify();
                false
            }
            crate::attachments::Intake::Ask(ask) => {
                log::info!(
                    "粘贴了 {} 字（约 {} tokens，估算）：先问一句（整段入消息 / 转附件 / 取消）",
                    ask.chars,
                    ask.tokens
                );
                self.paste_put(crate::attachments::Bar::Ask(ask));
                cx.notify();
                true
            }
        }
    }

    /// 选了一条路（`attachments::Choice`）。三支出口，一支也不假装成功。
    fn paste_choice(
        &mut self,
        choice: crate::attachments::Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::attachments::{Bar, Choice, Cost};
        // Desk#73：上传中那颗「取消上传」走这一支 —— 不吞文本，原文还回输入框。
        if choice == Choice::Cancel && self.paste_upload.is_some() {
            self.cancel_paste_upload(window, cx);
            return;
        }
        match (self.paste.take(), choice) {
            (Some(Bar::Ask(ask)), Choice::Full) => {
                let joined = self.paste_into_input(&ask.text, window, cx);
                log::info!(
                    "大粘贴：整段入消息（{} 字，约 {} tokens）",
                    ask.chars,
                    ask.tokens
                );
                // 02-C：代码改输入框不发 `Change` —— 主动记一次草稿，别让这 6000 字
                // 只活到下一次敲键（关窗就没了）。
                self.draft_on_change(cx);
                // 代价提示不阻塞：发送键照旧能按，只是这一轮多贵写在明面上。
                self.paste_put(Bar::Cost(Cost::for_text(&joined)));
            }
            (Some(Bar::Ask(ask)), Choice::Attach) => {
                self.start_paste_upload(ask, window, cx);
            }
            (Some(Bar::Ask(ask)), Choice::Cancel) => {
                // 用户明确说不要了：这是唯一允许粘进来的字消失的出口。
                log::info!("大粘贴取消（{} 字没进输入框）", ask.chars);
            }
            // `Cost` / `Note` 上的「收起 / 关闭」：只是把这一行撤掉。
            // `Upload` 的取消在上面专门处理；其它 choice 不该落到这一支。
            (Some(Bar::Cost(_)) | Some(Bar::Note(_)) | Some(Bar::Error(_)), _) => {}
            // 条已经没了（双击、或键盘与点击撞在一起）：什么都不做。
            (Some(Bar::Upload(_)), _) | (None, _) => {}
        }
        cx.notify();
    }

    /// Desk#73：起一趟真上传。原文扣在 `paste_upload` 状态机里（不进输入框），
    /// 选择条原地换成进度行 + 取消（demo attach-73 方案 A）。
    /// 请求体准备与 HTTP 全在 tokio 上（`handle.spawn`），UI 线程只做两次 `cx.notify()`。
    fn start_paste_upload(
        &mut self,
        ask: crate::attachments::Ask,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.engine.clone() else {
            // 没连上引擎：能力门本该是灰的；真走到了也老实还回文本，不吞。
            self.paste_into_input(&ask.text, window, cx);
            self.draft_on_change(cx);
            self.paste_put(crate::attachments::Bar::Error(
                "转附件失败：还没连上引擎，原文已放回输入框".into(),
            ));
            return;
        };
        let Some(handle) = crate::TOKIO.get().cloned() else {
            self.paste_into_input(&ask.text, window, cx);
            self.draft_on_change(cx);
            self.paste_put(crate::attachments::Bar::Error(
                "转附件失败：后台任务没就绪，原文已放回输入框".into(),
            ));
            return;
        };

        self.paste_upload_gen = self.paste_upload_gen.wrapping_add(1);
        let gen_id = self.paste_upload_gen;
        let name = format!("pasted-{}.txt", chrono::Utc::now().timestamp_millis());
        let up = crate::attachments::Upload::begin(ask, name.clone(), gen_id);
        log::info!("转附件：起上传 {name}（{} 字 / {} 字节，gen_id={gen_id}）", up.chars, up.bytes);
        self.paste_put(crate::attachments::Bar::Upload(up.clone()));
        self.paste_upload = Some(up.clone());

        // D5：不在 UI 线程拷大块字节。move 进 tokio 任务再 `into_bytes()`；
        // UI 这边只搬走 `Upload` 的所有权（一次指针级 move，不做内存复制）。
        cx.spawn(async move |this, cx| {
            // 发之前先把阶段推到 Sending；只对得上代号的那趟生效（取消就作废）。
            let _ = this.update(cx, |this, cx| {
                if let Some(u) = this.paste_upload.as_mut() {
                    u.sending(gen_id);
                }
                if this.paste.current().is_some_and(|b| matches!(b, crate::attachments::Bar::Upload(_))) {
                    cx.notify();
                }
            });
            let upload_engine = engine.clone();
            let sent = handle
                .spawn(async move {
                    // 只有这里（tokio worker）才把原文转成裸字节。
                    let bytes = up.text.into_bytes();
                    upload_engine.resource_upload(&name, &bytes).await
                })
                .await;
            let _ = this.update(cx, move |this, cx| {
                // `set_value` 要 `&mut Window`，回包这一帧拿不到 —— 统一停一帧走
                // `draft_fill`（与切会话填草稿同一条通道），不新开输入通道。
                match sent {
                    Ok(Ok(reply)) => {
                        // D2：切会话 / 取消之后场上没这趟上传：迟到回包整个丢掉。
                        if !this
                            .paste_upload
                            .as_ref()
                            .is_some_and(|u| u.is_current(gen_id))
                        {
                            log::info!("转附件回包迟到（gen_id={gen_id}）：忽略");
                            return;
                        }
                        // D1：回包这一刻输入框里的字（上传期间新打的）要先读出来。
                        let current = this.input.read(cx).value().to_string();
                        // D4：201 回包是强类型 `ResourceRef`（没有 mime），先缓存它已有的
                        // bytes/name；mime 一律走 `GET /v1/resources/:id` 补齐。
                        let mut meta_json = serde_json::json!({
                            "id": reply.id,
                            "name": reply.name,
                            "bytes": reply.bytes,
                            "sha256": reply.sha256,
                            "createdAt": reply.created_at,
                        });
                        if let serde_json::Value::Object(map) = &mut meta_json {
                            for (k, v) in reply.extra {
                                map.insert(k, v);
                            }
                        }
                        let meta_id = reply.id.clone();
                        let meta_engine = engine.clone();
                        let text = if let Some(up) = this.paste_upload.take() {
                            match up.finish(gen_id, &reply.id, &current) {
                                crate::attachments::UploadOutcome::Succeeded { text, reference } => {
                                    log::info!("转附件成功：{reference}");
                                    this.paste_upload_gen = this.paste_upload_gen.wrapping_add(1);
                                    this.paste.clear();
                                    this.paste_put(crate::attachments::Bar::Note(format!(
                                        "已转附件：{reference}（原文仍留在输入框）"
                                    )));
                                    this.resource_meta.insert(meta_id.clone(), meta_json);
                                    let meta_handle = handle.clone();
                                    let meta_id_for_task = meta_id.clone();
                                    cx.spawn(async move |this, cx| {
                                        let got = meta_handle
                                            .spawn(async move {
                                                meta_engine
                                                    .resource_meta(&meta_id_for_task)
                                                    .await
                                            })
                                            .await;
                                        if let Ok(Ok(value)) = got {
                                            let _ = this.update(cx, |this, cx| {
                                                this.resource_meta.insert(meta_id.clone(), value);
                                                cx.notify();
                                            });
                                        }
                                    })
                                    .detach();
                                    Some(text)
                                }
                                other => {
                                    // Stale（用户已取消）：迟到回包什么都不做。
                                    if let crate::attachments::UploadOutcome::Reverted { text } = other {
                                        Some(text)
                                    } else {
                                        None
                                    }
                                }
                            }
                        } else { None };
                        if let Some(text) = text { this.draft_fill = Some(text); this.draft_fill_is_new = true; }
                    }
                    Ok(Err(e)) => {
                        let msg = crate::app::error_notice(&e);
                        log::warn!("转附件失败（gen_id={gen_id}）：{msg}");
                        if this.paste_upload.as_ref().is_some_and(|u| u.is_current(gen_id))
                            && let Some(up) = this.paste_upload.take()
                            && let crate::attachments::UploadOutcome::Reverted { text } = up.failed(gen_id)
                        {
                            this.draft_fill = Some(text); this.draft_fill_is_new = true;
                            this.paste_upload_gen = this.paste_upload_gen.wrapping_add(1);
                            this.paste_put(crate::attachments::Bar::Error(format!(
                                "转附件失败：{msg}（原文已放回输入框）"
                            )));
                        }
                    }
                    Err(e) => {
                        log::warn!("转附件任务挂了：{e}");
                        if this.paste_upload.as_ref().is_some_and(|u| u.is_current(gen_id))
                            && let Some(up) = this.paste_upload.take()
                            && let crate::attachments::UploadOutcome::Reverted { text } = up.failed(gen_id)
                        {
                            this.draft_fill = Some(text); this.draft_fill_is_new = true;
                            this.paste_upload_gen = this.paste_upload_gen.wrapping_add(1);
                            this.paste_put(crate::attachments::Bar::Error(format!(
                                "转附件失败：上传任务挂了：{e}（原文已放回输入框）"
                            )));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// D4：给当前会话正文里的 `resource #<id>` 补元数据（气泡卡片显示 bytes/mime）。
    /// 纯后台只读：缓存里有就跳过，没拿到的逐个 GET，失败不打扰人（卡片退回只显示名字）。
    fn load_resource_refs(&mut self, cx: &mut Context<Self>) {
        let (Some(engine), Some(handle)) = (self.engine.clone(), crate::TOKIO.get().cloned()) else {
            return;
        };
        let ids: Vec<String> = self
            .entries
            .iter()
            .filter(|e| e.kind == "pi.user")
            .filter_map(|e| e.text.as_deref())
            .flat_map(|text| crate::attachments::split_references(text).1)
            .map(|r| r.id)
            .filter(|id| !self.resource_meta.contains_key(id))
            .collect();
        if ids.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            for id in ids {
                let got = handle
                    .spawn({
                        let engine = engine.clone();
                        let id = id.clone();
                        async move { engine.resource_meta(&id).await }
                    })
                    .await;
                if let Ok(Ok(value)) = got {
                    let _ = this.update(cx, |this, cx| {
                        this.resource_meta.insert(id.clone(), value);
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    /// 取消上传：涨代号让迟到回包作废，原文还回输入框，不画红字（用户主动选的）。
    fn cancel_paste_upload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(up) = self.paste_upload.take() else { return };
        self.paste_upload_gen = self.paste_upload_gen.wrapping_add(1);
        let gen_id = up.generation;
        log::info!("转附件取消（gen_id={gen_id}）：原文放回输入框");
        self.paste_into_input(&up.text, window, cx);
        self.draft_on_change(cx);
        self.paste.clear();
        cx.notify();
    }

    /// 把暂存的大粘贴落进输入框，返回落完之后的全文。
    ///
    /// **不清空已有内容**：吃掉这次粘贴的副作用不该顺带抹掉用户已经打的字。
    /// `on_paste` 那一层拿不到光标位置（`ClipboardItem` 里没有），所以贴在末尾 ——
    /// 这条限制写在 `验证.md` 的人工验收里。
    fn paste_into_input(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        let current = self.input.read(cx).value().to_string();
        let joined = if current.trim().is_empty() {
            text.to_string()
        } else {
            format!("{}\n{}", current.trim_end(), text)
        };
        self.input
            .update(cx, |input, cx| input.set_value(&joined, window, cx));
        self.paste_len = joined.chars().count();
        joined
    }

    /// 把「输入框上一次字数」对齐到当前值。
    ///
    /// **代码**改输入框（`set_value`：草稿恢复、切会话填回）**不发** `InputEvent::Change`
    /// （`draft_store` 那边也是靠这一点）。基线不跟着动的话，下一次真敲一个字就会被
    /// 当成「一次多出一大截」而误报一行代价提示 —— 那行话是估算，但也不能凭空冒出来。
    fn sync_paste_baseline(&mut self, cx: &App) {
        self.paste_len = self.input.read(cx).text().len_chars();
    }

    /// `on_paste` 没拦到的长粘贴：`InputEvent::Change` 的字数兜底。
    ///
    /// Wayland 上同步读剪贴板一般给 `Some`（走 `on_paste`）；万一走的是库的异步兜底，
    /// 那次粘贴**不经过** `on_paste` —— 这里按「一次多出一大截」补同一行代价提示。
    /// 不撤销、不改写已经打出来的字，只是把这一轮多贵说在明面上。
    fn note_pasted_growth(&mut self, cx: &mut Context<Self>) {
        // 热路径：每敲一个字都走这里，所以读 Rope 的**字符数**（不物化字符串，
        // `value()` 是每次调用重新拷一份）。
        let chars = self.input.read(cx).text().len_chars();
        let grew = chars.saturating_sub(self.paste_len);
        self.paste_len = chars;
        if grew < crate::attachments::ASK_THRESHOLD_CHARS || self.paste.current().is_some() {
            return;
        }
        let value = self.input.read(cx).value().to_string();
        log::info!("输入框一次多了 {grew} 字（on_paste 没拦到）：补一行代价提示");
        self.paste_put(crate::attachments::Bar::Cost(
            crate::attachments::Cost::for_text(&value),
        ));
    }

    /// 输入区上方那条选择条。纯展示：状态在 `self.paste`，判定在
    /// `attachments.rs`（阈值 / 文案 / 哪颗能按）与 `capability.rs`（能不能转附件）。
    fn paste_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let bar = self.paste.current()?;
        // 理由只有一处：`capability::disabled_reason(Feature::Attachments)`。
        let reason = self.disabled_reason(crate::capability::Feature::Attachments);
        let on_choice: crate::attachments::OnChoice = std::rc::Rc::new(
            cx.listener(|this, choice: &crate::attachments::Choice, window, cx| {
                this.paste_choice(*choice, window, cx)
            }),
        );
        Some(crate::attachments::bar(bar, reason, on_choice))
    }

    // ── 输入区左下角那颗 DNA：这条对话的设置 ───────────────────────

    fn cur_session(&self) -> Option<&Session> {
        let id = self.selected?;
        self.sessions.iter().find(|s| s.id == id)
    }

    /// 面板在不在场。跟 `/` 面板一样：没选会话、或者在新对话盘面上，都不该出现。
    fn cfg_visible(&self) -> bool {
        self.cfg.open && self.selected.is_some() && !self.newchat.open
    }

    /// 开 / 关。打开时顺手拉清单，并把 `/` 那套收掉 —— 两个面板不共存。
    fn toggle_config(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.cfg.open {
            self.cfg.open = false;
            cx.notify();
            return;
        }
        if self.selected.is_none() || self.newchat.open {
            return;
        }
        self.cfg.open = true;
        // 每开一次都回到第一页：停在上一条会话看过的那页只会让人困惑。
        self.cfg.tab = None;
        self.cfg.error = None;
        self.cmdpal.dismissed = true;
        self.compaction_open = false;
        self.cfg_load(cx);
        self.load_skills(cx);
        // 目录从这条会话自己的 cwd 起，不从面板上次待的地方起。
        let cwd = self.cur_session().and_then(|s| s.cwd.clone());
        self.cfg_enter_dir(cwd, cx);
        cx.notify();
    }

    /// 拉三个清单（技能跟 `/` 共用 `load_skills`，不重复拉第二遍）。
    /// 一次只发一批，失败也记一句话不重试 —— 否则 render 里就是「失败 → 重画 → 再拉」。
    fn cfg_load(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        if self.cfg.loading || self.cfg.models.is_some() {
            return;
        }
        self.cfg.loading = true;
        cx.spawn(async move |this, cx| {
            let Some(h) = crate::TOKIO.get().cloned() else {
                return;
            };
            let got = h
                .spawn(async move {
                    let models = engine.models().await;
                    let prompts = engine.prompts().await;
                    let machines = engine.machines().await;
                    (models, prompts, machines)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.cfg.loading = false;
                match got {
                    Ok((m, p, mc)) => {
                        // **逐份独立保存**：以前只在「三份全 Ok」时才落盘，
                        // 结果内核偶发 502 时成功的那两份也一起丢了，右栏整块变报错。
                        let mut errs: Vec<String> = Vec::new();
                        match m {
                            Ok(m) => {
                                log::info!("配置面板：模型 {} 个", m.items.len());
                                this.cfg.models = Some(m);
                            }
                            Err(e) => errs.push(format!("模型：{e}")),
                        }
                        match p {
                            Ok(p) => {
                                log::info!("配置面板：模板 {} 条", p.prompts.len());
                                this.cfg.prompts = Some(p);
                            }
                            Err(e) => errs.push(format!("模板：{e}")),
                        }
                        match mc {
                            Ok(mc) => {
                                log::info!("配置面板：机器 {} 台", mc.machines.len());
                                this.cfg.machines = Some(mc);
                            }
                            Err(e) => errs.push(format!("机器：{e}")),
                        }
                        // 只留一句话给「那一页」用，别再拿它遮住整块右栏。
                        this.cfg.error = (!errs.is_empty())
                            .then(|| format!("清单拉不到 —— {}", errs.join("；")));
                    }
                    Err(e) => this.cfg.error = Some(format!("清单拉不到：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 进某个目录。`None` = 从这条会话的 cwd 起。
    fn cfg_enter_dir(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        let want = path.or_else(|| self.cur_session().and_then(|s| s.cwd.clone()));
        cx.spawn(async move |this, cx| {
            let Some(h) = crate::TOKIO.get().cloned() else {
                return;
            };
            let got = h
                .spawn(async move { engine.dirs(want.as_deref(), None).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                match got {
                    Ok(Ok(d)) => this.cfg.dirs = Some(d),
                    // 目录读不到只影响目录那一页，别把模型那份 error 也污染了。
                    Ok(Err(e)) => log::warn!("目录读不到：{e}"),
                    Err(e) => log::warn!("目录读不到：{e}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 把一份 patch 发给内核。回包是**生效值**，拿它覆盖本地会话 ——
    /// 不能自己把改的值写上去：换模型时服务端会把档位按新模型重夹一次，
    /// 那个结果只有回包里有。
    fn cfg_apply(&mut self, patch: ConfigPatch, cx: &mut Context<Self>) {
        let Some(id) = self.selected else {
            return;
        };
        let Some(engine) = self.engine.clone() else {
            return;
        };
        if self.cfg.busy {
            return;
        }
        self.cfg.busy = true;
        self.cfg.error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let Some(h) = crate::TOKIO.get().cloned() else {
                return;
            };
            let got = h
                .spawn(async move { engine.config(id, &patch).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.cfg.busy = false;
                match got {
                    Ok(Ok(back)) => {
                        if let Some(s) = this.sessions.iter_mut().find(|s| s.id == id) {
                            s.model = back.model.clone();
                            s.thinking_level = back.thinking_level.clone();
                            s.skills = back.skills.clone();
                            s.template = back.template.clone();
                            s.read_only = back.read_only;
                            s.cwd = back.cwd.clone();
                            s.machine = back.machine.clone();
                        }
                        log::info!(
                            "配置写进去了：会话 {id} → {}",
                            back.model.as_deref().unwrap_or("—")
                        );
                    }
                    Ok(Err(e)) => this.cfg.error = Some(format!("没写进去：{e}")),
                    Err(e) => this.cfg.error = Some(format!("没写进去：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 工具行最左边那颗。以前是个死的笑脸图标，这里换成一个真按钮。
    fn cfg_first_tool(&self, cx: &mut Context<Self>) -> AnyElement {
        let open = self.cfg_visible();
        div()
            .id(ElementId::Name("tool-config".into()))
            .flex()
            .items_center()
            .justify_center()
            .size(t().d(28.))
            .rounded(t().r(6.))
            .when(open, |el| el.bg(rgba(t().p.accent_tint)))
            .hover(|s| s.cursor_pointer().bg(rgba(t().p.scrim)))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.toggle_config(window, cx);
            }))
            .child(
                Icon::new(IconName::Dna)
                    .size(t().d(18.))
                    .text_color(rgb(if open { t().p.accent_fg } else { t().p.text_2 })),
            )
            .into_any_element()
    }

    /// 工具行那颗「这条话去哪儿」（Desk-A4 / demo 07 的按钮版入口）。
    ///
    /// 跟 `cfg_first_tool` 同一套尺寸 / 圆角 / hover，只是图标是「路线」。
    /// **忙闲不参与**：原来那条 `Ctrl K` 要判「这一轮在不在跑」，判错就没入口
    /// （真机连踩两次）；按钮是人的显式动作，永远给面板。
    fn deliver_tool(&self, cx: &mut Context<Self>) -> AnyElement {
        let open = self.delivery.is_open();
        div()
            .id(ElementId::Name("tool-deliver".into()))
            .flex()
            .items_center()
            .justify_center()
            .size(t().d(28.))
            .rounded(t().r(6.))
            .when(open, |el| el.bg(rgba(t().p.accent_tint)))
            .hover(|s| s.cursor_pointer().bg(rgba(t().p.scrim)))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                if this.delivery.is_open() {
                    this.delivery_close(window, cx);
                } else {
                    this.open_delivery_panel(window, cx);
                }
            }))
            .child(
                Icon::new(IconName::Route)
                    .size(t().d(18.))
                    .text_color(rgb(if open { t().p.accent_fg } else { t().p.text_2 })),
            )
            .into_any_element()
    }

    /// 工具行按钮直接开面板（**不看忙闲**）：`Ctrl K` 的忙时判定一旦错，面板就没入口
    /// （2026-12-07 真机）。面板自己按事实画：忙时四个去向，闲时去向都灰着、理由照
    /// 能力门写；发件箱 tab 永远能看。
    fn open_delivery_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_none() || self.newchat.open {
            return;
        }
        let options = self.delivery_options();
        self.delivery.open_at(&options);
        self.delivery.set_tab(crate::delivery::Tab::Dest);
        // 面板拿走键盘：输入框 blur 掉，否则敲的字会悄悄落进正文（面板里没有编辑框）。
        window.blur(cx);
        log::info!(
            "投递面板：打开（工具行按钮，tab={:?}，忙={}）",
            self.delivery.tab(),
            self.busy()
        );
        cx.notify();
    }

    /// 把面板浮在聊天区左下角。挂在**整窗**根节点上，父容器够大，hitbox 不会被裁。
    fn cfg_overlay(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let g = crate::config_panel::Geometry::fit(
            window.viewport_size().width.as_f32(),
            window.viewport_size().height.as_f32(),
        );
        let panel = self.cfg_panel(g, cx)?;
        Some(
            div()
                .absolute()
                .left(px(g.left))
                .bottom(px(g.bottom))
                .child(panel)
                .into_any_element(),
        )
    }

    /// 画面板（或 `None`）。回调全在这里接上，`config_panel` 只管画。
    fn cfg_panel(
        &self,
        g: crate::config_panel::Geometry,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.cfg_visible() {
            return None;
        }
        let s = self.cur_session()?;

        let hooks = crate::config_panel::Hooks {
            hover: Rc::new(cx.listener(|this, hovered: &bool, _w, cx| {
                this.cfg_bar_hover(*hovered, cx)
            })),
            tab: Rc::new(cx.listener(|this, t: &crate::config_panel::Tab, _w, cx| {
                this.cfg.tab = Some(*t);
                cx.notify();
            })),
            level: Rc::new(cx.listener(|this, v: &String, _w, cx| {
                this.cfg_apply(
                    ConfigPatch {
                        thinking_level: Some(v.clone()),
                        ..Default::default()
                    },
                    cx,
                );
            })),
            model: Rc::new(cx.listener(|this, v: &(String, String), _w, cx| {
                let (provider, model_id) = v;
                // 空 modelId = 只换了供应商。模型得跟着换成这家的第一个，
                // 不然会停在别家的 modelId 上，服务端直接 400。
                let model_id = if model_id.is_empty() {
                    this.cfg
                        .models
                        .as_ref()
                        .and_then(|m| m.items.iter().find(|it| &it.provider == provider))
                        .map(|it| it.model_id.clone())
                        .unwrap_or_default()
                } else {
                    model_id.clone()
                };
                if model_id.is_empty() {
                    return;
                }
                this.cfg_apply(
                    ConfigPatch {
                        // 发**对象** `{provider, modelId}`：这是引擎 config 的契约形状。
                        // 发字符串会被原样存成字符串，`/v1/sessions` 按对象读回 null，
                        // 面板模型列就永远空（曾是这个 bug）。
                        model: Some(ModelRef::new(provider.clone(), model_id.clone())),
                        ..Default::default()
                    },
                    cx,
                );
            })),
            skill: Rc::new(cx.listener(|this, name: &String, _w, cx| {
                // 内核对技能是**相对改法**（只增删差集）—— 这里算出相对改法发出去，
                // 别发完整数组（会被引擎静默跳过，界面弹回，#77）。
                let change = crate::slash::toggle_change(&this.session_skill_names(), name);
                this.cfg_apply(
                    ConfigPatch {
                        skills: Some(change),
                        ..Default::default()
                    },
                    cx,
                );
            })),
            template: Rc::new(cx.listener(|this, v: &Option<String>, _w, cx| {
                this.cfg_apply(
                    ConfigPatch {
                        template: Some(v.clone()),
                        ..Default::default()
                    },
                    cx,
                );
            })),
            machine: Rc::new(cx.listener(|this, v: &Option<String>, _w, cx| {
                this.cfg_apply(
                    ConfigPatch {
                        machine: Some(v.clone()),
                        ..Default::default()
                    },
                    cx,
                );
            })),
            dir: Rc::new(cx.listener(|this, path: &String, _w, cx| {
                // 点目录是**导航**不是写配置：只拉那一层，不动会话的 cwd。
                this.cfg_enter_dir(Some(path.clone()), cx);
            })),
            readonly: Rc::new(cx.listener(|this, on: &bool, _w, cx| {
                this.cfg_apply(
                    ConfigPatch {
                        read_only: Some(*on),
                        ..Default::default()
                    },
                    cx,
                );
            })),
        };

        Some(crate::config_panel::render(
            &self.cfg,
            self.skills.as_ref(),
            s,
            &hooks,
            g,
        ))
    }

    // ── 列表 / 气泡 ─────────────────────────────────────────

    /// 发一条（按钮 / 回车）。SSE 走的是 `requestId` 幂等锚：重发不会答两遍。
    ///
    /// 返回「这一句到底有没有发出去」：`retry_last` 靠它决定红条留不留。
    ///
    /// **忙时回车不直发**（Desk-A4 / demo 2.0 方案 07）：这句话该去引擎的
    /// followUp、steer、还是本机发件箱有歧义 —— 先开「这条话去哪儿」面板让人挑。
    /// 想少按一下的走 `Ctrl ⏎`（追问一条就发，等价于面板第一项）。
    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.busy() && self.delivery_open(window, cx) {
            return false;
        }
        self.send_with(None, None, window, cx)
    }

    /// 发一条待发的消息。**锚由调用方给**（Desk#61）：
    ///
    /// - `anchor = None`：新的一句 —— 正文取输入框、生成新锚、清输入框、插乐观气泡；
    /// - `anchor = Some(锚)`：**重发** —— 正文与锚取 `pending`，不碰输入框、
    ///   **不再插第二条乐观气泡**（`entries` 里那条用户消息本来就在；以前重试会变成两条）。
    ///
    /// 发出去之后的重试（0.5s→1s→2s，最多 3 次）在 `spawn_send` 里，
    /// 同一个锚原样复用。协议层保持哑：一次 `send_message` = 一次 HTTP。
    /// `choice` 是**用户显式选的去向**（Desk-A4）：`None` = 按能力门的默认项
    /// （忙时 followUp）；`Some(FollowUp/Steer)` = 面板 / `Ctrl ⏎` 指定的那一项。
    /// 显式选择也要过能力门 —— 灰掉的行不可能从 UI 走到这里，但判定只有一处。
    fn send_with(
        &mut self,
        anchor: Option<String>,
        choice: Option<crate::outbox::BusyPolicy>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // 面板在场时，回车归面板（拦键在 interceptor 里做）；这里再兜一道，
        // 防止某个路径绕过去把 `/deep` 当消息发出去。
        if self.slash_visible(cx) {
            return false;
        }
        // ── 忙时发送语义（Desk-A4）──
        // 生成中**可以**发，但语义必须明确：能力门（capability.rs）说了算，
        // 这里只消费判定，不悄悄换行为：
        // - followUp 可用 → 按「随后追问」发（引擎 queue 别名，忙时排队）；
        // - steer 可用 → 只有面板里那一行能选（`Alt ⏎`）；不默认插话；
        // - 都不支持 → 退回明确拦下（面板那两行灰着，理由照能力门写）。
        let was_busy = self.busy();
        let (busy, abort) = if was_busy {
            self.busy_send_policy(choice)
        } else {
            (None, crate::outbox::AbortPolicy::Withdraw)
        };
        if was_busy && busy.is_none() {
            log::info!("正在生成且能力不支持忙时发送，这一句不发（回车被拦下）");
            return false;
        }
        let Some(id) = self.selected else {
            return false;
        };
        let Some(engine) = self.engine.clone() else {
            return false;
        };

        // ── 正文 + 锚 ──
        let (text, anchor) = match anchor {
            None => {
                let text = self.input.read(cx).value().to_string();
                let text = text.trim().to_string();
                if text.is_empty() {
                    return false;
                }
                // 没配凭证不是「功能关掉」：输入框照常能打、这一条照常发，
                // 只是先把 503 说在前面（Nous #44 的语义）。
                if self
                    .caps
                    .as_ref()
                    .is_some_and(|cap| !cap.runtime.provider.configured)
                {
                    let message = self
                        .caps
                        .as_ref()
                        .map(|cap| cap.runtime.provider.message.clone())
                        .filter(|m| !m.is_empty())
                        .unwrap_or_else(|| "没配凭证，这一条可能回 503".to_string());
                    self.notify(message, NoticeKind::Info, cx);
                }
                self.input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                });
                // 发出去 = 这一轮的大粘贴已经处理完了，选择条 / 代价行一并撤掉
                // （这是四个「允许它消失」的出口之一，见 `Stash` 的注释）。
                self.paste.clear();
                self.paste_len = 0;
                // 02-C：发出去的这句话不再是草稿 —— 清掉当前草稿，但**不存快照**
                // （发出去不是误删，见票面）。草稿历史里已有快照照样留着。
                // 重发（`anchor` 那一支）没动输入框，就不碰草稿账。
                self.draft_note_cleared(cx);
                // 自己先当听众：先在本地插一条用户气泡，再开流。**只有新发才插**。
                self.entries.push(nous_engine::types::Entry {
                    id: serde_json::Value::Null,
                    kind: "pi.user".into(),
                    text: Some(text.clone()),
                    parent: None,
                    extra: Default::default(),
                });
                // Desk-A10（#89）判据 5：活跃轮次的起点立起来，KEEP=12 不裁它。
                self.sync_nav_floor();
                (text, crate::retry::anchor())
            }
            Some(anchor) => match self.pending.clone().filter(|p| p.session == id) {
                Some(pending) => (pending.text, anchor),
                None => {
                    log::warn!("没有这条会话的待发记录，重发没发出去");
                    return false;
                }
            },
        };
        // 锚归这一条消息：后面的自动重试、红条上的「重试」都从这里取。
        // Desk-A4：忙时策略在发送时现算（能力门说了算），随条目入队存档。
        self.pending = Some(Pending {
            session: id,
            text: text.clone(),
            anchor: anchor.clone(),
        });
        self.live_messages.clear();
        self.live_tools.clear();
        self.closed_tools.clear();
        self.tools_tree_open = false;
        self.tool_detail = None;
        // **不换 Live**：常连的合帧循环靠 `Arc::ptr_eq` 认身份，换掉会让循环退场。
        self.live_state.reset_round();
        self.streaming = true;
        self.turn_error = None;
        self.user_stopped = false;
        // Desk-A4：这一条已经走出了拒收 / 没跑起来的那一轮，面板里那行「同锚重试」
        // 不该再挂在旧账上（真正失败时 `restore_failed_text` 会重新记一条）。
        self.reject = None;
        // 面板问的是「这句去哪儿」—— 发出去了就有答案了。这里只收状态，
        // 焦点归调用方那一侧（`delivery_close` 负责把光标还回输入框）。
        self.delivery.close();
        // 新的一轮：上一轮的停止过程结束（新 send 只在没在生成时能点出来）。
        self.reset_stop_ui();
        self.run_live = true;
        // 历史整份重画（`select_session(force)` 会拉），乐观气泡账清空。
        self.optimistic.clear();
        // 回执**不看焦点**：手刚离开回车，响的读就是这一刻。默认开（`sound.toml` 可关）。
        crate::sound::chime(self.sound, crate::sound::Cue::Send, true);

        // **先起流、再 clone `Live`**：`start_stream` 在 `stream_for` 还不是这条会话时
        // 会 `live_state = Live::new()`（第一次发、刚 connect 完就是这种）。反过来先 clone，
        // 失败回执就写到那份孤儿 Live 上，谁都读不到（`notes/engine.md` §2.4）。
        self.start_stream(cx);
        // Desk-A5 修复：记下「发送前基线」的分界线，并声明本轮要一份带 run 的新基线
        // （`start_stream` 若重建了 Live，计数从 0 起 —— 首帧快照就是发送后的）。
        self.round_baseline_snapshots = self.live_state.snapshots_applied();
        self.baseline_wanted = true;
        let live = self.live_state.clone();
        cx.notify();

        self.spawn_send(engine, id, text, anchor, busy, abort, was_busy, live, cx);
        true
    }

    /// 忙时发送策略（Desk-A4）：能力门唯一判定（`capability.rs`），这里只消费。
    ///
    /// 返回 `(busy, abort)`：`busy = None` = 此刻不该发（能力不支持忙时语义）。
    /// 部署引擎：`followUp` 已收（`queue` 别名）；`steer` 还没接线
    /// （`agent.features.steer = false`）—— 面板里那一行灰着并写明理由；
    /// 不许「支持就默认插话」这种悄悄换行为。
    fn busy_send_policy(
        &self,
        choice: Option<crate::outbox::BusyPolicy>,
    ) -> (Option<crate::outbox::BusyPolicy>, crate::outbox::AbortPolicy) {
        use crate::outbox::BusyPolicy;
        let follow_up = self.feature_enabled(crate::capability::Feature::FollowUp);
        let steer = self.feature_enabled(crate::capability::Feature::Steer);
        match choice {
            // 面板 / `Ctrl ⏎` 明说要什么：只放行能力门亮着的那一项。
            Some(BusyPolicy::FollowUp) if follow_up => (
                Some(BusyPolicy::FollowUp),
                crate::outbox::AbortPolicy::Withdraw,
            ),
            Some(BusyPolicy::Steer) if steer => (
                Some(BusyPolicy::Steer),
                crate::outbox::AbortPolicy::Withdraw,
            ),
            // 「等这一轮结束」在面板里就走了本机发件箱，不该走到这里；真走到了
            // 也只按引擎自己的默认排队语义发（不编第三种行为）。
            Some(BusyPolicy::Queue) => (
                Some(BusyPolicy::Queue),
                crate::outbox::AbortPolicy::Withdraw,
            ),
            // 默认项 = followUp（demo 07 的第一行）。能力没声明就不发 ——
            // 不许悄悄换成 steer / 普通排队。
            None if follow_up => (
                Some(BusyPolicy::FollowUp),
                crate::outbox::AbortPolicy::Withdraw,
            ),
            _ => {
                log::info!("忙时发送：这一项能力没声明，这一句不发（{choice:?}）");
                (None, crate::outbox::AbortPolicy::Withdraw)
            }
        }
    }

    /// 发消息 + **静默幂等重试**（Desk#61，demo 04-B）+ **离线进发件箱**（Desk#60，03-B）。
    ///
    /// 三件事，全在 UI 侧（`client.rs` 保持哑）：
    /// 1. 只有 `EngineError::retryable()`（**网络错 / 5xx / 429**）才重发，正文与
    ///    **同一个 `requestId`** 原样复用 —— 引擎靠锚认出重放，不会落第二条；
    /// 2. 退避 0.5s→1s→2s，最多 3 次。期间**不出红条**（`live.fail` 一次都不调），
    ///    只给一次发送按钮短脉冲 + 状态区一次「↻」；
    /// 3. 结局分四种（[`SendEnd`]），判定只在 [`crate::retry::after_failure`] 一处：
    ///    - 网络错 / 5xx / 429 都**先走完退避预算**，用完才进发件箱（晚到比丢掉强）；
    ///    - 4xx（请求本身错）→ 红条照旧，不重试也不入队；
    ///    - `JoinError` → **结果未知**：不置 `Sent`、不弹红条，只记日志。
    ///
    /// 用户按停止、换会话、又发一条新的 → `retry.alive(token)` 不成立：**收尾时先校验
    /// token**，对不上就一个字都不许改（既不写红条，也不去清别人新一轮的 `retry` /
    /// `streaming` / `live`）。
    // Desk-A4：`busy` / `abort` / `was_busy` 三根线跟着锚走，与 `outbox.rs` 的
    // `row()` 同款手法（参数到 10，收包要动调用点，暂 allow）。
    #[allow(clippy::too_many_arguments, reason = "Desk-A4：策略线跟着锚走")]
    fn spawn_send(
        &mut self,
        engine: std::sync::Arc<nous_engine::EngineClient>,
        id: i64,
        text: String,
        anchor: String,
        busy: Option<crate::outbox::BusyPolicy>,
        abort: crate::outbox::AbortPolicy,
        was_busy: bool,
        live: Live,
        cx: &mut Context<Self>,
    ) {
        let token = self.retry.begin(Some(id));
        let mut delivered: Option<nous_engine::types::Submission> = None;
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else {
                return;
            };
            let mut attempts_done: u32 = 0;
            // 回执延迟（送达时记）：真机排查的第一现场 —— 回答已经到了、回执晚几秒，
            // 界面就会被秒回看门狗判「本轮已收场」（坑 243）。
            let mut receipt_ms: f64 = 0.0;
            let end = loop {
                // 一次 `send_message` = 一次 HTTP：循环在**这一层**，不塞进协议层
                // （塞进去的话 `Submission` 回执会被循环吞掉，发件箱的送达确认就没了）。
                // 三分支与锚的复制都收在 `retry::send_once`（和发件箱那条循环共用）。
                // Desk-A4：忙时策略原样带进每次重发（同锚同策略，重放不落第二条）。
                let started = std::time::Instant::now();
                let outcome = crate::retry::send_once(
                    handle.clone(),
                    engine.clone(),
                    id,
                    text.clone(),
                    anchor.clone(),
                    busy.as_ref().map(|b| b.as_str().to_string()),
                    Some(abort.as_str().to_string()),
                )
                .await;
                if matches!(outcome, crate::retry::Outcome::Delivered(_)) {
                    receipt_ms = started.elapsed().as_secs_f64() * 1000.0;
                    log::info!("发送回执：{receipt_ms:.0}ms（锚 {anchor}）");
                }
                let err = match outcome {
                    // 送达：正文走 SSE，这一轮的回执不用。
                    crate::retry::Outcome::Delivered(submission) => {
                        // 收据里的 `submissionId` 是**引擎认得的那条**：先记进状态机。
                        // 它此刻通常还是 `queued`（run 稍后才起），这正是「本轮还没收场」
                        // 的一手证据（2026-12-07 真机：等快照告诉我们就晚了 2 秒）。
                        let sid = submission
                            .submission_id
                            .as_i64()
                            .or_else(|| submission.submission_id.as_str().and_then(|s| s.parse().ok()));
                        live.note_submission(sid, &anchor);
                        delivered = Some(submission);
                        break SendEnd::Sent
                    }
                    crate::retry::Outcome::Failed(e) => e,
                    crate::retry::Outcome::Unknown(why) => {
                        // 不是「发不出去」，也**不是送达**：结果未知，交给收尾那条路。
                        break SendEnd::Unknown(why);
                    }
                };
                match crate::retry::after_failure(&err, attempts_done) {
                    // 重试用完仍在报可重试的错（网络错 / 5xx / 429）：消息不能丢。
                    crate::retry::AfterFailure::Queue => {
                        log::warn!("重试用完仍失败，进发件箱（锚 {anchor}）：{err}");
                        break SendEnd::Queued(err);
                    }
                    crate::retry::AfterFailure::Fail => {
                        log::warn!("发消息失败（不再重试）：{err}");
                        break SendEnd::Failed(err);
                    }
                    crate::retry::AfterFailure::Retry => {}
                }
                attempts_done += 1;
                let delay = crate::retry::backoff(attempts_done - 1)
                    .expect("Retry 成立就有退避时长");
                log::info!(
                    "发消息失败，{delay:?} 后第 {attempts_done} 次重试（同一个锚 {anchor}）：{err}"
                );
                // 立「↻ 重试中」+ 一次脉冲；红条继续按住。
                if !this
                    .update(cx, |this, cx| this.retry_note(token, attempts_done, cx))
                    .unwrap_or(false)
                {
                    return;
                }
                Timer::after(delay).await;
                // 退避完了再看一眼：这期间用户可能按了停止 / 换了会话。
                if !this
                    .update(cx, |this, _| this.retry.alive(token))
                    .unwrap_or(false)
                {
                    log::info!("退避期间这一轮已经作废，静默退场（锚 {anchor}）");
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                // **收尾先校验 token**（评审 2026-12-05 P0-2）：旧一轮回来时，新一轮
                // 可能已经开张 —— 这时候 `retry.idle()` 会清掉别人的状态，`streaming`
                // / `live` 也会扣到别人头上。对不上就一个字都不改。
                if !this.retry.alive(token) {
                    log::info!(
                        "这一轮已经作废，收尾时不再改状态（锚 {anchor} · 回执 {receipt_ms:.0}ms 才到）"
                    );
                    return;
                }
                this.retry.idle();
                match end {
                    SendEnd::Sent => {
                        // Desk-A5：乐观气泡账 —— submissionId（durable）→ 本地插的
                        // 那条用户气泡正文。abort 撤回排队输入（withdraw）时凭它撤
                        // 气泡；keep 的项留在队列里，下一轮被答时历史整份替换。
                        if let Some(submission) = delivered
                            && let Some(sid) = submission.submission_id.as_i64()
                        {
                            this.optimistic.insert(sid, text.clone());
                        }
                    }
                    // 进发件箱：**不出红条**（它是「晚点到」，不是「失败」），也
                    // **不在聊天里留乐观气泡**（重连后历史里会有真的那条）。
                    // Desk-A4：策略随条目入队（同策略恢复）。
                    SendEnd::Queued(err) => {
                        this.outbox_after_send(id, &text, &anchor, busy, abort, was_busy, &err, cx)
                    }
                    // 4xx（409 ConversationBusy / ConversationIdle / validation 等拒绝）：
                    // **不自动重试**（`after_failure` 已判 Fail），红条照旧，
                    // 但正文回到可编辑 / 可重发位置（判据 8：不丢话）。
                    SendEnd::Failed(err) => {
                        this.restore_failed_text(id, &text, &err, cx);
                        live.fail(err.to_string());
                    }
                    // 结果未知：不弹红条、不置 Sent、不入队（锚还是那一个，用户重试
                    // 会是同一个锚 → 引擎当重放，不会落第二条）。
                    SendEnd::Unknown(why) => {
                        log::warn!("发消息结果未知（锚 {anchor}，会话 {id}）：{why}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 4xx 拒绝后的正文恢复（Desk-A4 判据 8）：撤回乐观气泡 + 正文回输入框。
    ///
    /// 「可编辑 / 可重发位置」= 输入框（`draft_fill` 下一帧填，`set_value` 要 `&Window`）。
    /// 不自动重试：红条上的「重试」按钮用**同一个锚**重发（幂等，不会落第二条）。
    /// 只在当前还选着这条会话时回填 —— 切走了就留在 `pending`，重试时取。
    fn restore_failed_text(
        &mut self,
        session: i64,
        text: &str,
        err: &EngineError,
        cx: &mut Context<Self>,
    ) {
        self.drop_optimistic(text);
        log::warn!("发消息被拒（{err}）：正文回到输入框，不自动重试");
        // Desk-A4：拒收证据进投递面板（状态码 + 引擎原话）。正文与锚仍只在
        // `pending` 里那一份 —— 面板不存第二份正文。
        self.reject = Some(crate::delivery::Reject::from_error(err));
        if self.selected == Some(session) {
            self.draft_fill = Some(text.to_string());
            self.draft_fill_is_new = false;
        }
        cx.notify();
    }

    /// 退避前：把「↻ 重试中」立起来，返回 false = 这一轮已经不该重试了
    /// （用户按了停止、换了会话、又发了一条新的）。
    fn retry_note(&mut self, token: u64, attempt: u32, cx: &mut Context<Self>) -> bool {
        if !self.retry.note(token, attempt) {
            return false;
        }
        cx.notify();
        true
    }

    // ── 离线发件箱（Desk#60 · demo 03-B 方案 B）─────────────────────────

    /// 一条消息没送出去、但不该丢：入队 + 落盘 + 状态区说话。
    ///
    /// 只从 `spawn_send` 的 `SendEnd::Queued` 来（退避预算用完了仍在报网络错 / 5xx / 429）。
    /// 三件事必须一起做，少一件就出假象：
    /// 1. **把乐观气泡撤掉** —— 离线时不能让聊天里留一条“已经发了”的 msg
    ///    （票面 §3：重连后历史里会来真的那条，两条并排就是假的）；
    /// 2. **把“正在生成”收掉** —— 并没有任何一轮在跑，输入区要回到能发的样子；
    /// 3. 落盘 —— 不落盘就只是「内存里的一个列表」，重启就没了。
    #[allow(clippy::too_many_arguments, reason = "Desk-A4：策略线跟着条目走")]
    fn outbox_after_send(
        &mut self,
        session: i64,
        text: &str,
        anchor: &str,
        busy: Option<crate::outbox::BusyPolicy>,
        abort: crate::outbox::AbortPolicy,
        was_busy: bool,
        err: &EngineError,
        cx: &mut Context<Self>,
    ) {
        self.drop_optimistic(text);
        if !was_busy {
            // 新一轮根本没跑起来（离线 / 没连上）：「正在生成」收掉，输入区回到能发。
            self.streaming = false;
            self.live_messages.clear();
            self.live_tools.clear();
            self.closed_tools.clear();
            self.tools_tree_open = false;
        self.tool_detail = None;
        }
        // was_busy（忙时 followUp 发送失败）：**这一轮还在跑** —— 不动 streaming /
        // live 状态，只撤这一条消息的乐观气泡；队列里留着，下一边界再试。
        // Desk-A4：策略随条目入队 —— 重启恢复时同策略补发（离线时选了
        // 「随后追问」，重启后不能悄悄变成普通排队）。
        let busy = busy.unwrap_or(crate::outbox::BusyPolicy::Queue);
        let n = self.outbox.enqueue(crate::outbox::Item::with_policy(
            session,
            text,
            anchor.to_string(),
            crate::local_store::now_secs(),
            busy,
            abort,
        ));
        log::warn!("消息进发件箱（会话 {session}，第 {n} 条）：{err}");
        self.outbox_persist("入队");
        // 文案只有一个出处（`outbox::status_text`）：`Link` 说离线才说「离线」，
        // 只是 5xx 用完额度的那种别硬说离线。
        let line = crate::outbox::status_text(!self.link.is_online(), n)
            .unwrap_or_else(|| format!("已进发件箱 {n}"));
        self.notify(line, NoticeKind::Info, cx);
        cx.notify();
    }

    /// 把自己刚刚插的那条乐观气泡撤掉。
    ///
    /// **只认自己插的形状**（`id` 是 `null` 的本地用户气泡 + 正文一字不差）：
    /// 引擎回来的条目都带真 id，不会误删别人的；历史里可能本来就有一模一样的一句，
    /// 所以匹配到 `null` 的才动。离线时这一条必须撤 —— 否则重连后历史里来真的那条，
    /// 屏幕上就是两条并排的「同一句话」（票面 §3）。
    fn drop_optimistic(&mut self, text: &str) {
        let pos = self.entries.iter().rposition(|e| {
            e.id.is_null() && e.kind == "pi.user" && e.text.as_deref() == Some(text)
        });
        if let Some(ix) = pos {
            self.entries.remove(ix);
        }
    }

    /// 队列落盘。失败只记日志（照 `recent.rs` 的规矩：不弹给用户、不拦流程）。
    fn outbox_persist(&self, what: &str) {
        match self.outbox.save() {
            Ok(path) => log::info!("发件箱{what}：{} 条 → {}", self.outbox.len(), path.display()),
            Err(e) => log::warn!("发件箱{what}没写进盘（不影响本次运行）：{e}"),
        }
    }

    /// 标题栏「发件箱 N」：开 / 关抽屉。
    pub(crate) fn outbox_toggle(&mut self, cx: &mut Context<Self>) {
        self.outbox_open = !self.outbox_open;
        if !self.outbox_open {
            self.outbox.cancel_edit();
        }
        cx.notify();
    }

    pub(crate) fn outbox_close(&mut self, cx: &mut Context<Self>) {
        self.outbox_open = false;
        self.outbox.cancel_edit();
        cx.notify();
    }

    /// Esc：编辑中的先退编辑，再按一次才收抽屉。
    ///
    /// 返回 `false` = 发件箱没开着，这个 Esc 不归我们管。
    fn outbox_esc(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.outbox_open {
            return false;
        }
        if self.outbox.editing().is_some() {
            self.outbox.cancel_edit();
            log::info!("发件箱：退出编辑（Esc）");
        } else {
            self.outbox_open = false;
            log::info!("发件箱：收起（Esc）");
        }
        cx.notify();
        true
    }

    /// 点「编辑」：把这条正文排到下一帧填进输入框。
    fn outbox_begin_edit(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.outbox.get(id).is_none() {
            return;
        }
        self.outbox.begin_edit(id);
        cx.notify();
    }

    fn outbox_cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.outbox.cancel_edit();
        cx.notify();
    }

    /// 点「保存」：正文变了 → **必须换锚**（不然引擎当重放，改过的字直接被丢掉）。
    fn outbox_save_edit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.outbox.editing().map(|s| s.to_string()) else {
            return;
        };
        let text = self.outbox_input.read(cx).value().to_string();
        // 新锚：和发送那条路同一个发生器（`retry::anchor`），形状一致。
        let anchor = crate::retry::anchor();
        if !self.outbox.edit(&id, &text, &anchor) {
            self.notify("正文不能是空的", NoticeKind::Info, cx);
            return;
        }
        log::info!("发件箱：#{} 改了正文，换锚 {anchor}", id);
        self.outbox_persist("改稿");
        cx.notify();
    }

    /// 点「撤回」：整条删掉，落盘。
    fn outbox_retract(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(gone) = self.outbox.remove(id) else {
            return;
        };
        log::info!(
            "发件箱：撤回一条（会话 {}，{} 字），还剩 {} 条",
            gone.session,
            gone.chars(),
            self.outbox.len()
        );
        self.outbox_persist("撤回");
        cx.notify();
    }

    /// 点「立即发送」：不等连接跃迁，现在试这一条。
    ///
    /// 失败就原地回队（`Verdict::Later` 留着、`Bad` 标坏），**不丢**。
    fn outbox_send_now(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.outbox_busy {
            self.notify("正在发上一条，等一下", NoticeKind::Info, cx);
            return;
        }
        if self.outbox.get(id).is_none() {
            return;
        }
        log::info!("发件箱：立即发送 #{}（不等连接跃迁）", id);
        self.outbox_busy = true;
        self.outbox_pump(Some(id.to_string()), cx);
    }

    /// 连接回到了 `Online`：把队列按顺序送出去。
    ///
    /// **只在 `Link` 跃迁到 `Online` 的那一次调**（`link_up`）—— 不另起轮询，
    /// 不自己在在线状态里存第二份真相（Desk#62）。
    /// 「秒回收场」（#80 补丁 / `坑.md` 245、248）：这一轮已经 idle 满一秒、从没见过
    /// `run`、本地又有回复 → 按「本轮收场」结算并让调用方重拉历史。
    ///
    /// 判据为什么不写成「有新帧才判」：它等的是**时间**（静默满 1 秒），帧不来就永远
    /// 轮不到它 —— 真机里看门狗（2 秒）以 1 秒之差先开火，收场从 1 秒变 2 秒。
    /// 返回 `true` = 结算了（调用方负责 `reload`）。
    fn settle_quiet(
        &mut self,
        idle_since: Option<std::time::Instant>,
        ever_saw_run: bool,
        idle_snapshot: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        // 缓冲 1 秒（`坑.md` 245）：`idle_snapshot` 也会由事件重算，`message_end` 一到
        // 就是「没 run、没未定稿消息」—— 直接收场会把 onYield 的第二段掐死。
        let idle_quiet = idle_since.is_some_and(|t| t.elapsed() >= Duration::from_secs(1));
        let has_reply = self.live_messages.iter().any(|m| !m.text().trim().is_empty())
            || self.entries.last().is_some_and(|e| {
                e.kind == "pi.assistant" && e.text.as_deref().is_some_and(|t| !t.trim().is_empty())
            });
        if !(self.streaming && idle_snapshot && idle_quiet && !ever_saw_run && !self.user_stopped
            && has_reply)
        {
            return false;
        }
        self.streaming = false;
        self.optimistic.clear();
        self.live_messages.clear();
        self.live_tools.clear();
        self.sync_nav_floor();
        if !matches!(self.stop, crate::stop_state::StopState::Stopped) {
            self.stop = crate::stop_state::StopState::default();
            self.stop_began = None;
        }
        self.flush_outbox(cx);
        crate::sound::chime(self.sound, crate::sound::Cue::Done, !self.focused);
        log::info!("秒回收场：快照已 idle 且本地有回复，按「本轮收场」重拉历史");
        true
    }

    fn flush_outbox(&mut self, cx: &mut Context<Self>) {
        if self.outbox_busy || self.outbox.is_empty() {
            return;
        }
        self.outbox_busy = true;
        log::info!("连接回来，发件箱开始补发：{} 条", self.outbox.len());
        self.outbox_pump(None, cx);
    }

    /// 发件箱流水线：一次一条、按 `created_at` 升序。
    ///
    /// `only = Some(id)` = 「立即发送」点的那一条（离线也试）；`None` = 正常 flush
    /// （离线一条都不发，判据在 `outbox::next_step`）。
    fn outbox_pump(&mut self, only: Option<String>, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else {
            self.outbox_busy = false;
            return;
        };
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else {
                // runtime 没起（退出中）：把闸放开，别让「在跑」永远挂在那儿。
                let _ = this.update(cx, |this, cx| {
                    this.outbox_busy = false;
                    cx.notify();
                });
                return;
            };
            let mut only = only;
            loop {
                let job = this
                    .update(cx, |this, _| this.outbox_take_job(&only))
                    .ok()
                    .flatten();
                let Some(job) = job else {
                    break;
                };
                let (session, text, anchor) = (job.session, job.text.clone(), job.anchor.clone());
                // 一次 `send_message` = 一次 HTTP，锚原样复用：重放不会落第二条。
                // Desk-A4：忙时 / abort 策略从**条目**读（入队时存的），不靠 UI 现猜 ——
                // 重启恢复后同策略补发。
                // 三分支的收口与 `spawn_send` 共用 `retry::send_once`。
                let outcome = crate::retry::send_once(
                    handle.clone(),
                    engine.clone(),
                    session,
                    text,
                    anchor,
                    Some(job.busy.as_str().to_string()),
                    job.on_abort().map(|s| s.to_string()),
                )
                .await;
                let cont = this
                    .update(cx, |this, cx| this.outbox_finish(&job, outcome, cx))
                    .unwrap_or(false);
                if !cont {
                    break;
                }
                // 「立即发送」只针对点的那一条；之后回到正常顺序。
                only = None;
            }
            let _ = this.update(cx, |this, cx| {
                this.outbox_busy = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// 这一片该发哪一条（`None` = 没得发，收摊）。
    fn outbox_take_job(&self, only: &Option<String>) -> Option<crate::outbox::Item> {
        match only {
            // 用户点名要发这一条：不看在线、再看坏标记（他就是要试）。
            Some(id) => self.outbox.get(id).cloned(),
            None => self.outbox.next_step(self.link.is_online()),
        }
    }

    /// 一条发完之后：出队 / 留着等 / 标坏。返回 `true` = 可以接着发下一条。
    fn outbox_finish(
        &mut self,
        job: &crate::outbox::Item,
        outcome: crate::retry::Outcome,
        cx: &mut Context<Self>,
    ) -> bool {
        match outcome {
            crate::retry::Outcome::Delivered(_) => {
                self.outbox.remove(&job.id);
                let left = self.outbox.len();
                log::info!(
                    "发件箱送出一条（会话 {}，锚 {}），还剩 {left} 条",
                    job.session,
                    job.anchor
                );
                self.outbox_persist("送出");
                if left == 0 {
                    self.notify("发件箱已清空", NoticeKind::Info, cx);
                }
                // 这一条现在真的在引擎里了：正看着这条会话就把历史重拉一遍
                // （不然聊天区里看不到刚补发的那一句）。正在生成就不扰动它。
                if self.selected == Some(job.session) && !self.streaming {
                    self.select_session(job.session, true, cx);
                }
                true
            }
            crate::retry::Outcome::Failed(e) => match crate::outbox::verdict(&e) {
                crate::outbox::Verdict::Later => {
                    // 引擎 / 网络那边还没好：留在队列里等下一次跃迁，**别丢**。
                    self.outbox.note_attempt(&job.id);
                    self.outbox_persist("记一次失败");
                    log::warn!("发件箱这一条还发不出去，留在队列里等下一次连接跃迁：{e}");
                    self.notify("这一条还发不出去，留在发件箱", NoticeKind::Error, cx);
                    // 停：接着试只会白跑（下一次 `Link` 跃迁会再来）。
                    false
                }
                crate::outbox::Verdict::Bad => {
                    // 4xx：请求本身错，再试也是同一句话。标出来，跳过它继续下一条。
                    self.outbox.note_attempt(&job.id);
                    self.outbox.mark_bad(&job.id);
                    self.outbox_persist("标坏条目");
                    log::warn!("发件箱这一条发不出去（请求本身被拒）：{e}");
                    self.notify("发件箱里有 1 条发不出去", NoticeKind::Error, cx);
                    true
                }
            },
            crate::retry::Outcome::Unknown(why) => {
                // 任务没跑完（进程在退 / runtime 停了）：不是「发不出去」，下次再说。
                // 条目**留在队列里**：锚没变，重发是同一个锚，引擎当重放。
                log::warn!("发件箱发送结果未知，条目留在队列里：{why}");
                false
            }
        }
    }

    /// 发件箱抽屉。画在聊天区上层（`nav_ui` 那条目录列之外唯一一块盖聊天区的浮层），
    /// 状态与回调从这儿递进去，版式全在 `outbox.rs`。
    fn outbox_overlay(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.outbox_open {
            return None;
        }
        // 刚点「编辑」：这一帧手上有 `window`，填初值 + 抢焦点（照 `rename_overlay`）。
        if let Some((_, text)) = self.outbox.take_fresh() {
            self.outbox_input.update(cx, |input, cx| {
                input.set_value(text, window, cx);
            });
            let handle = self.outbox_input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        let hooks = crate::outbox::Hooks {
            close: Rc::new(cx.listener(|this, _: &ClickEvent, _, cx| this.outbox_close(cx))),
            edit: Rc::new(cx.listener(|this, id: &String, _, cx| this.outbox_begin_edit(id, cx))),
            cancel_edit: Rc::new(
                cx.listener(|this, _: &ClickEvent, _, cx| this.outbox_cancel_edit(cx)),
            ),
            save: Rc::new(
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.outbox_save_edit(window, cx)
                }),
            ),
            retract: Rc::new(cx.listener(|this, id: &String, _, cx| this.outbox_retract(id, cx))),
            send_now: Rc::new(cx.listener(|this, id: &String, _, cx| this.outbox_send_now(id, cx))),
        };
        let max_h = (window.viewport_size().height.as_f32() - 140.).max(220.);
        let sessions = &self.sessions;
        let name_of = move |id: i64| {
            sessions
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| format!("会话 {id}"))
        };
        let view = crate::outbox::View {
            outbox: &self.outbox,
            input: &self.outbox_input,
            name_of: &name_of,
            max_h,
            hooks: &hooks,
            scroll: &self.outbox_scroll,
            bar: self.bar(Bar::Outbox),
        };
        Some(crate::outbox::drawer(self.outbox_open, &view, cx))
    }

    // ── Desk-A4（#83）：忙时投递面板（demo 2.0 方案 07）──────────────────
    //
    // 一层**纯界面**的模态：面板本身（`delivery.rs`）只看这一帧的事实快照，
    // 状态机 / 排队 / 发件箱 / 能力门全在它们自己的地方。这里只干三件事：
    // 1. 把事实拼成 `View`（本机条目、引擎队列、被拒那行、四个去向的灰态）；
    // 2. 把面板上的动作接回已有的出口（`send_with` / `outbox.enqueue` / `retry_last`）；
    // 3. 键盘（↑↓ / ⏎ / Alt ⏎ / Tab / Del / `Ctrl 2` / `esc`；开合只剩按钮）。
    //
    // **边界**：忙时 reset 排队提示不在面板里（归 Desk-A6 / #85 的输入区 pill），
    // 停止时的 keep / withdraw 也不在这儿选（demo 07 的叠条写明「停止策略在停止时另选」）。

    /// 开「这条话去哪儿」。返回 `true` = 面板现在开着。
    ///
    /// 两种时候开：**忙时 + 手上有字**（demo 07 的落地口径），或者**上一句被引擎拒收**
    /// （409 / 4xx —— 那时可能已经不在生成，但「同锚重试」得有个去处）。
    /// 其余时候回车照旧直发：闲时没有「去哪儿」的歧义，空面板只是白占一屏。
    fn delivery_open(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.selected.is_none() || self.newchat.open {
            return false;
        }
        // 已经开着就不动光标（点发送键再点一次不该把选中的行顶回第一项）。
        if self.delivery.is_open() {
            return true;
        }
        // 没在生成也值得开的一种情况：**上一句被引擎拒收**（409 / 4xx）。那时
        // 这一轮根本没跑起来（`streaming=false`），但发件箱 tab 里那行「同锚重试」
        // 得有个入口 —— 不能只挂在忙时面板上（demo 07 的 ⑦）。
        let rejected = self.reject.is_some()
            && self
                .pending
                .as_ref()
                .is_some_and(|pending| Some(pending.session) == self.selected);
        let busy = self.busy();
        let body = self.input.read(cx).value().trim().to_string();
        if !delivery_opens(busy, rejected, body.is_empty()) {
            if !busy && !rejected {
                // 闲时不需要「去哪儿」：直接发 / 直接不发都是回车一颗键的事。
                log::info!("投递面板：没有在生成、也没有被拒的那句，不弹面板（闲时回车直发）");
            } else {
                log::info!("投递面板：输入框是空的，没什么可投递");
            }
            return false;
        }
        let options = self.delivery_options();
        self.delivery.open_at(&options);
        // 不在生成 = 四个去向里的两个忙时项没意义：直接停发件箱 tab，
        // 让人看见被拒那行（而不是先展示四个点不动的去向）。
        if !busy {
            self.delivery.set_tab(crate::delivery::Tab::Outbox);
        }
        // 面板拿走键盘：输入框 blur 掉，否则敲的字会悄悄落进正文（面板里没有编辑框）。
        window.blur(cx);
        log::info!(
            "投递面板：打开（tab={:?}，光标落在第 {} 项）",
            self.delivery.tab(),
            self.delivery.cursor()
        );
        cx.notify();
        true
    }

    /// 收起面板，**正文不动**（判据 8：不丢话），焦点回输入框。
    ///
    /// 幂等：面板已经被 `send_with` 收掉时照样要把光标还回输入框
    /// （不然「点追问发出去之后键盘落在空气里」）。
    fn delivery_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.delivery.is_open() {
            self.delivery.close();
            log::info!("投递面板：收起（正文不动）");
        }
        let handle = self.input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// 面板里的「同锚重试」（点那行 / 发件箱 tab 上按 `⏎`）。
    ///
    /// 复用红条那颗同一个出口（`retry_last`：同一个锚，重放不落第二条）。
    /// 发出去了就收面板；没发出去（能力拦下 / 还在生成）就留着这行与红条。
    fn delivery_retry_reject(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.retry_last(window, cx);
        if self.reject.is_none() {
            self.delivery_close(window, cx);
        }
    }

    /// 面板的键盘。返回 `true` = 这个组合归面板（外层 `interceptor` 会
    /// `stop_propagation`，输入框的 Enter / 上 / 下 一个都不会跑）。
    ///
    /// 两个调用点：Ctrl 分支（只剩 `Ctrl 2` 切 tab）和裸键分支（↑↓ / ⏎ / …）。
    /// 面板关着时什么都不接 —— 不给别的页面凭空添键位（`Ctrl K` 已退役，
    /// 入口是工具行那颗按钮，见 `open_delivery_panel`）。
    fn delivery_key(
        &mut self,
        ks: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // `Tab` 在本文件另有所指（页面 tab），这里显式换个名字，别遮蔽。
        use crate::delivery::{Dest, Tab as DeliveryTab};
        let key = ks.key.as_str();
        if ks.modifiers.control {
            if ks.modifiers.alt || ks.modifiers.platform {
                return false;
            }
            return match key {
                // `Ctrl K` **退役**（2026-12-07 用户拍板）：它要先判「这一轮在不在跑」，
                // 判错就没入口 —— 真机连踩两次（`坑.md` 147 / 148）。入口只留工具行
                // 那颗「这条话去哪儿」按钮：人的显式动作，不看忙闲。
                // 发件箱 tab（demo 的 `Ctrl 2`）。面板关着就不抢这个键；
                // 开着就两边切（再按一次回「投递去向」，不至于按进去出不来）。
                "2" => {
                    if !self.delivery.is_open() {
                        return false;
                    }
                    let next = match self.delivery.tab() {
                        DeliveryTab::Outbox => DeliveryTab::Dest,
                        DeliveryTab::Dest => DeliveryTab::Outbox,
                    };
                    self.delivery.set_tab(next);
                    cx.notify();
                    true
                }
                _ => false,
            };
        }
        if !self.delivery.is_open() {
            return false;
        }
        // 发件箱 tab 上没有「去向」可选：`⏎` = 被拒那行的「同锚重试」，
        // 其余归面板的键吃掉（面板开着时输入框是 blur 的，漏下去只会误触发别处）。
        if self.delivery.tab() == DeliveryTab::Outbox {
            return match key {
                "escape" => {
                    self.delivery_close(window, cx);
                    true
                }
                "enter" => {
                    if self.reject.is_some()
                        && self
                            .pending
                            .as_ref()
                            .is_some_and(|pending| Some(pending.session) == self.selected)
                    {
                        log::info!("投递面板：发件箱 tab 上按下 ⏎ —— 同锚重试");
                        self.delivery_retry_reject(window, cx);
                    }
                    true
                }
                "up" | "down" | "tab" | "delete" => true,
                _ => false,
            };
        }
        match key {
            "escape" => {
                self.delivery_close(window, cx);
                true
            }
            "up" | "down" => {
                let options = self.delivery_options();
                self.delivery
                    .move_by(&options, if key == "up" { -1 } else { 1 });
                cx.notify();
                true
            }
            // `Alt ⏎` = 插话（demo 的第二项）；裸 `⏎` = 当前选中的那一行。
            // 灰着的行不会被选中（`Delivery::selected` 过滤），Alt ⏎ 也要过能力门
            // （`send_with` → `busy_send_policy` 一处判，发不出去面板就留着）。
            "enter" => {
                let dest = if ks.modifiers.alt {
                    Some(Dest::Steer)
                } else {
                    let options = self.delivery_options();
                    self.delivery.selected(&options).map(|option| option.dest)
                };
                if let Some(dest) = dest {
                    self.delivery_pick(&dest, window, cx);
                }
                true
            }
            // `Tab` / `Del` 两颗本机去向（demo 07 的键帽就这么写的）。
            "tab" => {
                self.delivery_pick(&Dest::Local, window, cx);
                true
            }
            "delete" => {
                self.delivery_pick(&Dest::Keep, window, cx);
                true
            }
            _ => false,
        }
    }

    /// 四个去向这一帧的灰态与右侧那列账。
    ///
    /// 灰态**只来自** `capability.rs::disabled_reason()`（判定只有一处）；
    /// `queue_len = None` = 这一帧没有 `pi.inbox` 文档（部署引擎的 faux 不写它）——
    /// 那时不谎称 `queue #1`，写「排到下一轮」。
    fn delivery_options(&self) -> Vec<crate::delivery::Option_> {
        use crate::capability::Feature;
        let gates = crate::delivery::Gates {
            follow_up: self.disabled_reason(Feature::FollowUp),
            steer: self.disabled_reason(Feature::Steer),
        };
        let queue_len = self
            .live_state
            .inbox_queue()
            .map(|queue| queue.len());
        crate::delivery::options(&gates, queue_len, self.outbox.len())
    }

    /// 本机待发（只画前 [`crate::delivery::View`] 允许的几条；徽章说清「还没被引擎受理」）。
    fn delivery_local_rows(&self) -> Vec<crate::delivery::LocalRow> {
        let online = self.link.is_online();
        self.outbox
            .items()
            .iter()
            .map(|item| {
                let bad = self.outbox.is_bad(&item.id);
                crate::delivery::LocalRow {
                    id: item.id.clone(),
                    chip: crate::delivery::local_chip(bad, online),
                    text: item.text.clone(),
                    meta: format!(
                        "{} · {}",
                        crate::delivery::short_anchor(&item.anchor),
                        crate::delivery::clock(item.created_at)
                    ),
                    bad,
                }
            })
            .collect()
    }

    /// 引擎队列（`pi.inbox` 数组序，只读）。`None` = 没有这份文档，不是「空队列」。
    fn delivery_queue_rows(&self) -> Option<Vec<crate::delivery::QueueRow>> {
        let queue = self.live_state.inbox_queue()?;
        Some(
            queue
                .iter()
                .map(|(item, _)| crate::delivery::QueueRow {
                    mode: item.mode().to_string(),
                    text: crate::delivery::item_text(item),
                    meta: match item.on_abort() {
                        Some("keep") => "keep · 等这一轮结束".to_string(),
                        _ => "下一轮起跑".to_string(),
                    },
                })
                .collect(),
        )
    }

    /// 画面板（只盖聊天区：四栏还在，随时能确认自己在哪个会话 — demo 07 / D4）。
    fn delivery_overlay(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.delivery.is_open() {
            return None;
        }
        let options = self.delivery_options();
        let local = self.delivery_local_rows();
        let queue = self.delivery_queue_rows();
        let body = self.input.read(cx).value().trim().to_string();
        // 锚与被拒那行只在「还选着那条会话」时算数：切走了就不拿旧账吓人。
        let pending = self
            .pending
            .as_ref()
            .filter(|pending| Some(pending.session) == self.selected);
        let anchor = pending.map(|pending| pending.anchor.clone());
        let reject = self.reject.as_ref().filter(|_| pending.is_some());

        let hooks = crate::delivery::Hooks {
            close: Rc::new(
                cx.listener(|this, _: &ClickEvent, window, cx| this.delivery_close(window, cx)),
            ),
            pick: Rc::new(cx.listener(
                |this, dest: &crate::delivery::Dest, window, cx| {
                    this.delivery_pick(dest, window, cx)
                },
            )),
            tab: Rc::new(cx.listener(|this, tab: &crate::delivery::Tab, _, cx| {
                this.delivery.set_tab(*tab);
                cx.notify();
            })),
            retry_reject: Rc::new(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.delivery_retry_reject(window, cx)
            })),
            edit_local: Rc::new(cx.listener(|this, id: &String, _, cx| {
                // 编辑 / 撤回的**实施**在发件箱抽屉里（那儿能看全文、能改长段文字），
                // 面板只把人送过去 —— 不在这里长第二个编辑器。
                this.outbox_begin_edit(id, cx);
                this.outbox_open = true;
                this.delivery.close();
                cx.notify();
            })),
            retract_local: Rc::new(
                cx.listener(|this, id: &String, _, cx| this.outbox_retract(id, cx)),
            ),
        };
        let max_h = (window.viewport_size().height.as_f32() - 140.).max(220.);
        let view = crate::delivery::View {
            body: &body,
            anchor: anchor.as_deref(),
            reject,
            max_h,
            options: &options,
            local: &local,
            queue: queue.as_deref(),
            outbox_len: self.outbox.len(),
            cursor: self.delivery.cursor(),
            tab: self.delivery.tab(),
        };
        Some(crate::delivery::render(view, &hooks))
    }

    /// 选中一个去向（面板里点一行 / `⏎` / `Alt ⏎` / `Tab` / `Del` 都走这里）。
    fn delivery_pick(
        &mut self,
        dest: &crate::delivery::Dest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::delivery::Dest;
        let Some(session) = self.selected else {
            return;
        };
        match dest {
            // 两条引擎去向都走 `send_with`：能力门、策略、锚、乐观气泡、发件箱退路
            // 全在那一处，这里**不另开一条发送路径**。
            Dest::FollowUp | Dest::Steer => {
                let policy = if *dest == Dest::FollowUp {
                    crate::outbox::BusyPolicy::FollowUp
                } else {
                    crate::outbox::BusyPolicy::Steer
                };
                let sent = self.send_with(None, Some(policy), window, cx);
                log::info!("投递面板：{dest:?} → 发出={sent}");
                // 没发出去（能力没声明 / 正文空）：面板**留着**，让人看见理由再挑。
                if sent {
                    self.delivery_close(window, cx);
                }
            }
            Dest::Local => self.delivery_to_outbox(session, window, cx),
            Dest::Keep => {
                log::info!("投递面板：不发，正文留在输入框");
                self.delivery_close(window, cx);
            }
        }
    }

    /// 「等这一轮结束」= **落本机发件箱**（不是引擎 queue）。
    ///
    /// 条目的忙时策略存 `queue`：补发时若引擎又忙，就按普通排队走（不冒充 followUp）。
    /// 补发时机是 `run_settled`（这一轮真的收场了）—— 不靠「发出去的那一下」猜。
    fn delivery_to_outbox(&mut self, session: i64, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let anchor = crate::retry::anchor();
        let n = self.outbox.enqueue(crate::outbox::Item::with_policy(
            session,
            &text,
            anchor.clone(),
            crate::local_store::now_secs(),
            crate::outbox::BusyPolicy::Queue,
            crate::outbox::AbortPolicy::Withdraw,
        ));
        log::info!("投递面板：落本机发件箱（会话 {session}，第 {n} 条，锚 {anchor}）");
        self.outbox_persist("入队");
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.sync_paste_baseline(cx);
        self.draft_note_cleared(cx);
        self.notify(
            format!("已存进发件箱 · 第 {n} 条（这一轮结束后补发）"),
            NoticeKind::Info,
            cx,
        );
        self.delivery_close(window, cx);
    }

    /// `Ctrl ⏎` / 停止旁边那颗「追问」：一句直发 followUp，不弹面板。
    ///
    /// 返回「这一句到底有没有发出去」。能力没声明 → 不发空头支票，把面板打开
    /// （那两行灰着写理由，本机两条照旧能走）。
    fn send_follow_up(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.streaming {
            // 没在生成时按它 = 普通发送（`Ctrl ⏎` 不该比回车更差）。
            return self.send_with(None, None, window, cx);
        }
        if self
            .disabled_reason(crate::capability::Feature::FollowUp)
            .is_some()
        {
            log::info!("追问：followUp 没声明，改开投递面板（给理由，不悄悄换行为）");
            return self.delivery_open(window, cx);
        }
        self.send_with(None, Some(crate::outbox::BusyPolicy::FollowUp), window, cx)
    }

    /// 同锚重试成功之后把输入框里那段**收回**（只在它还是同一段字时）。
    ///
    /// 409 时正文回到输入框（判据 8）；同锚重试发的是 `pending` 里那份，成功了
    /// 输入框里那份就只是副本 —— 留着会让人以为还要再发一次。用户已经改过就一个字都不动。
    fn clear_input_if_matches(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = text.trim();
        if text.is_empty() || self.input.read(cx).value().trim() != text {
            return;
        }
        // 排队等下一帧填回的那份也是这段字就一并撤掉（别让它在下一帧又填回来）。
        if self
            .draft_fill
            .as_deref()
            .is_some_and(|queued| queued.trim() == text)
        {
            self.draft_fill = None;
        }
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.sync_paste_baseline(cx);
        self.draft_note_cleared(cx);
    }

    /// 连 SSE。**选中就一直连着**，断了按退避重连（0.8s→1.6s→3.2s→… 封顶 10s）；
    /// 切会话才换。重连成功靠引擎先推的那帧 snapshot 把正在生成的内容接上。
    ///
    /// ## 三件事在这里分家（Desk#62）
    ///
    /// 1. **连接状态**归 `nous_engine::link`（纯状态机）。这里只负责喂它：
    ///    连上那一刻 `on_connected`、断了 `on_disconnected`、等待期间每 250ms `tick`。
    /// 2. **传输层断开 ≠ 这一轮生成失败**：掉线只走 `live.note_transport`（只记账，
    ///    不出红条、不放错误音）—— `turn_error` 那条红条只留给真的 `task_failed` /
    ///    `submission.unanswered`（`notes/engine.md` §7.4.2）。
    /// 3. **倒计时不靠 render 点火**：走表的就是下面那个等待循环 —— 它只在 `Waiting`
    ///    期间存在，秒数变了才 `cx.notify()`（一秒一次，不是 250ms 一次）。
    fn start_stream(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected else { return };
        let Some(engine) = self.engine.clone() else {
            return;
        };
        if self.stream_for == Some(id) {
            return;
        }
        self.stream_for = Some(id);
        self.live_messages.clear();
        self.live_state = Live::new();
        // 这份 Live 属于哪条会话：之后信封 sessionId 对不上的帧整条丢弃
        // （切会话后旧会话的回包不写进新会话，#80 判据）。
        self.live_state.bind_session(id);
        // 换会话 = 主动换订阅：不把上一条会话的「断了 / 倒计时」带过来。
        // `Offline` 不画状态条（没断过就不说断），新的一圈连上就转 `Online`。
        self.link = Link::Offline;
        self.link_flash = None;
        let live = self.live_state.clone();
        // `#79` → Desk-A11（#90）：看不懂但会改关键状态的帧，冷却窗口跨重连共用一份 ——
        // 每次重连都重置的话，引擎每次都发那种帧就会变成重连风暴。
        // 纯判定结构（冷却 3 秒 + 同一条 seq 只认一次）拎在 `resync.rs` 里钉单元测试。
        let resync_gate: std::sync::Arc<std::sync::Mutex<crate::resync::ResyncGate>> =
            std::sync::Arc::new(std::sync::Mutex::new(crate::resync::ResyncGate::new()));

        // 读流：断了就退避重连，直到这个会话不再被选中。
        cx.spawn(async move |this, cx| {
            // 逻辑时钟：`Link::Online.since` 要一个「连上的时刻」，但不许读墙钟。
            let started = std::time::Instant::now();
            loop {
                let still = this
                    .update(cx, |this, _| this.stream_for == Some(id))
                    .unwrap_or(false);
                if !still {
                    break;
                }
                let Some(h) = crate::TOKIO.get().cloned() else {
                    break;
                };

                // ── ① 连 + ② 读：都在同一个 tokio 任务里 ──
                //
                // 为什么不能拆成「先连、回 UI 记一笔、再回去读」：`events()` 返回的流
                // 借着 `engine`（edition 2024 的 RPIT 把 `&self` 的生命周期一起捕获了），
                // 拖不出那个任务。所以「连上了」这一个信号走一次性 oneshot 回来：
                // 拿到它就回 UI 线程记 `Online`，随后再等这只任务收尾。
                let (up_tx, up_rx) = tokio::sync::oneshot::channel::<Option<Duration>>();
                let task = {
                    let engine = engine.clone();
                    let live = live.clone();
                    let resync_gate = resync_gate.clone();
                    h.spawn(async move {
                        use futures_util::StreamExt as _;
                        let t0 = std::time::Instant::now();
                        let mut stream = match engine.events(id).await {
                            Ok(stream) => {
                                let _ = up_tx.send(Some(t0.elapsed()));
                                stream
                            }
                            Err(e) => {
                                let _ = up_tx.send(None);
                                return Some(ReadOutcome::Transport(e.to_string()));
                            }
                        };
                        // `#79`：看不懂但会改关键状态的帧 → **断开这条流**，让外面那条
                        // 重连循环拿一份新 `snapshot`（替换基线）。不在这里自己重连：
                        // 两条读循环共用一份 `Live` 会把正文灌两遍。
                        //
                        // 冷却 3 秒 + 「同一条 seq 只认一次」（`resync.rs` 的纯状态机）：
                        // 引擎若每次提交都发一条我们不认识的 `run_*`，不冷却就是 10 次/秒
                        // 的重连风暴。
                        loop {
                            // ── 静默上限（`stream_watch`）：等数据 60s / 闲着 15 分钟 ──
                            //
                            // 别指望引擎心跳（它没有：连上只来一帧 `snapshot` 就静了），
                            // 也别指望 reqwest 的 `read_timeout(180s)` —— 2026-12-06
                            // 会话 139294 卡了 16 分钟一次都没点火。断开重连必带一帧
                            // 新 `snapshot`，那才是「这一轮在不在跑 / 回复落库没有」的
                            // 权威答案（快照是替换基线）。
                            // 上限**每一拍重取**，不钉在这一次 `await` 上：钉死会两头坏
                            // （2026-12-06 20:12 假引擎实验 + 真机日志都抓到过）——
                            //   · 这条 `await` 是上一段空闲期挂上去的（900s），这一轮发出去了
                            //     它还挂着 → 真哑了得多等 14 分钟；
                            //   · 反过来 60s 那把刀挂上去之后，这一轮 2 秒就收场了（看门狗 /
                            //     引擎补帧），刀不撤 → 没事也断一次，日志里全是假的「一帧没有」。
                            let mut silence = Duration::ZERO;
                            let item = loop {
                                match tokio::time::timeout(
                                    crate::stream_watch::SILENCE_TICK,
                                    stream.next(),
                                )
                                .await
                                {
                                    Ok(item) => break item,
                                    Err(_) => {
                                        silence += crate::stream_watch::SILENCE_TICK;
                                        // Desk-A5 修复：UI 侧请求的「重连换基线」也在这里
                                        // 取走 —— 等的那一帧可能永远不来（没有 run 快照），
                                        // 只在收到帧之后检查会让请求一直挂着。
                                        if let Some(request) = live.take_resync() {
                                            let seq = request.seq.unwrap_or(-1);
                                            let now = std::time::Instant::now();
                                            let stale = resync_gate
                                                .lock()
                                                .unwrap()
                                                .should_trigger(seq, now);
                                            if !stale {
                                                log::warn!(
                                                    "主动重同步（{} seq={:?}）：断开重连拿新快照",
                                                    request.event,
                                                    request.seq
                                                );
                                                return Some(ReadOutcome::Resync(format!(
                                                    "主动重同步（{}）：主动重连",
                                                    request.event
                                                )));
                                            }
                                        }
                                        let awaiting = live.expecting();
                                        if crate::stream_watch::overdue(silence, awaiting) {
                                            return Some(ReadOutcome::Transport(format!(
                                                "{} 秒一帧没有（{}）：主动断开重连拿新快照",
                                                crate::stream_watch::frame_wait(awaiting)
                                                    .as_secs(),
                                                if awaiting { "这一轮在等数据" } else { "闲着" }
                                            )));
                                        }
                                    }
                                }
                            };
                            let Some(item) = item else { break };
                            match item {
                                // 带信封的帧（`sessionId` + `seq`）。
                                Ok(frame) => {
                                    live.ingest_frame(&frame);
                                    // 取走（不是窥视）：重连之后不该被同一条请求再踢一次。
                                    if let Some(request) = live.take_resync() {
                                        let seq = request.seq.unwrap_or(-1);
                                        let now = std::time::Instant::now();
                                        let stale = resync_gate
                                            .lock()
                                            .unwrap()
                                            .should_trigger(seq, now);
                                        if stale {
                                            log::debug!(
                                                "重同步请求（{} seq={:?}）在冷却窗口内，跳过",
                                                request.event,
                                                request.seq
                                            );
                                        } else {
                                            log::warn!(
                                                "看不懂的帧会改关键状态（{} seq={:?}）：断开重连拿新快照",
                                                request.event,
                                                request.seq
                                            );
                                            return Some(ReadOutcome::Resync(format!(
                                                "需要重同步（{}）：主动重连",
                                                request.event
                                            )));
                                        }
                                    }
                                }
                                // JSON 解析错误（Desk-A11 判据 6）：一帧看不懂 → 断流重连拿
                                // 新 snapshot，**不保留已知不完整的状态**。与传输层分开记：
                                // 传输是网络的事，解析错是协议漂了，两个日志要能分辨。
                                Err(nous_engine::SseError::Parse(msg)) => {
                                    return Some(ReadOutcome::Parse(msg));
                                }
                                // 读超时 / 连接被 reset：传输层。
                                Err(e) => return Some(ReadOutcome::Transport(e.to_string())),
                            }
                        }
                        // 流正常结束（服务端关流 —— 慢消费者 `Lagged` 也走这条：#156
                        // 之后「关流本身就是信号」）。重连拿新 `snapshot`，不猜缺了哪帧。
                        None
                    })
                };

                // 「连上了没有」这一跳：几十毫秒的事，回 UI 线程记状态。
                let opened = up_rx.await.ok().flatten();
                if let Some(rtt) = opened {
                    log::info!("SSE 连上：会话 {id}（握手 {rtt:?}）");
                    // 连的这一小会儿里会话被换掉：这条不归我们管，别写状态。
                    if !this
                        .update(cx, |this, cx| this.link_up(id, Some(rtt), started.elapsed(), cx))
                        .unwrap_or(false)
                    {
                        break;
                    }
                }

                // ── ② 等这只任务收尾（连不上的话它立刻就回来了）──
                match task.await {
                    Ok(None) => log::info!("SSE 结束：会话 {id}（重连拿新 snapshot）"),
                    Ok(Some(outcome)) => {
                        let why = outcome.to_string();
                        if opened.is_some() {
                            log::warn!("SSE 中断：{id}：{why}");
                        } else {
                            log::warn!("SSE 连不上：{id}：{why}");
                        }
                        // 传输层的事，不是这一轮生成失败（不出红条、不放错误音）。
                        live.note_transport(&why);
                        // Desk-A11（#90）判据 4：重同步触发的断流**立即**重连 ——
                        // 引擎是主动关的（看不懂的关键帧），等退避只是白等；
                        // 状态条上的倒计时照样给连接态反馈（`link_down` 下面走）。
                        if outcome.is_resync()
                            && this
                                .update(cx, |this, cx| {
                                    this.retry_link_now(cx);
                                    true
                                })
                                .unwrap_or(false)
                        {
                            log::info!("重同步断流：倒计时掐到 0，下一片就去连");
                        }
                    }
                    Err(e) => {
                        // tokio 那边的任务没跑完（runtime 在退）：同样不算生成失败。
                        log::warn!("SSE 任务挂了：{id}：{e}");
                        live.note_transport(&format!("SSE 任务挂了：{e}"));
                    }
                }
                if !this.update(cx, |this, cx| this.link_down(id, cx)).unwrap_or(false) {
                    break;
                }

                // ── ③ 等退避（到点了 / 被掐到 0 才会回来）──
                if !wait_link(&this, cx, id).await {
                    break;
                }
            }
        })
        .detach();

        // UI 侧 16ms 一帧：把状态机归好账的变化写进界面（#80）。
        let live = self.live_state.clone();
        cx.spawn(async move |this, cx| {
            // 看门狗**只剩一条**：快照明说「此刻没有 run、没有正在生成的消息」时，
            // 8 秒还没动静就判「这一轮没起来」。
            //
            // 「在线 30 秒无正文就失败」的通用判定**已删**（#80 判据 9）：sleeping /
            // waiting / park / 长 afterRun 都不是文本超时 —— 那些局面里 run 在场，
            // 状态机的 `idle_snapshot` 是 false，看门狗根本不点火。真正的传输健康
            // 归 `nous_engine::link`（状态条上的倒计时）。
            let mut last_change = std::time::Instant::now();
            // 收到过「此刻没在生成」的快照。上游报错时失败事件可能早于我们订阅，
            // 之后这条流只剩一个空 snapshot —— 不设上限就会永远停在「停止」。
            let mut idle_snapshot = false;
            // 这轮**有没有见过 run**：秒回场景订阅时 run 已收场，从没见过；
            // 见过 run 之后又变 idle 才是真·卡死，那时该报错而不是静默重拉。
            let mut ever_saw_run = false;
            // Desk-A11（#90）判据：60 秒工具持续输出下记录帧数 / 内存（可解释的测量）。
            let mut last_perf_log = std::time::Instant::now();
            // 上一拍 `streaming` 是什么。**换轮检测**用（坑 244）：一轮刚开始的那一刻
            // `last_change` / `idle_snapshot` 都还是上一段空闲期的残值 —— 不重置的话，
            // 「上一段静默已经超过阈值」会让看门狗在发出那一刻的下一拍就判收场。
            let mut was_streaming = false;
            // 「快照/事件说空闲」从哪一刻开始算。秒回收场要一个**短缓冲**：
            // onYield 的续跑是「message_end 之后再 message_start」，判早了会把下一段
            // 掐死（判据：第一段不被清）。1 秒内没有新帧才认这是真收场。
            let mut idle_since: Option<std::time::Instant> = None;
            loop {
                Timer::after(Duration::from_millis(16)).await;
                // 这一轮在不在等数据：唯一口径是 UI 的 `streaming`（发送置真、
                // 结算置假），每 16ms 抄给读流任务一次 —— `stream_watch` 的上限靠
                // 这一行才有输入。两件事一起读，不住这个循环里再 update 一次。
                let Some(streaming) = this
                    .update(cx, |this, _| {
                        (this.stream_for == Some(id)).then_some(this.streaming)
                    })
                    .unwrap_or(None)
                else {
                    break;
                };
                // 新一轮开张：静默计时与「快照说空闲」**从这一该重新算**。
                // 这两个变量都是上一轮/上一段空闲期的残值（`reset_round` 清了状态机里的
                // `idle_snapshot`，但循环里这份局部副本没人清）—— 不清就抢跑：真机
                // 抓到过静默 13.9s 的旧残值让看门狗在发送**9ms 后**就判「本轮已收场」（坑 244）。
                if streaming && !was_streaming {
                    last_change = std::time::Instant::now();
                    idle_snapshot = false;
                    idle_since = None;
                }
                was_streaming = streaming;
                live.set_expecting(streaming);
                // 每 60 秒一行性能账：帧数 / 去重命中 / 工具卡内存。静止时也打 ——
                // 「一帧都没有」本身就是证据（没流量 vs 有流量要能分辨）。
                if last_perf_log.elapsed() >= Duration::from_secs(60) {
                    let stats = live.stats();
                    // 帧类型直方图（Diagnostic，取走后清空）：「吃了 20 帧」分不清
                    // 「引擎没发正文帧」与「发了但被 reducer 丢掉」，两者修法不同（坑 242）。
                    let types = live.take_frame_types();
                    let histogram = if types.is_empty() {
                        "无".to_string()
                    } else {
                        types
                            .iter()
                            .take(6)
                            .map(|(name, n)| format!("{name}:{n}"))
                            .collect::<Vec<_>>()
                            .join(" ")
                    };
                    let dropped = format!(
                        "会话身份 {} / 旧轮 {}",
                        stats.session_dropped, stats.round_dropped
                    );
                    log::info!(
                        "PERF SSE 会话 {id} · 60s 帧 {}（去重 {}）· 快照 {} · 类型 {histogram} · 丢弃 {dropped} · 工具卡 {} 张 / {} 字节（截断 {}）· 嵌套 {} 个 / {} 字节",
                        stats.frames,
                        stats.dupes_dropped,
                        stats.snapshots,
                        stats.tool_runs,
                        stats.tool_bytes,
                        stats.truncated,
                        stats.nested_runs,
                        stats.nested_bytes
                    );
                    last_perf_log = std::time::Instant::now();
                }
                let drained = live.drain();
                let mut reload = false;
                let cont = this
                    .update(cx, |this, cx| {
                        // 换过会话的旧循环：立刻退场，别去改新会话的状态。
                        if !this.live_state.same_round(&live) {
                            log::info!("旧的合帧循环退场");
                            return false;
                        }
                        let Some(drained) = drained else {
                            // 没有新事件：「这一轮没起来」是唯一还剩的看门狗。
                            // 流断着的时候不判：没输出是因为连接没了，不是模型卡住
                            // （Desk#62：那种时候该出现的是状态条上的倒计时）。
                            // 看门狗：没动静 + 快照明说没有 run。
                            // 秒回场景（从没见过 run = 订阅时已答完）：按「本轮已收场」重拉历史，
                            // 引擎若已落库回复，历史版会把它画出来；没有回复历史也是干净的。
                            // 真·卡死（见过 run 之后又没了）：保持报错 + 红条。
                            // 阈值：秒回只需短短确认（2s），真卡死给模型充分时间（8s）。
                            // 还有一条同样算「不能说已收场」：**我们自己的提交回执还没回来**
                            // （`retry.in_flight`）—— 引擎已经把回答染完了、只差一张回执
                            // （2026-12-06 真机：回执晚几秒，看门狗把刚画好的回答整段清掉）
                            // 秒回收场（1 秒）先于看门狗（2 秒 / 8 秒）：两条都是兜底，
                            // 但「这一轮在等 + 已 idle + 有回复」这条判据更具体。
                            // 引擎自己在 `/v1/sessions` 里说这条会话还在跑：两秒没帧
                            // 只是模型在想 / 工具还没回，**不是收场证据**。静默计时
                            // 清零等下一拍（引擎那边真结束了，`busy` 3 秒内就没了）。
                            // 这就是 2026-12-07 两次「Ctrl K 没反应」的兜底判据。
                            if this.link.is_online() && this.engine_busy(Some(id)) {
                                last_change = std::time::Instant::now();
                                return true;
                            }
                            if this.settle_quiet(idle_since, ever_saw_run, idle_snapshot, cx) {
                                reload = true;
                                return true;
                            }
                            let in_flight = this.retry.in_flight();
                            let watchdog_after =
                                crate::stream_watch::settle_after(ever_saw_run, in_flight);
                            // 「静了多久」按**最后一帧到手**算，不按「上一次 drain 交付」算：
                            // 帧一直在来而状态没变的那些拍（用户消息的 `message_start`、
                            // 重复帧、无害的未知帧）不是静默（`坑.md` 247）。
                            let quiet_for = live.silence().unwrap_or_else(|| last_change.elapsed());
                            if this.streaming && this.link.is_online() && idle_snapshot
                                && quiet_for > watchdog_after
                            {
                                this.live_messages.clear();
                                this.streaming = false;
                                this.optimistic.clear();
                                this.live_tools.clear();
                                this.sync_nav_floor();
                                if !ever_saw_run {
                                    this.flush_outbox(cx);
                                    reload = true;
                                    log::info!(
                                        "看门狗：从没见过 run（秒回场景），按「本轮已收场」重拉历史（静默 {:.1}s · 回执在路上={in_flight}）",
                                        quiet_for.as_secs_f64()
                                    );
                                } else if !this.user_stopped {
                                    log::warn!("这一轮没有跑起来（引擎那边没有正在生成的消息）");
                                    crate::sound::chime(
                                        this.sound,
                                        crate::sound::Cue::Error,
                                        !this.focused,
                                    );
                                    this.turn_error = Some(TurnError::Message("这一轮没有跑起来，可以重试".to_string()));
                                }
                            }
                            return true;
                        };
                        last_change = std::time::Instant::now();
                        idle_snapshot = drained.state.idle_snapshot;
                        if idle_snapshot {
                            idle_since.get_or_insert_with(std::time::Instant::now);
                        } else {
                            idle_since = None;
                        }
                        if drained.state.run.is_some() {
                            ever_saw_run = true;
                        }
                        // Desk-A7（#86）：压缩观察面（进行中 / 失败 / 边界）整份跟着
                        // 快照走 —— 这里只抄，不判（三触发器与失败保留归状态机）。
                        let compaction_now = drained.state.compaction().clone();
                        if compaction_now != this.compaction {
                            this.compaction = compaction_now;
                        }
                        // Desk-A3（#82）：审批中心能不能答跟着能力表走 —— 判定只在
                        // `capability.rs`（`SignalPolicy::from_caps` 调 `agent_gate`），
                        // 这里只把策略交给 `Live`，不另判一次。
                        live.set_signal_policy(crate::approval::SignalPolicy::from_caps(
                            this.caps.as_ref(),
                        ));
                        // Desk-A3（#82）：待批 / 只读 / 已结算 / fail-closed 拒绝。
                        // 外观（卡片 / 面板）等 demo 定案；这一帧先把「有没有、几条、
                        // 为什么不能答」记账 —— 判据 10 的通知去重也在 `ApprovalCenter`
                        // 里，重复快照不会重复弹。
                        if let Some(approvals) = &drained.approvals {
                            let answerable = approvals.answerable();
                            let open = approvals
                                .pending
                                .iter()
                                .filter(|item| item.phase.is_open())
                                .count();
                            if open > 0 || !approvals.refusals.is_empty() {
                                log::info!(
                                    "审批中心：在场 {} 条（可答 {}，只读 / 已到 {}），结算 {} 条，fail-closed 拒绝 {} 条",
                                    open,
                                    answerable,
                                    open.saturating_sub(answerable),
                                    approvals.settled.len(),
                                    approvals.refusals.len()
                                );
                            }
                            for announcement in &approvals.announcements {
                                log::info!(
                                    "审批中心通知（{:?}）：{:?} / {}（{}）",
                                    announcement.kind,
                                    announcement.identity.task_id,
                                    announcement
                                        .tool_name
                                        .as_deref()
                                        .unwrap_or("未知工具"),
                                    announcement.detail.as_deref().unwrap_or("")
                                );
                            }
                            for refusal in &approvals.refusals {
                                log::warn!(
                                    "审批扩展不可用（fail-closed，工具 task={:?} {}）：{}",
                                    refusal.task_id,
                                    refusal.tool_name,
                                    refusal.message
                                );
                            }
                        }
                        // Desk-A10（#89）判据 6：只有**本来就在底部**才跟随新内容。
                        // 用户翻着旧账时，`entry_appended` / 重连快照 / 压缩边界
                        // 都不许把他甩到底部（未读也不因此变化 —— 水位归引擎）。
                        let follow = crate::history::follow_bottom(
                            this.scroll.offset().y.as_f32(),
                            this.scroll.max_offset().y.as_f32(),
                            this.scroll.bounds().size.height.as_f32(),
                        );
                        // 判据 1：增量 / 重连快照带来的条目按 durable id 并进历史
                        // （`entry_appended` 不再等下一次整份重拉）。
                        if let Some(history) = &drained.history {
                            // 快照 / entry_appended 的原始 record 带 `model[].timestamp`：
                            // 目录的时间源就补在这里（缺的不编，归「更早」）。
                            for entry in history {
                                if let Some(at) = crate::history::entry_time(entry)
                                    && let Some(id) = crate::history::key(entry)
                                {
                                    this.nav.times.entry(id).or_insert(at);
                                }
                            }
                            // Desk-A7（#86）：历史页里见到 `pi.compaction` 摘要 = 见过摘要，
                            // 失败该清（补快照窗口没覆盖到的那一刀；只增不减）。
                            for entry in history.iter().filter(|e| e.kind == "pi.compaction") {
                                if let Some(summary) = entry.id.as_i64() {
                                    this.live_state.observe_compaction_summary(summary);
                                }
                            }
                            // Desk#100：快照 / 别的客户端的写入也可能**前插**旧账
                            // （重连基线比手上这份长）。前插只干两件事：把视口钉在
                            // 原来那条 entry 上（`paging::Anchor`）、把窗口向上扩到
                            // 第 0 条让旧账能往上读；追加（最常见）一律走原路，
                            // 不给每帧加活。
                            let prepends = this.entries.first().is_some_and(|first| {
                                history
                                    .iter()
                                    .any(|entry| crate::history::entry_order(entry, first).is_lt())
                            });
                            let current = prepends.then(|| this.current_round_id()).flatten();
                            let anchor = if prepends && !follow {
                                this.capture_anchor()
                            } else {
                                None
                            };
                            let report = crate::history::merge(&mut this.entries, history);
                            this.sync_nav_floor();
                            if prepends {
                                // #100 修订：前插 → 窗口向上扩到第 0 条（旧账能往上读），
                                // 不再把 `main_from` 跟着前插往后挪。
                                this.nav.main_from = crate::paging::main_from_after_prepend(
                                    this.nav.main_from,
                                    report.added,
                                );
                                if let Some(id) = current.as_deref() {
                                    this.rebind_nav_current(id);
                                }
                                if let Some(anchor) = anchor {
                                    this.arm_anchor(anchor);
                                }
                            }
                        }
                        // ── 秒回收场（#80 补丁）──
                        //
                        // **每一拍都要判**（`坑.md` 248）：它的输入是「静默满 1 秒」这个
                        // 时间条件，只在「有新帧」这条分支里判的话，下一帧不来就永远轮不到
                        // 它 —— 真机就是看门狗（2 秒）以 1 秒之差先开了火。
                        if !this.engine_busy(Some(id))
                            && this.settle_quiet(idle_since, ever_saw_run, idle_snapshot, cx)
                        {
                            reload = true;
                        }
                        // Desk-A5（#84）：durable 证据四件（run 在不在场 / 这一轮见过
                        // run 没有 / 基线是不是发送之后读的 / 任务有没有 abortRequested）
                        // —— 停止状态机唯一的终态来源。**没见过 run 的旧基线不许写
                        // 「已停止」**（订阅快照早于发送，老引擎轮内又不补快照）。
                        let evidence = drained.state.stop_evidence(this.round_baseline_snapshots);
                        this.run_live = evidence.run_live;
                        this.stop.observe_evidence(evidence);
                        // Desk-A5 修复（老引擎）：轮内不发快照时，手里那份基线是发送
                        // **之前**读的（没有 run）。第一次收到助手侧内容 = run 一定已经在
                        // 跑（正文 / 工具不可能先于 run），这时主动断流重连一次，把带 run
                        // 的基线换回来。新引擎会自己补「run 开轮」快照，`run_seen` 已真，
                        // 不会走到这里。
                        if this.baseline_wanted {
                            if evidence.run_seen {
                                this.baseline_wanted = false;
                            } else if !drained.state.messages.is_empty() || drained.tools.is_some() {
                                this.baseline_wanted = false;
                                live.request_resync("round-start-baseline");
                                log::info!(
                                    "本轮还没有带 run 的基线（老引擎轮内不补快照）：主动重连换一份"
                                );
                            }
                        }
                        // 半截正文多少字：run 收场后 `live_messages` 会被历史替换，
                        // 这里留一份给「半截 N 字已留」（停止不是清空聊天）。
                        let chars: usize = this
                            .live_messages
                            .iter()
                            .map(|message| message.text().chars().count())
                            .sum();
                        if chars > 0 {
                            this.stop_partial = chars;
                        }
                        // 范围只从快照派生（引擎回答）；已停止时保留最后一份 ——
                        // 那一屏还要显示「run 70 离场」与排队的两条结算结果。
                        if !matches!(this.stop, crate::stop_state::StopState::Stopped) {
                            this.stop_scope =
                                crate::stop_state::Scope::from_state(&drained.state);
                        }
                        // 请求中 / 收尾中要一秒一刷「收尾 0:12」；别的状态不点火。
                        // 收尾可能不是本机按的（另一个客户端 / 重连恢复）：起点没记下就以
                        // 「第一次看见收尾」为零点，不然计时会永远停在 0:00。
                        if this.stop.locks_input() {
                            this.stop_began.get_or_insert_with(std::time::Instant::now);
                            this.start_stop_clock(cx);
                        } else {
                            this.stop_began = None;
                        }
                        // ── 前台失败 → 红条（#80：归因到这一轮的才走这条通道）──
                        if let Some(why) = drained.notices.foreground_error.clone() {
                            this.live_messages.clear();
                            this.streaming = false;
                            if this.user_stopped {
                                // 用户按了停止：流被掐断是**预期**，别弹红条。
                                log::info!("停止后流断开，按预期忽略：{why}");
                            } else {
                                log::warn!("生成失败：{why}");
                                crate::sound::chime(
                                    this.sound,
                                    crate::sound::Cue::Error,
                                    !this.focused,
                                );
                                this.turn_error = Some(TurnError::Message(why));
                            }
                            cx.notify();
                            return true;
                        }
                        // ── 后台任务失败：只记账，不动前台 ──
                        // afterRun / compaction / 后台工具的失败不许把已答的
                        // submission retroactively 改成失败（#80 判据 5/6）。
                        for (task_id, why) in &drained.notices.background_failures {
                            log::warn!("后台任务失败（taskId={task_id}，不动前台）：{why}");
                            // Desk-A10（#89）判据 9：后台任务（afterRun / compaction /
                            // 后台工具）失败**另发桌面通知**，不冒充前台红条、不响
                            // 完成音。同一条失败由状态机只记一次（重放不再响）。
                            let name = this
                                .sessions
                                .iter()
                                .find(|s| s.id == id)
                                .map(|s| s.name.clone())
                                .unwrap_or_else(|| format!("会话 {id}"));
                            crate::notifier::deliver(Some(
                                crate::notifier::background_failure_notice(
                                    &name, *task_id, why,
                                ),
                            ));
                        }
                        // Desk-A10（#89）判据 9：审批 / 等待键**新到达**才通知一次
                        // （状态机在快照对比里记；重复快照不再进这张单）。
                        for approval in &drained.notices.approvals {
                            if this.focused {
                                continue;
                            }
                            let name = this
                                .sessions
                                .iter()
                                .find(|s| s.id == id)
                                .map(|s| s.name.clone())
                                .unwrap_or_else(|| format!("会话 {id}"));
                            crate::notifier::deliver(Some(crate::notifier::approval_notice(
                                &name,
                                &approval.signal,
                                &approval.key,
                            )));
                        }
                        // Desk-A5（#84）：被 abort 撤回的排队输入（`onAbort: withdraw`）
                        // —— 撤掉对应的乐观气泡；`keep` 的项不在这张单里，留在队列里
                        // 下一轮被答（历史整份替换，不重复气泡）。
                        for submission_id in &drained.notices.submission_withdrawn {
                            if let Some(text) = this.optimistic.remove(submission_id) {
                                this.drop_optimistic(&text);
                            }
                        }
                        // ── 消息正文（onYield 的多段各一条气泡）──
                        this.live_messages = drained.state.messages.clone();
                        // 工具卡片：这一轮调过哪些工具（Desk-A2 时间线，按 callId 幂等归账）。
                        // `None` = 工具没变：不重画卡片（判据 10：不每 16ms 全量复制）。
                        if let Some(tools) = drained.tools {
                            this.live_tools = tools;
                        }
                        // SSE 首帧带来的时间戳：按天分组目录靠它，不自己编日期。
                        if let Some(times) = drained.times {
                            this.nav.times = times;
                        }
                        if follow {
                            this.scroll.scroll_to_bottom();
                        }
                        // ── 本轮收场：交出去，历史以引擎为准重拉一遍 ──
                        // 完成音的判据是「答过了」+ run 收场，不是每条 message_end
                        // （#80 判据 10：一条 message_end ≠ 整轮完成）。
                        if drained.notices.run_settled {
                            this.streaming = false;
                            this.run_live = false;
                            this.baseline_wanted = false;
                            // 用户按过停止并拿到 durable 终态（Stopped）：**保留这一态**，
                            // 让「已停止 / 半截已留 / 回执只代表送达」那一行留在屏上，
                            // 直到下一句发送（`send` 自己会把状态机重置）。
                            if !matches!(this.stop, crate::stop_state::StopState::Stopped) {
                                this.stop = crate::stop_state::StopState::default();
                                this.stop_began = None;
                            }
                            // 历史整份重画，乐观气泡账清空（keep 项下一轮由历史接管）。
                            this.optimistic.clear();
                            // 转成历史之前，**工具卡不收**：11a 摘要卡是这一轮的收成，
                            // 回复定稿后继续留在提问下面（下一句发送 / 换会话才收，
                            // 见 `nav_rows` 的插入位置）。结果 entry 的正文由卡接管
                            // （`timeline_owns`），不会画两遍。
                            this.live_messages.clear();
                            this.sync_nav_floor();
                            // Desk-A4（demo 07「等这一轮结束 · 本机待发」）：这一轮真的收场了，
                            // 才轮到发件箱里那几条 —— 它们本来就是「排在本轮之后」而落的本机。
                            // 在线才发（`outbox::next_step` 判），离线就在队列里等连接跃迁。
                            this.flush_outbox(cx);
                            if drained.notices.answered && !this.user_stopped {
                                // **只在窗口不在前台时响**：正看着它跑完，视觉反馈已经够了；
                                // 而"发出去、切去干活、回来看见跑完了"正是这一声的全部意义。
                                crate::sound::chime(
                                    this.sound,
                                    crate::sound::Cue::Done,
                                    !this.focused,
                                );
                            }
                            reload = true;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !cont {
                    break;
                }
                if reload {
                    let _ = this.update(cx, |this, cx| {
                        this.select_session(id, true, cx);
                    });
                }
            }
        })
        .detach();
    }

    /// 「停止」：`POST /v1/sessions/:id/abort` —— **停止是请求**，收据与状态以引擎
    /// 事件为准（Desk-A5 / #84）。
    ///
    /// 旧版在请求**前**就置 `streaming=false`、放停止音，失败只写日志，随后立刻
    /// 重拉历史。durable abort 落地后这些全不成立：
    /// - 回执（200 / 409）**不是终态证据** —— 慢 afterTool / afterRun 会延长真实
    ///   停止时间，只有 run / task 的 durable 终态（快照 `live.run` 缺席）才写
    ///   「已停止」；
    /// - 半截正文与工具输出**保留**：停止不是清空聊天，收场交给 run_settled
    ///   那条通道（历史以引擎为准重拉）；
    /// - 失败**真实可见且可重试**（红条 `TurnError::Stop`，重试 = 原样再发一次
    ///   abort，引擎幂等顶住重复），不许只写日志。
    fn stop_generation(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected else { return };
        let Some(engine) = self.engine.clone() else {
            return;
        };
        // 停止的可见性 = run 在场（afterRun 期间 run 还在、输入区可发，停止按钮
        // 照样该在 —— 判据 10）。`streaming` 不含 afterRun，不能只认它。
        if !self.busy() {
            return;
        }
        // 重复点击不重复发请求（请求中 / 收尾中 / 已停止都是噪音）；失败期间
        // 再点 = 重试（同一个停止过程）。
        if !self.stop.begin() {
            return;
        }
        // 这一次停止什么时候开始的（收尾计时从点下那一刻算，不回执时刻）。
        self.stop_began = Some(std::time::Instant::now());
        self.stop_attempt += 1;
        // 基线里还没有这一轮的 run（老引擎轮内不补快照）：先要一份新基线 ——
        // `abortRequested` 的收尾证据与「run 离场」的终态都在快照里，没有它状态机
        // 只能停在收尾中等一帧永远不会来的快照。读流任务在下一个 tick 拿它重连。
        if self.stop_scope.run_id.is_none() {
            self.live_state.request_resync("stop-baseline");
            log::info!("停止时还没有带 run 的基线：主动重连换一份");
        }
        // 重试 = 同一个停止过程的又一把：旧的红条（Stop）由这一把接管，
        // 卡片跟着相位走（Failed → Requesting 时自己消失），不是「网络异常请稍后再试」。
        if matches!(self.turn_error, Some(TurnError::Stop(_))) {
            self.turn_error = None;
        }
        self.start_stop_clock(cx);
        // 半截正文与工具卡**不清**：停止不是清空聊天，收场等 durable 终态。
        // 输入区锁着（`stop.locks_input`）—— 停止没完成不许发下一条。
        self.streaming = true;
        self.user_stopped = true;
        // 正在退避的那一轮就此作废：退避任务拿旧 token 回来会自己退场，
        // 不会再补一条红条（用户是主动停的，不是失败）。
        self.retry.idle();
        crate::sound::chime(self.sound, crate::sound::Cue::Stop, true);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else {
                return;
            };
            let spawned = handle.spawn(async move { engine.abort(id).await }).await;
            let _ = this.update(cx, |this, cx| {
                // 回执分类（200 = 送达 / 409 = 没活可停 / 其余 = 真失败）——
                // `on_receipt` 只对「请求中」生效：换会话 / 又发了一条之后回来的
                // 迟到回执一个字都不改（状态机已不在 Requesting）。
                // `handle.spawn` 的外层是 tokio 任务本身（Err = 任务没跑完），
                // 内层才是 HTTP 结果 —— 两层都翻成 Receipt。
                let receipt = match &spawned {
                    Ok(Ok(_)) => crate::stop_state::Receipt::Ok,
                    Ok(Err(e)) => crate::stop_state::classify_err(e),
                    Err(e) => crate::stop_state::Receipt::Failed(e.to_string()),
                };
                if this.selected == Some(id) {
                    this.stop.on_receipt(receipt.clone());
                    if let crate::stop_state::Receipt::Failed(message) = receipt {
                        // 判据 7：真实可见 + 可重试（红条重试 = 原样再发 abort）。
                        log::warn!("停止失败（红条 + 可重试）：{message}");
                        this.turn_error = Some(TurnError::Stop(message));
                    } else {
                        log::info!("停止请求送达（等 durable 终态）：{receipt:?}");
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 把停止相关的界面状态全部归零（换会话 / 新一轮 send）。
    ///
    /// 状态机是唯一的「事实」，这里只是与它同帧的那几份渲染快照（范围 / 计时 /
    /// 半截字数 / 台账开关）—— 重启后它们和 `stop` 一起从头来，引擎盘上的证据
    /// 会经下一份快照把同一个停止过程恢复回来。
    fn reset_stop_ui(&mut self) {
        self.stop = crate::stop_state::StopState::default();
        self.stop_scope = crate::stop_state::Scope::default();
        self.stop_began = None;
        self.stop_attempt = 0;
        self.stop_partial = 0;
        self.stop_scope_open = false;
        self.ledger_open = false;
        // 基线口径跟着「换会话 / 新轮」一起归零：`send_with` 会在 start_stream 之后
        // 记下本轮的读数（换会话时新 Live 的计数就是 0）。
        self.baseline_wanted = false;
        self.round_baseline_snapshots = 0;
    }

    /// 收尾计时的 1 秒循环。只在请求中 / 收尾中活着 —— 别的状态不点火，
    /// 也不每 16ms 重画（`收尾 0:12` 一秒变一次，刷新也一秒一次）。
    fn start_stop_clock(&mut self, cx: &mut Context<Self>) {
        if self.stop_ticking {
            return;
        }
        self.stop_ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                Timer::after(Duration::from_secs(1)).await;
                let keep = this
                    .update(cx, |this, cx| {
                        let ticking = this.stop.locks_input();
                        if ticking {
                            cx.notify();
                        }
                        ticking
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
            let _ = this.update(cx, |this, _| this.stop_ticking = false);
        })
        .detach();
    }

    /// 失败卡上的「让它跑完」：放弃停止，run 继续跑（demo 方案 11 代定 ①）。
    ///
    /// **不是**把这次失败抹掉：状态机进 [`crate::stop_state::StopState::Continuing`]，
    /// 键回到「■ 停止」（还想停就再点一次）；红条（Stop）撤掉，`user_stopped` 归 false
    /// —— 之后这一轮真出错，该出的红条照出（放弃的是停止，不是错误可见性）。
    fn give_up_stop(&mut self, cx: &mut Context<Self>) {
        if !self.stop.give_up() {
            return;
        }
        if matches!(self.turn_error, Some(TurnError::Stop(_))) {
            self.turn_error = None;
        }
        self.user_stopped = false;
        self.stop_began = None;
        self.stop_scope_open = false;
        log::info!("放弃停止（continuing）：run 继续跑，半截正文继续写");
        cx.notify();
    }

    /// 摘要行开合（demo：点这一行展开三段归属；点栏外 / Esc 收起）。
    fn stop_scope_toggle(&mut self, cx: &mut Context<Self>) {
        self.stop_scope_open = !self.stop_scope_open;
        cx.notify();
    }

    /// 运行台账（⌘.）开合。只盖聊天区，输入区还能用。
    fn toggle_ledger(&mut self, cx: &mut Context<Self>) {
        self.ledger_open = !self.ledger_open;
        cx.notify();
    }

    fn close_ledger(&mut self, cx: &mut Context<Self>) -> bool {
        let was = self.ledger_open;
        self.ledger_open = false;
        if was {
            cx.notify();
        }
        was
    }

    /// 键下那行小字（demo 的五态提示）。纯派生，渲染层不再 match 第二遍。
    fn stop_hint(&self) -> (crate::stop_state::Tone, String) {
        use crate::stop_state::{StopState, Tone};
        // 色调照 demo 方案 11：收尾 / 继续跑是 warn，其余是中性灰
        // （危险色只给键与失败卡，不在一样小字里重复喊）。
        match self.stop {
            StopState::Idle => (
                Tone::Gray,
                "回执 ≠ 终态 · 终态看 live.run 离场".to_string(),
            ),
            StopState::Requesting => (
                Tone::Gray,
                format!(
                    "POST /v1/sessions/{}/abort 在飞 · 重复点击不产生第二个请求",
                    self.selected.unwrap_or(0)
                ),
            ),
            StopState::Settling => (
                Tone::Warn,
                "已发 · 等 durable 终态；半截正文不会被清掉".to_string(),
            ),
            StopState::Stopped => (
                Tone::Gray,
                format!(
                    "已停止（durable）· 半截 {} 字已留 · 可以发下一句",
                    self.stop_partial
                ),
            ),
            StopState::Failed => (
                Tone::Gray,
                "停止没送达 · 键已变成重试（或让它跑完）".to_string(),
            ),
            StopState::Continuing => (
                Tone::Warn,
                "已放弃停止 · run 继续跑；半截正文继续写".to_string(),
            ),
        }
    }

    /// 「重试」：把上一条**原样**再发一遍 —— 同一个 `requestId`（重放不落第二条）、
    /// 也不再插一条本地气泡（以前走 `send()`，聊天里会出现两条同样的用户消息）。
    ///
    /// 锚从 `pending` 取：它就是这一条消息发出去时生成的那一个。
    /// 没有记录（比如重启后从历史里翻到的这一轮）只能新造一个，但同样不插气泡。
    fn retry_last(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected else {
            self.turn_error = None;
            cx.notify();
            return;
        };
        // 这一轮有发件记录就复用它（锚 + 正文），否则退回「历史里最后一条 pi.user」，
        // 那种情况只能新造锚 —— 但两种都**不插气泡**、不往输入框里塞回去。
        if self.pending.as_ref().is_none_or(|p| p.session != id) {
            let text = self
                .entries
                .iter()
                .rev()
                .find(|e| e.kind == "pi.user")
                .and_then(|e| e.text.clone())
                .filter(|t| !t.trim().is_empty());
            let Some(text) = text else {
                self.turn_error = None;
                cx.notify();
                return;
            };
            log::info!("没有发件记录，重试只好新造一个锚");
            self.pending = Some(Pending {
                session: id,
                text,
                anchor: crate::retry::anchor(),
            });
        }
        let anchor = self.pending.as_ref().map(|p| p.anchor.clone());
        // **发出去了才收红条**：`send_with` 可能被「正在生成」拦下，先清掉会让用户
        // 以为重试成功了（真踩过）。
        let text = self.pending.as_ref().map(|p| p.text.clone());
        if self.send_with(anchor, None, window, cx) {
            self.turn_error = None;
            self.reject = None;
            // Desk-A4（判据 8）：409 之后正文曾回到输入框；用同一锚重试成功要把
            // 那段**收掉** —— 否则输入框里留着一份「看起来还要再发一次」的正文，
            // 下次回车就落第二条（同锚重放不会多一条，但会白跑一次 HTTP）。
            if let Some(text) = text {
                self.clear_input_if_matches(&text, window, cx);
            }
        } else {
            log::warn!("重试没发出去（可能还在生成中）");
        }
        cx.notify();
    }

    // ── 归档 / 撕原件 / 轻提示（票 #6）──────────────────────

    /// 弹一条轻提示：做成的事绿、失败红，4 秒后自己收。
    ///
    /// 只在这里点火，**不在 `render` 里点火** —— 否则就是「重画 → 再点火」的死循环。
    pub(crate) fn notify(
        &mut self,
        text: impl Into<String>,
        kind: NoticeKind,
        cx: &mut Context<Self>,
    ) {
        let token = self.notice.show(text, kind);
        cx.notify();
        cx.spawn(async move |this, cx| {
            Timer::after(Duration::from_secs(4)).await;
            let _ = this.update(cx, |this, cx| {
                // 期间又弹了一条：代号对不上，让它自己等。
                if this.notice.expire(token) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 引擎报错的提示：`message` 原文逐字，不加前缀、不翻译、不截断。
    pub(crate) fn notify_error(&mut self, err: &EngineError, cx: &mut Context<Self>) {
        self.notify(error_notice(err), NoticeKind::Error, cx);
    }

    /// 一段引擎调用的骨架：起任务 → 等 → 三种结局分开。
    ///
    /// 归档 / 撕原件 / 打捞 / 拉归档库四处原先各抄一遍同样的
    /// `Ok(Ok(_)) / Ok(Err(e)) / Err(e)` + `log::warn!` + `update`，
    /// 改一处忘三处（评审 J4）。这里只统一「怎么等、怎么区分两类失败、失败一定留日志」；
    /// 成功之后刷什么、失败画到哪（轻提示 / 归档库页头红字），由调用方注入 ——
    /// 四处在这些地方本来就不一样，别为了少写一行把它们抹平。
    ///
    /// `failed` / `task_failed` 是两句日志的固定部分（各站点主语不同，原样保留）。
    fn run_engine<T, Fut, OnOk, OnErr>(
        &mut self,
        cx: &mut Context<Self>,
        failed: &str,
        task_failed: &str,
        work: Fut,
        on_ok: OnOk,
        on_err: OnErr,
    ) where
        T: Send + 'static,
        Fut: std::future::Future<Output = std::result::Result<T, EngineError>> + Send + 'static,
        OnOk: FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        OnErr: FnOnce(&mut Self, EngineFailure, &mut Context<Self>) + 'static,
    {
        let Some(handle) = crate::TOKIO.get().cloned() else {
            return;
        };
        let failed = failed.to_owned();
        let task_failed = task_failed.to_owned();
        cx.spawn(async move |this, cx| {
            let got = handle.spawn(work).await;
            let _ = this.update(cx, |this, cx| {
                match got {
                    Ok(Ok(value)) => on_ok(this, value, cx),
                    Ok(Err(e)) => {
                        log::warn!("{failed}：{e}");
                        on_err(this, EngineFailure::Engine(e), cx);
                    }
                    Err(e) => {
                        log::warn!("{task_failed}：{e}");
                        on_err(this, EngineFailure::Task(e.to_string()), cx);
                    }
                }
                // 成功要重画（刷新过的列表），失败也要（红字 / 页头错误）。
                cx.notify();
            });
        })
        .detach();
    }

    /// 走轻提示的失败出口（归档 / 撕原件 / 打捞共用）。
    fn notify_engine_failure(&mut self, failure: EngineFailure, cx: &mut Context<Self>) {
        match failure {
            EngineFailure::Engine(e) => self.notify_error(&e, cx),
            EngineFailure::Task(e) => {
                self.notify(format!("任务挂了：{e}"), NoticeKind::Error, cx)
            }
        }
    }

    /// 灰路径理由的唯一 UI 入口：路径 → `Feature` → `capabilities.reason.message`
    /// 全在 `capability.rs` 一处；这里不再 match path，也不自编理由。
    pub(crate) fn dead_path_disabled_reason(&self, path: &str) -> Option<String> {
        crate::capability::dead_path_disabled_reason(self.caps.as_ref(), path)
    }

    /// 打开归档库（右栏整页）。入口在「≡ 更多」菜单里。
    pub(crate) fn open_archive(&mut self, cx: &mut Context<Self>) {
        if !self.feature_enabled(crate::capability::Feature::Archive) {
            self.menu_open = false;
            cx.notify();
            return;
        }
        self.menu_open = false;
        self.settings_open = false;
        self.archive_open = true;
        self.archive_page_load(cx);
        cx.notify();
    }

    /// 收起归档库，右栏回到聊天区。
    pub(crate) fn close_archive(&mut self, cx: &mut Context<Self>) {
        if self.archive_open {
            self.archive_open = false;
            cx.notify();
        }
    }

    /// 拉 `GET /v1/archive`。数据留着，只在页头标「刷新中」——
    /// 刷新时把整页清空，看着像「东西没了」。
    fn archive_page_load(&mut self, cx: &mut Context<Self>) {
        if !self.feature_enabled(crate::capability::Feature::Archive) {
            self.archive.error = self.disabled_reason(crate::capability::Feature::Archive);
            cx.notify();
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.archive.error = Some("还没连上引擎 —— 去「≡ 更多」里重新连接".to_string());
            cx.notify();
            return;
        };
        // 没有 tokio 就别把页头挂成「刷新中」—— 那个状态永远等不到回调去收。
        if crate::TOKIO.get().is_none() {
            return;
        }
        self.archive.loading = true;
        self.archive.error = None;
        cx.notify();
        self.run_engine(
            cx,
            "归档库拉不到",
            "归档库任务挂了",
            async move { engine.archive_list().await },
            |this, data, _cx| {
                this.archive.loading = false;
                this.archive.data = data;
                // 刷新后选中的那行可能已经不在了（打捞 / 撕原件之后）：
                // 别留一个指向空气的高亮。
                let selected_gone = this.archive.selected.as_ref().is_some_and(|key| {
                    !this.archive.data.gens.iter().any(|g| {
                        g.r#gen == key.r#gen && g.items.iter().any(|i| i.id == key.id)
                    })
                });
                if selected_gone {
                    this.archive.clear_selection();
                }
            },
            |this, failure, _cx| {
                // 归档库里失败画在**页头**，不弹轻提示：整页都在讲这件事，
                // 再飘一条红的会重复，而且关掉以后就找不到原因了。
                this.archive.loading = false;
                this.archive.error = Some(match failure {
                    EngineFailure::Engine(e) => error_notice(&e),
                    EngineFailure::Task(e) => format!("任务挂了：{e}"),
                });
            },
        );
    }

    /// 重拉 `/v1/sessions`（排序照 `start_poll` 那套，不另拼一份），落进 `self.sessions`。
    ///
    /// `archived`：刚归档 / 刚撕掉的那条。若它正是当前打开的会话，就按
    /// [`next_selection_after_archive`] 退到最近一条；退无可退回空态（真停 SSE），
    /// 绝不留一个「选着一条已经不存在的会话」的空壳。
    ///
    /// **故意不走 [`Self::run_engine`]**：这次静默失败只是让界面留着上一份列表，
    /// 下一轮轮询会再拉 —— 它不是「常态」，也不代表失败可以藏着：
    /// 真正需要用户知道的失败（建会话 / 发送 / 归档）走 [`Self::run_engine`] 弹提示。
    fn reload_sessions(&mut self, archived: Option<i64>, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        let Some(handle) = crate::TOKIO.get().cloned() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let got = handle.spawn(async move { engine.sessions().await }).await;
            let _ = this.update(cx, |this, cx| {
                let Ok(Ok(list)) = got else {
                    // 拉失败就交给下一次轮询，不把半截状态写进列表。
                    return;
                };
                let mut next = active_sessions(list.items);
                sort_sessions(&mut next, &this.recent);
                this.sessions = next;
                if let Some(gone) = archived.filter(|id| this.selected == Some(*id)) {
                    match next_selection_after_archive(&this.sessions, gone) {
                        Some(id) => this.select_session(id, true, cx),
                        None => this.leave_empty(cx),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 没有可退的会话：右栏回空态，并且**真的停掉** SSE（不是只把名单清空）。
    fn leave_empty(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.entries.clear();
        self.entries_loading = false;
        self.entries_error = None;
        self.paging.clear();
        self.anchor = None;
        self.turn_error = None;
        self.retry.idle();
        self.live_messages.clear();
        self.live_state = Live::new();
        self.stream_for = None;
        // 主动断开：不是「断了」，状态条不该跳出来。
        self.link = Link::Offline;
        self.link_flash = None;
        self.streaming = false;
        self.nav.reset();
        cx.notify();
    }

    /// `归档该聊天…`：复印进归档库 + 写墓碑。
    ///
    /// 成功后重拉主列表（那一行自己消失）、刷新开着的归档库、弹一条绿提示。
    /// 失败弹引擎 `{error}` 原文（409 会列出活分支，那些字不动）。
    fn archive_session(&mut self, id: i64, name: &str, cx: &mut Context<Self>) {
        if let Some(reason) = self.dead_path_disabled_reason("v1/sessions/{id}/archive") {
            self.notify(reason, NoticeKind::Error, cx);
            return;
        }
        let Some(engine) = self.engine.clone() else {
            return;
        };
        log::info!("归档会话：{name}（#{id}）");
        self.run_engine(
            cx,
            &format!("归档没成：{id}"),
            &format!("归档任务挂了：{id}"),
            async move { engine.archive(id).await },
            move |this, _done, cx| {
                this.notify("已归档 · 可在归档库捞回", NoticeKind::Info, cx);
                this.reload_sessions(Some(id), cx);
                if this.archive_open {
                    this.archive_page_load(cx);
                }
            },
            Self::notify_engine_failure,
        );
    }

    /// 确认之后真撕。**不可撤销**，所以只能从 [`PurgeConfirm::on_confirm`] 走到这里。
    fn purge_session(&mut self, id: i64, cx: &mut Context<Self>) {
        if let Some(reason) = self.dead_path_disabled_reason("v1/sessions/{id}/purge") {
            self.notify(reason, NoticeKind::Error, cx);
            return;
        }
        let Some(engine) = self.engine.clone() else {
            return;
        };
        log::info!("撕原件：#{id}");
        self.run_engine(
            cx,
            &format!("撕原件没成：{id}"),
            &format!("撕原件任务挂了：{id}"),
            async move { engine.purge(id).await },
            move |this, _done, cx| {
                this.notify("已撕掉原件", NoticeKind::Info, cx);
                // 撕掉的要是正开着的那条，同样退让；不在列表里就只是重拉一次。
                this.reload_sessions(Some(id), cx);
                if this.archive_open {
                    this.archive_page_load(cx);
                }
            },
            Self::notify_engine_failure,
        );
    }

    /// 危险确认里按了「撕掉原件」：拿到 `(id, name)` 才真的发请求。
    ///
    /// 两条路：
    /// - 右键「归档并撕原件…」：先归档，**归档成功**才接撕（绝不裸删）；
    /// - 归档库页「撕原件」：已经归档过，直接撕。
    fn confirm_purge(&mut self, cx: &mut Context<Self>) {
        let Some(action) = self.purge_confirm.on_confirm() else {
            cx.notify();
            return;
        };
        cx.notify();
        // 会话 id 是**数字**（`wire.md`）：确认层存的就是 `i64`，这里不 parse、
        // 也没有「不是数字」的兜底分支（评审 J2）。
        if action.chain_archive {
            self.archive_then_purge(action.session_id, cx);
        } else {
            self.purge_session(action.session_id, cx);
        }
    }

    /// 右键那一步：先归档，成功后**自动接撕原件**。
    ///
    /// 关键在「成功才接」—— 归档要是 409（忙 / 有活分支 / 没复印件），引擎的
    /// 原文照旧给用户看（`notify_engine_failure`），**绝不继续往下撕**。
    /// 这一步不是原子的：归档成了、撕万一失败，会话会留在归档库里（可打捞 / 再撕），
    /// 不是悬空状态 —— 这正是「先归档再撕」比裸删安全的地方。
    fn archive_then_purge(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        log::info!("归档并撕原件：#{id}（先归档）");
        self.run_engine(
            cx,
            &format!("归档没成，不撕：{id}"),
            &format!("归档任务挂了，不撕：{id}"),
            async move { engine.archive(id).await },
            // 归档成功 → 立刻接着撕。这里**再调一次 run_engine**，把撕的成功 /
            // 失败单独报给用户：两步各自有反馈，不会糊成一句"操作完成"。
            move |this, _done, cx| {
                this.archive_session_done(id, cx);
                this.purge_session(id, cx);
            },
            Self::notify_engine_failure,
        );
    }

    /// 归档成功后共用的收尾：重拉列表 / 刷新归档库 / 绿提示。
    /// `archive_session` 和 `archive_then_purge` 都用它，别各写一份。
    fn archive_session_done(&mut self, id: i64, cx: &mut Context<Self>) {
        self.notify("已归档 · 正在撕原件", NoticeKind::Info, cx);
        self.reload_sessions(Some(id), cx);
        if self.archive_open {
            self.archive_page_load(cx);
        }
    }

    /// 打捞：`POST /v1/archive/:id/restore`。成功后归档库 + 主列表都刷新 ——
    /// 只刷一边会让人以为没生效（徽标还是「已销毁」，或者列表里没回来）。
    fn restore_session(&mut self, id: i64, r#gen: String, cx: &mut Context<Self>) {
        if let Some(reason) = self.dead_path_disabled_reason("v1/archive/{id}/restore") {
            self.notify(reason, NoticeKind::Error, cx);
            return;
        }
        let Some(engine) = self.engine.clone() else {
            return;
        };
        log::info!("打捞：#{id}（gen {gen}）");
        self.run_engine(
            cx,
            &format!("打捞没成：{id}"),
            &format!("打捞任务挂了：{id}"),
            async move { engine.restore(id, &r#gen).await },
            move |this, _done, cx| {
                this.notify("已捞回 · 会话回到主列表", NoticeKind::Info, cx);
                this.archive_page_load(cx);
                this.reload_sessions(None, cx);
            },
            Self::notify_engine_failure,
        );
    }

    /// 归档库页的出口：这一页只产出动作，真正干什么在这里。
    fn archive_on_action(
        &mut self,
        action: &crate::archive_page::ArchiveAction,
        cx: &mut Context<Self>,
    ) {
        use crate::archive_page::ArchiveAction as A;
        match action {
            A::Refresh => self.archive_page_load(cx),
            A::Restore { id, r#gen } => self.restore_session(*id, r#gen.clone(), cx),
            A::Purge { id, name } => {
                // 归档库页来：已经归档过，只撕（false）。
                self.purge_confirm.request(*id, name.clone(), false);
                cx.notify();
            }
        }
    }

    /// 画归档库整页（右栏）。三个回调全在这里接，`archive_page` 只管画。
    fn render_archive(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::archive_page::{ArchiveAction, OnAction, OnClick, OnHover, OnSelect, RowKey};
        let on_action: OnAction = Rc::new(cx.listener(|this, action: &ArchiveAction, _, cx| {
            this.archive_on_action(action, cx);
        }));
        let on_select: OnSelect = Rc::new(cx.listener(|this, key: &RowKey, _, cx| {
            this.archive.select(key.clone());
            cx.notify();
        }));
        let on_back: OnClick =
            Rc::new(cx.listener(|this, _: &ClickEvent, _, cx| this.close_archive(cx)));
        let on_hover: OnHover = Rc::new(cx.listener(|this, hovered: &bool, _, cx| {
            this.bar_hover(Bar::Archive, *hovered, cx)
        }));
        crate::archive_page::render_archive_page(
            &self.archive,
            &self.archive_scroll,
            self.bar(Bar::Archive),
            on_hover,
            on_action,
            on_select,
            on_back,
        )
    }

    /// 打开「重命名会话」。
    ///
    /// 输入框的初值和焦点**不在这里填**：这条路是从右键菜单回调上来的，手上没有
    /// `window`。只立一个 `fresh` 标记，等 `rename_overlay` 那一帧再填。
    fn open_rename(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(name) = self
            .sessions
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.name.clone())
        else {
            // 列表刚刷过、那条没了：说一句，别静默（AGENTS：点下去没反应算 bug）。
            self.notify("这条会话不在了", NoticeKind::Info, cx);
            return;
        };
        log::info!("重命名会话 #{id}（原名字 {name}）");
        self.rename_box.request(id, name);
        cx.notify();
    }

    /// 「重命名会话」弹层。挂在整窗这一层（和右键菜单 / 撕原件同一层）。
    fn rename_overlay(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.rename_box.is_open() {
            return None;
        }
        // 刚打开：把原名填进输入框、全选、抢焦点 —— 打开就能直接覆盖着打。
        if let Some((_, name)) = self.rename_box.take_fresh() {
            self.rename_input.update(cx, |input, cx| {
                input.set_value(name, window, cx);
            });
            let handle = self.rename_input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        let close = Rc::new(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.rename_box.on_cancel();
            cx.notify();
        }));
        let close_handler = close.clone();
        Some(crate::rename_box::render_rename_box(
            &self.rename_box,
            &self.rename_input,
            cx.listener(|this, _: &ClickEvent, window, cx| this.confirm_rename(window, cx)),
            move |ev, window, cx| close_handler(ev, window, cx),
        ))
    }

    /// 点「完成」/ 在输入框里按回车。
    ///
    /// 空名字**不发给引擎**（`wire.md`：引擎会回 400 `name 是空的`）：弹层留着、
    /// 给一句提示，让用户接着改。省一次白跑，也省一句看不懂的错。
    fn confirm_rename(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.rename_input.read(cx).value().to_string();
        match self.rename_box.submit(&raw) {
            crate::rename_box::Submit::Nothing => {}
            crate::rename_box::Submit::Empty => {
                self.notify("名字不能是空的", NoticeKind::Info, cx);
            }
            crate::rename_box::Submit::Go(action) => self.do_rename(action, cx),
        }
        cx.notify();
    }

    /// 真发 `POST /v1/sessions/:id/rename`。
    ///
    /// 成功后**只改本地那一行的 `name`**，不重拉列表：引擎回的就是生效值（它 trim 过），
    /// 重拉会让整列闪一下，而改名并不改变排序。
    fn do_rename(&mut self, action: crate::rename_box::RenameAction, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", NoticeKind::Error, cx);
            return;
        };
        let crate::rename_box::RenameAction { session_id, name } = action;
        log::info!("改名 #{session_id} → {name}");
        self.run_engine(
            cx,
            &format!("改名没成：{session_id}"),
            &format!("改名任务挂了：{session_id}"),
            async move { engine.rename(session_id, &name).await },
            move |this, renamed, cx| {
                if let Some(s) = this.sessions.iter_mut().find(|s| s.id == renamed.id) {
                    s.name = renamed.name.clone();
                }
                this.notify(
                    format!("已改名为「{}」", renamed.name),
                    NoticeKind::Info,
                    cx,
                );
            },
            Self::notify_engine_failure,
        );
    }

    /// 「撕原件」危险确认，挂在整窗这一层（和菜单 / 配置面板同一层）。
    fn purge_overlay(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.purge_confirm.is_open() {
            return None;
        }
        // 刚打开：清空输入框、 focuses —— 让用户**亲手打一遍**名字。
        // 预填原名再让用户点确定，等于没设卡片（手输的意义就是那几下键盘）。
        if self.purge_confirm.take_fresh() {
            self.purge_input.update(cx, |input, cx| input.set_value("", window, cx));
            let handle = self.purge_input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        let typed = self.purge_input.read(cx).value().to_string();
        let close = Rc::new(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.purge_confirm.on_cancel();
            cx.notify();
        }));
        let close_handler = close.clone();
        Some(crate::archive_confirm::render_purge_confirm(
            &self.purge_confirm,
            &self.purge_input,
            &typed,
            cx.listener(|this, _: &ClickEvent, _, cx| this.confirm_purge(cx)),
            move |ev, window, cx| close_handler(ev, window, cx),
        ))
    }

    /// 最上层的轻提示。没有就 `None`（`children` 吃掉 `Option` 不花钱）。
    fn render_notice(&self) -> Option<AnyElement> {
        let (text, kind) = self.notice.current()?;
        let (bg, fg) = match kind {
            NoticeKind::Error => (t().p.danger_soft, t().p.danger_fg),
            NoticeKind::Info => (t().p.accent_soft, t().p.accent_fg),
        };
        Some(
            div()
                .absolute()
                .left(t().d(0.))
                .right(t().d(0.))
                .bottom(t().d(28.))
                .flex()
                .justify_center()
                .child(
                    div()
                        .max_w(t().d(620.))
                        .px(t().d(14.))
                        .py(t().d(9.))
                        .rounded(t().r(7.))
                        .bg(rgb(bg))
                        .shadow_lg()
                        .text_size(t().fs(12.5))
                        .text_color(rgb(fg))
                        .child(text.clone()),
                )
                .into_any_element(),
        )
    }

    // ── 三个栏 ──────────────────────────────────────────────

    fn render_icon_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // 最左的深色窄条：聊天 / 通讯录两个入口，底部「≡ 更多」。
        div()
            .flex()
            .flex_col()
            .w(px(t().rail_w))
            .h_full()
            .bg(rgb(t().p.sidebar))
            .items_center()
            .py(t().d(10.))
            .gap(t().d(6.))
            .child(self.tab_button(RailIcon::Chats, Tab::Chats, true, cx))
            .child(self.gated_tab_button(
                RailIcon::Templates,
                Tab::Templates,
                crate::capability::Feature::Presets,
                cx,
            ))
            .child(self.gated_tab_button(
                RailIcon::Triggers,
                Tab::Triggers,
                crate::capability::Feature::Triggers,
                cx,
            ))
            .child(self.tab_button(RailIcon::Resources, Tab::Resources, true, cx))
            .child(self.gated_tab_button(
                RailIcon::Elements,
                Tab::Elements,
                crate::capability::Feature::Elements,
                cx,
            ))
            .child(self.tab_button(RailIcon::Data, Tab::Data, true, cx))
            .child(div().flex_1())
            .child(self.more_button(cx))
    }

    /// 底部那三个横杠。点和菜单同一个状态 —— 开着的时候按钮自己也亮着。
    fn more_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.menu_open;
        div()
            .id(ElementId::Name("rail-more".into()))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_menu(cx)))
            .flex()
            .items_center()
            .justify_center()
            .size(t().d(40.))
            .rounded(t().r(8.))
            .when(open, |el| el.bg(rgb(t().p.sidebar_open)))
            .hover(|el| el.bg(rgb(t().p.sidebar_hover)))
            .child(
                Icon::new(IconName::Menu)
                    .with_size(Size::Size(t().d(20.)))
                    .text_color(rgb(if open { t().p.on_accent } else { t().p.muted })),
            )
    }

    /// 灰入口：不可用时不挂点击 + 图标压灰。
    /// 这是 capability 判定的**显示层**，判定本身只在 `capability.rs`。
    ///
    /// **人话不在这里**：灰图标没有 tooltip（`Div::tooltip` 要一个 view builder，
    /// 为一个图标它不值这个钱）。理由那句话在设置页每项一行、`≡ 更多` 一行，
    /// 都来自同一个 `disabled_reason()` —— 别在注释里写「tooltip 说人话」，
    /// 那会让人以为已经有 tooltip 了（本行就是被这么写错过一次）。
    fn gated_tab_button(
        &self,
        icon: RailIcon,
        tab: Tab,
        feature: crate::capability::Feature,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let reason = self.disabled_reason(feature);
        self.tab_button(icon, tab, reason.is_none(), cx)
    }

    fn tab_button(
        &self,
        icon: RailIcon,
        tab: Tab,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.tab == tab;
        let id = match tab {
            Tab::Chats => "tab-chats",
            Tab::Templates => "tab-templates",
            Tab::Triggers => "tab-triggers",
            Tab::Resources => "tab-resources",
            Tab::Elements => "tab-elements",
            Tab::Data => "tab-data",
        };
        div()
            .id(ElementId::Name(id.into()))
            .when(enabled, |el| {
                el.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.switch_tab(tab, cx);
                }))
            })
            .when(!enabled, |el| el.opacity(0.4))
            .flex()
            .items_center()
            .justify_center()
            .size(t().d(40.))
            .rounded(t().r(8.))
            .hover(|el| el.bg(rgb(t().p.sidebar_hover)))
            .child(
                // rail 用自己画的 6 个图标（`rail_icons.rs`），不走 lucide 的 `IconName`。
                // `data` 内嵌源码：`currentColor` 由 `text_color` 替换，上色逻辑不变。
                Icon::empty()
                    .data(icon.svg())
                    .with_size(Size::Size(t().d(22.)))
                    .text_color(rgb(if active { t().p.accent } else { t().p.muted })),
            )
    }

    /// 配置面板正文的滚动条：状态跟着面板走（`cfg` 里那两份），不放 `bars` 数组 ——
    /// 面板关掉再打开，滚动位置和条子都该跟着面板一起重置。
    pub(crate) fn cfg_bar_hover(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.cfg.body_bar.hover(hovered, cx, |this| &mut this.cfg.body_bar);
    }

    /// 悬停 → 「滚动条在不在场」。
    ///
    /// 状态机在 [`scrollbar::BarState::hover`] 里（移开要等 250ms 淡出跑完才撤元素），
    /// 这里只负责按面板挑出那一份状态。
    pub(crate) fn bar_hover(&mut self, which: Bar, hovered: bool, cx: &mut Context<Self>) {
        let i = which.idx();
        self.bars[i].hover(hovered, cx, move |this| &mut this.bars[i]);
    }

    /// 取某个面板那两位：`(元素在不在场, 鼠标在不在上面)`。
    pub(crate) fn bar(&self, which: Bar) -> (bool, bool) {
        let bar = &self.bars[which.idx()];
        (bar.shown, bar.hover)
    }

    /// 输入区的悬停提示：鼠标放上去 → 淡入一行浅灰字（「Enter 发送 · Shift+Enter 换行」），
    /// 移开 → 250ms 淡出。跟 `bar_hover` 同一套状态机，只是不经过 `Bar` 枚举。
    fn composer_hover(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self.composer_hover == hovered {
            return;
        }
        self.composer_hover = hovered;
        self.composer_hint = true;
        cx.notify();
        if hovered {
            return;
        }
        cx.spawn(async move |this, cx| {
            Timer::after(scrollbar::FADE).await;
            this.update(cx, |this, cx| {
                if this.composer_hover {
                    return;
                }
                this.composer_hint = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ── 输入区草稿（票 #59 · demo 02-C）─────────────────────
    //
    // 四件事：当前草稿实时落本地、清空/大改写前留一份快照、切会话把账对齐、
    // 输入区边上给一个人口（「草稿历史」）。判定逻辑全在 `draft_store` 里（纯函数 + 单测），
    // 这里只负责「什么时候采样 / 什么时候填回输入框 / 什么时候写盘」。

    /// 重开之后把「最近编辑过的那条草稿」放回输入框。
    ///
    /// 为什么不恢复「上次打开哪个会话」：那是**另一份状态**，今天仓里没有、票面也
    /// 没要（`decisions.md` 2026-11-30 那条）。这里只把文字摆回输入框，并把
    /// `draft_for` 记成它的会话 id —— 等 selection 同步过来，`select_session_inner`
    /// 会按「旧会话存回去 / 新会话取出来」的规矩把账算对，一个字都不会错挂。
    fn draft_restore_on_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, text)) = self.drafts.latest().map(|(id, t)| (id, t.to_string())) else {
            return;
        };
        if text.is_empty() {
            return;
        }
        log::info!(
            "恢复草稿：会话 {id}，{} 字",
            crate::draft_store::char_count(&text)
        );
        self.draft_for = Some(id);
        self.draft_seen = text.clone();
        self.input
            .update(cx, |input, cx| input.set_value(text, window, cx));
        self.sync_paste_baseline(cx);
    }

    /// 输入框内容变了（`InputEvent::Change`）。每敲一个字都会来一次：
    /// 「该不该留快照」当场算完（纯内存），**写盘**交给 400ms 节流 + 补尾。
    fn draft_on_change(&mut self, cx: &mut Context<Self>) {
        // 没选会话也没归过账（比如刚建完还没选中）：这段字没有主，不存。
        let Some(id) = self.draft_for.or(self.selected) else {
            return;
        };
        self.draft_for = Some(id);
        let now_text = self.input.read(cx).value().to_string();
        if now_text == self.draft_seen {
            return;
        }
        let snapped = crate::draft_store::sample(
            &mut self.drafts,
            id,
            &self.draft_seen,
            &now_text,
            crate::local_store::now_secs(),
        );
        self.draft_seen = now_text;
        if snapped {
            // 就一行：用户看不见，但「我那段怎么没了」的时候日志里能对上。
            log::info!("草稿快照：会话 {id} 存了一份");
        }
        self.draft_touch(cx);
    }

    /// 起草稿了：该写就写，不该写（400ms 内刚写过）就点一个补尾定时器。
    fn draft_touch(&mut self, cx: &mut Context<Self>) {
        self.draft_dirty = true;
        let since = self.draft_flushed_at.get().map(|at| at.elapsed());
        if crate::draft_store::should_flush(true, since) {
            self.draft_flush();
            return;
        }
        if self.draft_timer {
            return;
        }
        self.draft_timer = true;
        cx.spawn(async move |this, cx| {
            Timer::after(crate::draft_store::FLUSH_EVERY).await;
            let _ = this.update(cx, |this, cx| {
                this.draft_timer = false;
                if this.draft_dirty {
                    this.draft_flush();
                    // 快照可能刚多了一条：面板（开着的话）要跟着长。
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 真正写盘。失败只 warn —— 草稿存不下不该打断打字。
    fn draft_flush(&mut self) {
        self.draft_dirty = false;
        self.draft_flushed_at.set(Some(std::time::Instant::now()));
        if let Err(e) = self.drafts.save() {
            log::warn!("草稿没存下（不影响打字）：{e}");
        }
    }

    /// 输入框里那段字**当前属于** `draft_for` 的文本。
    ///
    /// 切会话排了队还没填回（`draft_fill`）时，输入框里还是上一条的字 —— 那一瞬间
    /// 如果又切了一次（同一帧里两个 `select_session`），得把「属于谁」算在**排队的那段**上，
    /// 否则上一条的正文会被记到这条会话头上。
    fn draft_owned_text(&self, cx: &App) -> String {
        if let Some(pending) = &self.draft_fill {
            return pending.clone();
        }
        self.input.read(cx).value().to_string()
    }

    /// 切会话：旧文本存回**旧**会话，新会话的草稿排队等下一帧填进输入框。
    ///
    /// 以前切会话完全不碰输入框 —— 于是输入框里那段就成了「跟着人跑」：走到哪条
    /// 会话都还在，发出去就发错了会话。现在按会话记账。
    fn draft_switch(&mut self, next: i64, cx: &mut Context<Self>) {
        let text = self.draft_owned_text(cx);
        let filled = crate::draft_store::switch(
            &mut self.drafts,
            self.draft_for,
            next,
            &text,
            crate::local_store::now_secs(),
        );
        self.draft_for = Some(next);
        // 面板列的是**这条会话**的快照，换会话就收掉（别把上一条的列表留在屏幕上）。
        self.drafts_open = false;
        if filled == text {
            // 同一条会话（SSE 结束 / 停止之后的刷新），或者两边都空：输入框一个字不动。
            self.draft_seen = text;
            return;
        }
        self.draft_seen = filled.clone();
        self.draft_fill = Some(filled);
        self.draft_touch(cx);
    }

    /// 输入框被**代码**清空了（发送出去、`/xxx` 选完）。`set_value` 不发 `Change`，
    /// 所以这里自己把采样基线对齐，也对齐盘上那份草稿。
    /// **不存快照**：发出去不是误删（票面明确写了）；`/xxx` 是命令，也不是正文。
    fn draft_note_cleared(&mut self, cx: &mut Context<Self>) {
        self.draft_seen.clear();
        if let Some(id) = self.draft_for {
            self.drafts.clear_draft(id, crate::local_store::now_secs());
            self.draft_touch(cx);
        }
    }

    /// 面板讲的是哪条会话的快照：优先「输入框里这段属于谁」，其次当前选中。
    fn drafts_session(&self) -> Option<i64> {
        self.draft_for.or(self.selected)
    }

    /// 面板在不在场。跟 `/`、配置面板同一套门槛：没会话、在新对话盘面上都不出现。
    fn drafts_visible(&self) -> bool {
        self.drafts_open && self.drafts_session().is_some() && !self.newchat.open
    }

    fn toggle_drafts(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.drafts_open {
            self.drafts_open = false;
            cx.notify();
            return;
        }
        if self.drafts_session().is_none() || self.newchat.open {
            return;
        }
        self.drafts_open = true;
        // 三块浮层不共存：`/` 面板和「这条对话的设置」都收掉，免得叠在一起。
        self.cmdpal.dismissed = true;
        self.compaction_open = false;
        self.cfg.open = false;
        cx.notify();
    }

    /// 从历史里点一条填回输入框。**先把现在这段留成快照** —— 恢复本身也是一次大改写,
    /// 否则「点错一条，原来那段就没了」正好成了这个功能要救的那种事故。
    fn draft_restore(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.drafts_session() else {
            return;
        };
        let before = self.draft_seen.clone();
        let snapped = crate::draft_store::sample(
            &mut self.drafts,
            id,
            &before,
            &text,
            crate::local_store::now_secs(),
        );
        log::info!("草稿历史：会话 {id} 捞回一份（又存了一份快照={snapped}）");
        self.draft_seen = text.clone();
        self.input
            .update(cx, |input, cx| input.set_value(text, window, cx));
        self.sync_paste_baseline(cx);
        self.drafts_open = false;
        self.draft_touch(cx);
        cx.notify();
    }

    /// 工具行里那颗「草稿历史」图标。跟「对话设置」同一个注入方式（`first_tool`
    /// 那一套）：`composer` 不持状态、不碰 `drafts`，只把递进来的元素摆在工具行里。
    fn drafts_tool(&self, cx: &mut Context<Self>) -> AnyElement {
        let open = self.drafts_visible();
        div()
            .id(ElementId::Name("tool-drafts".into()))
            .flex()
            .items_center()
            .justify_center()
            .size(t().d(28.))
            .rounded(t().r(6.))
            .when(open, |el| el.bg(rgba(t().p.accent_tint)))
            .hover(|s| s.cursor_pointer().bg(rgba(t().p.scrim)))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.toggle_drafts(window, cx)
            }))
            .child(
                Icon::new(IconName::RotateCcw)
                    .size(t().d(18.))
                    .text_color(rgb(if open { t().p.accent_fg } else { t().p.text_2 })),
            )
            .into_any_element()
    }

    /// 「草稿历史」浮层（demo 02-C：白底、12 圆角、浅分隔线、悬停浅灰）。
    ///
    /// 挂在**整窗**那一层，不塞进输入区：塞进去它就是 absolute 浮层，超出输入区那
    /// 一百多像素的部分 hitbox 会被裁掉 —— 画得出来、hover 也变色，但 `on_click`
    /// 一次都进不来（配置面板踩过，见 `render` 里那句注释）。位置跟写字区对齐：
    /// 拿 `composer_scroll.bounds()`（坐标就是窗口坐标）往上推一个卡片的高度。
    fn drafts_overlay(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.drafts_visible() {
            return None;
        }
        // 面板宽：demo 是 360，但窄窗里不能宽过输入区（最多占 80%）。
        const PANEL_W: f32 = 360.;
        let id = self.drafts_session()?;
        let b = self.composer_scroll.bounds();
        let vh = window.viewport_size().height.as_f32();
        // 写字区容器两侧各让 12（卡片内边距）+ 1（边框），再往外退一档就是卡片左边。
        let card_left = b.origin.x.as_f32() - 13.;
        let card_w = b.size.width.as_f32() + 26.;
        let width = PANEL_W.min(card_w * 0.8).max(220.);
        let left = (card_left + 6.).max(12.);
        // 面板底 = 卡片顶再往上 8（demo 的 `bottom: calc(100% + 8px)`）。
        let bottom = (vh - b.origin.y.as_f32() + 19.).max(12.);

        let now = crate::local_store::now_secs();
        let snaps = self.drafts.snaps(id);
        let rows: Vec<AnyElement> = if snaps.is_empty() {
            vec![
                div()
                    .px(t().d(14.))
                    .py(t().d(16.))
                    .text_size(t().fs(12.))
                    .text_color(rgb(t().p.faint))
                    .child("还没有快照 —— 清空或大改写一次输入框，这里就会留一条")
                    .into_any_element(),
            ]
        } else {
            snaps
                .iter()
                .enumerate()
                .map(|(ix, snap)| {
                    let text = snap.text.clone();
                    div()
                        .id(ElementId::Name(format!("draft-snap-{ix}").into()))
                        .flex()
                        .flex_col()
                        .gap(t().d(2.))
                        .px(t().d(14.))
                        .py(t().d(10.))
                        .border_b(t().d(1.))
                        .border_color(rgb(t().p.line))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(t().p.hover)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.draft_restore(text.clone(), window, cx)
                        }))
                        .child(
                            div()
                                .text_size(t().fs(12.5))
                                .text_color(rgb(t().p.text))
                                .truncate()
                                .child(crate::draft_store::summary(&snap.text, 60)),
                        )
                        .child(
                            div()
                                .text_size(t().fs(12.))
                                .text_color(rgb(t().p.muted))
                                .child(format!(
                                    "{} · {} 字",
                                    crate::draft_store::ago(snap.at, now),
                                    crate::draft_store::char_count(&snap.text),
                                )),
                        )
                        .into_any_element()
                })
                .collect()
        };

        Some(
            div()
                .absolute()
                .left(px(left))
                .bottom(px(bottom))
                .w(px(width))
                .flex()
                .flex_col()
                .bg(rgb(t().p.panel))
                .rounded(t().r(12.))
                .border(t().d(1.))
                .border_color(rgb(t().p.line_strong))
                .shadow(vec![
                    BoxShadow::new(t().d(0.), t().d(8.), rgba(t().p.shadow).into())
                        .blur_radius(t().d(30.)),
                ])
                .overflow_hidden()
                .child(
                    div()
                        .px(t().d(14.))
                        .py(t().d(10.))
                        .bg(rgb(t().p.surface))
                        .border_b(t().d(1.))
                        .border_color(rgb(t().p.line))
                        .text_size(t().fs(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(t().p.text))
                        .child("草稿历史 · 本会话"),
                )
                .child(
                    div()
                        // `overflow_y_scroll` 在 `Stateful` 上：先给 id。快照最多 20 条，
                        // 超了就在面板里滚（不另占一条 `Bar`，面板本身是浮层）。
                        .id("draft-snap-list")
                        .flex()
                        .flex_col()
                        .max_h(t().d(200.))
                        .overflow_y_scroll()
                        .children(rows),
                )
                .into_any_element(),
        )
    }

    /// 当前搜索词（已 trim）。空 = 没在搜。
    fn query(&self, cx: &Context<Self>) -> String {
        self.search.read(cx).value().trim().to_string()
    }

    /// 列表顶上那个搜索框（现在是左列最上面一行）。常驻，不藏起来 ——
    /// 会话上百条之后「找得到」比「好看」重要。
    ///
    /// `q` / `total` / `hits` 都从调用点传进来：命中口径必须跟列表用的是同一个
    /// （`search::hit`），在这里再算一遍迟早会跟列表对不上。
    ///
    /// 高度交给组件（单行的 `.h()` 只管多行，设了也不生效 —— 试过了）。
    fn render_search_box(&self, q: &str, total: usize, hits: usize) -> AnyElement {
        // 计数写在框里（`suffix`），不另起一行：不搜索报总数，搜索中报「命中 / 总数」。
        // 一行省下来就是列表的 20px —— 会话上百条时这 20px 比一个字好看。
        let count = if q.is_empty() {
            format!("{total}")
        } else {
            format!("{hits} / {total}")
        };
        Input::new(&self.search)
            .small()
            .cleanable(true)
            .prefix(
                Icon::new(IconName::Search)
                    .text_color(rgb(t().p.faint))
                    .size(t().d(14.)),
            )
            .suffix(
                div()
                    .flex_none()
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.muted))
                    .child(count),
            )
            .into_any_element()
    }

    /// 建会话的入口：一颗 `＋`，点开是一个下拉菜单。
    ///
    /// 菜单交给库的 `DropdownMenu`（`Popover` 那层）：Esc / 点外面 / 点完自动收起都由它管，
    /// 正好满足 `decisions.md` 那条「浮层至少两条出口」，本文件不另造浮层和开合状态。
    /// 现在菜单里只有一项（New Manual = 从零配的盘面）；以后加「从模板起 / 复制这条」
    /// 只加 `.item(...)`，不用改这段的骨架。
    /// 搜索框下面那一行：四颗纯图标按钮。
    ///
    /// 外观定自 `demo/chat-btns-bot/preview.html` 的第 1 套（用户 2026-11-25 拍的）：
    /// 30×30 透明方块、24px 图标、只在 hover 时给一层浅底，平时不画底色、不画边框。
    /// 前两颗用 `template_icons` 里现成的那两枚芯片（跟模板页的分段按钮同一份源码，
    /// 不重画），后两颗在 `list_action_icons`。
    ///
    /// **右端不挂总数**：搜索框右端已经在报数（搜索时是命中数、平时是总数），
    /// 同一串数字隔 10px 再写一遍读起来像 bug。demo 里那个「149 条」只是占位。
    ///
    /// **按钮干什么还没定**（2026-11-25 先落外观），所以四颗都还没挂 `on_click`。
    fn render_list_actions(&self) -> AnyElement {
        let action = |id: &'static str, svg: &'static [u8]| {
            div()
                .id(ElementId::Name(id.into()))
                .flex()
                .items_center()
                .justify_center()
                .size(t().d(30.))
                .flex_none()
                .hover(|el| el.bg(rgb(t().p.hover)))
                .child(
                    Icon::empty()
                        .data(svg)
                        .with_size(Size::Size(t().d(24.)))
                        .text_color(rgb(t().p.text_2)),
                )
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(t().d(6.))
            .px(t().d(12.))
            .pb(t().d(8.))
            .child(action("list-act-session", crate::template_icons::SESSION))
            .child(action("list-act-ultimate", crate::template_icons::ULTIMATE))
            .child(action("list-act-lift", crate::list_action_icons::JACK))
            .child(action("list-act-rack", crate::list_action_icons::RACK))
            .into_any_element()
    }

    fn render_new_chat_button(&self, cx: &mut Context<Self>) -> AnyElement {        let weak = cx.weak_entity();
        // 菜单实体是**打开那次**才建的（gpui-kit 用 keyed state 缓存），所以这个
        // 「有没有选中会话」的判定跟着那一次打开走，不会卡在首帧的值上。
        let has_sel = self.selected.is_some();
        Button::new("new-chat-btn")
            .ghost()
            .small()
            .compact()
            .icon(Icon::new(IconName::Plus).size(t().d(15.)))
            .tooltip("新建会话")
            // `TopRight`：菜单落在按钮**下方**、右边缘对齐（`Anchor` 说的是浮层自己
            // 贴着触发器的哪条边 —— 写 `BottomRight` 会翻到按钮上方去）。
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _window, _cx| {
                let mut menu = menu.min_w(t().d(216.));
                for (i, group) in crate::new_entry::menu().into_iter().enumerate() {
                    // 组与组之间来一条分隔线；第一组上面不画（贴着菜单顶）。
                    if i > 0 {
                        menu = menu.item(PopupMenuItem::separator());
                    }
                    if let Some(title) = group.title {
                        menu = menu.item(PopupMenuItem::label(title));
                    }
                    for entry in group.items {
                        menu = menu.item(Self::new_entry_item(entry, has_sel, weak.clone()));
                    }
                }
                menu
            })
            .into_any_element()
    }

    /// 菜单里的一行：图标 + 名字 + 右边那枚键帽。
    ///
    /// 用 `PopupMenuItem::element` 而不是 `new(...)`：`new` 只能挂一串纯文字，
    /// 键帽右对齐不了。没有选中会话时「复制设置」整行灰掉，键帽换成「先选一条」——
    /// 灰着还写着 Ctrl+D 会让人以为按了有用。
    fn new_entry_item(
        entry: crate::new_entry::Entry,
        has_sel: bool,
        weak: gpui::WeakEntity<Self>,
    ) -> PopupMenuItem {
        use crate::new_entry::Action;
        let label = entry.label;
        let keys = entry.keys;
        let (icon, disabled) = match entry.action {
            Action::Manual => (IconName::PenLine, false),
            Action::FromPreset => (IconName::LayoutTemplate, false),
            // 没选中会话时「从当前这条」无从谈起：灰掉，并写清楚为什么。
            Action::CopySettings => (IconName::Copy, !has_sel),
        };
        let action = entry.action;
        PopupMenuItem::element(move |_, _| {
            div()
                .flex()
                .items_center()
                .flex_1()
                .min_w(t().d(0.))
                .child(div().truncate().child(label))
                .when(disabled, |el| {
                    el.child(
                        div()
                            .ml_auto()
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.faint))
                            .child("先选一条"),
                    )
                })
                .when(!disabled, |el| el.child(Self::kbd_chip(keys)))
        })
        .icon(Icon::new(icon).size(t().d(15.)))
        .disabled(disabled)
        .on_click(move |_, window, cx| {
            if let Some(this) = weak.upgrade() {
                this.update(cx, |this, cx| this.new_entry_click(action, window, cx));
            }
        })
    }

    /// 菜单项点下去。三个动作各自只有一行，真正的活都在别处。
    pub(crate) fn new_entry_click(
        &mut self,
        action: crate::new_entry::Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::new_entry::Action;
        match action {
            Action::Manual => self.board_open(window, cx),
            Action::FromPreset => self.open_preset_pick(cx),
            Action::CopySettings => self.copy_current_settings(cx),
        }
    }

    /// 三条快捷键：`Ctrl+N` 空白 / `Ctrl+Shift+N` 从模板起 / `Ctrl+D` 复制当前这条。
    ///
    /// 在 `intercept_keystrokes` 的 Ctrl 分支里叫。返回 `false` = 这个组合不归这里管
    /// （`Ctrl+S` / `Ctrl+K` 已经先走了）。
    fn new_entry_shortcut(
        &mut self,
        key: &str,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // 编辑器是整页，开在上面时这三条不归这里管（Ctrl+N 会把它顶掉）。
        if self.editor.open {
            return false;
        }
        match (key, shift) {
            ("n", true) => {
                self.open_preset_pick(cx);
                true
            }
            ("n", false) => {
                self.board_open(window, cx);
                true
            }
            ("d", false) => {
                // 没选中就什么都不做 —— 跟菜单里灰掉那行一致（提示已经在菜单里写过了，
                // 快捷键没菜单可看，这里补一条轻提示）。
                if self.selected.is_none() {
                    self.notify("先选一条会话", NoticeKind::Info, cx);
                    return true;
                }
                self.copy_current_settings(cx);
                true
            }
            _ => false,
        }
    }

    /// 「复制这条会话」：把当前会话的设置抄成一条新会话（**不带对话**）。
    ///
    /// 请求体在 [`crate::new_entry::copy_body`]（纯函数，带测试）。这里只做
    /// 「起任务 → 三种结局分开 → 成功就切过去」，跟 `launch_preset` 一个套路。
    fn copy_current_settings(&mut self, cx: &mut Context<Self>) {
        let Some(sess) = self.cur_session().cloned() else {
            self.notify("先选一条会话", NoticeKind::Info, cx);
            return;
        };
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", NoticeKind::Error, cx);
            return;
        };
        if self.copying {
            return;
        }
        self.copying = true;
        cx.notify();

        let body = crate::new_entry::copy_body(&sess);
        let from = sess.name.clone();
        cx.spawn(async move |this, cx| {
            let handle = crate::TOKIO.get().cloned();
            // create → 紧跟一次 sessions()，一次任务里带回落库后的列表。
            let outcome: Option<Result<(nous_engine::types::CreatedSession, Vec<Session>), EngineError>> =
                match &handle {
                    Some(h) => {
                        h.spawn(async move {
                            let created = engine.create(&body).await?;
                            let sessions = active_sessions(engine.sessions().await?.items);
                            Ok((created, sessions))
                        })
                        .await
                        .ok()
                    }
                    _ => None,
                };
            let _ = this.update(cx, |this, cx| {
                this.copying = false;
                match outcome {
                    Some(Ok((created, sessions))) => {
                        let mut sessions = sessions;
                        sessions.sort_by(|a, b| b.id.cmp(&a.id));
                        this.sessions = sessions;
                        // 复制出来的不该还赖在盘面上。
                        this.newchat.open = false;
                        this.newchat.sheet = None;
                        this.select_session(created.id, true, cx);
                        // 引擎说缺什么要如实说，别把 201 当全须全尾（wire.md 「建会话」）。
                        let missing = created.missing.len()
                            + created.missing_extensions.len()
                            + created.missing_templates.len();
                        if missing > 0 {
                            this.notify(
                                format!("已复制「{from}」，但有 {missing} 项引擎那边找不到"),
                                NoticeKind::Error,
                                cx,
                            );
                        } else {
                            this.notify(format!("已复制「{from}」的设置"), NoticeKind::Info, cx);
                        }
                    }
                    Some(Err(e)) => this.notify_error(&e, cx),
                    None => this.notify("任务没跑完", NoticeKind::Error, cx),
                }
            });
        })
        .detach();
    }

    /// 搜索中的列表：**先过滤，再按组摆**。
    ///
    /// 顺序是固定的「置顶 → 今天 → 7 天内 → 更早」，跟内核置顶和 `updated_at` 走；
    /// 组内保持 `ordered` 里的先后（置顶组就是 `pins` 给的顺序）。
    ///
    /// 没搜到不画空列表：给一句「没有找到」比一片白好认，至少知道是搜不到而不是列表塌了。
    fn search_rows(
        &self,
        ordered: &[&Session],
        q: &str,
        index: &mut ListIndex,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        use crate::search::{Group, group_of, hit};
        let today = chrono::Local::now().date_naive();
        let mut out: Vec<AnyElement> = Vec::new();
        let mut total = 0usize;
        for g in [Group::Pinned, Group::Today, Group::Week, Group::Older] {
            let items: Vec<&Session> = ordered
                .iter()
                .copied()
                .filter(|s| hit(s, q).is_some())
                .filter(|s| group_of(s.updated_at, self.pins.contains(&s.id), today) == g)
                .collect();
            if items.is_empty() {
                continue;
            }
            total += items.len();
            out.push(
                div()
                    .flex()
                    .items_center()
                    .gap(t().d(4.))
                    .px(t().d(10.))
                    .pt(t().d(10.))
                    .pb(t().d(4.))
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.faint))
                    .when(g == Group::Pinned, |el| {
                        el.child(
                            Icon::new(IconName::Pin)
                                .size(t().d(11.))
                                .text_color(rgb(t().p.ok_fg)),
                        )
                    })
                    .child(format!("{} · {}", g.label(), items.len()))
                    .into_any_element(),
            );
            for s in &items {
                // 分组标题也占一个孩子位，所以按下标要记「这一行是第几个孩子」，
                // 不能只用它在 `items` 里的位次（键盘导航要用这个换 `scroll_to_item`）。
                index.push(s.id, out.len());
                out.push(self.session_row(s, q, cx));
            }
        }
        if total == 0 {
            out.push(
                div()
                    .w_full()
                    .py(t().d(28.))
                    .text_size(t().fs(12.))
                    .text_color(rgb(t().p.faint))
                    .text_center()
                    .child("没有找到相关会话")
                    .into_any_element(),
            );
        }
        out
    }

    /// 菜单右侧那枚键帽（`Ctrl+N` 这种）。
    ///
    /// 画出来比写在文档里管用 —— 不写等于没有快捷键。
    fn kbd_chip(label: &'static str) -> AnyElement {
        div()
            .flex_none()
            .ml(t().d(6.))
            .h(t().d(16.))
            .px(t().d(5.))
            .flex()
            .items_center()
            .rounded(t().r(4.))
            .bg(rgb(t().p.hover))
            .border_1()
            .border_color(rgb(t().p.line))
            .text_size(t().fs(10.))
            .text_color(rgb(t().p.muted))
            .child(label)
            .into_any_element()
    }

    /// 一行「可能带高亮」的文本。
    ///
    /// `q` 空的时候就是一根普通的截断文本 —— 跟加搜索之前**一字不差**；
    /// 在搜的时候拆成几段，命中的那段垫一层浅绿底。
    ///
    /// 为什么不用 `StyledText::with_runs`：`TextRun` 要求显式给 `Font`，而这里拿不到
    /// 「当前继承的是哪个字体」。拆 div 横排就不用管字体，代价是超宽时直接裁掉、
    /// 不补省略号。
    fn hl_line(text: &str, q: &str, size: Option<f32>, color: Option<u32>) -> AnyElement {
        if q.trim().is_empty() {
            let mut el = div().truncate();
            if let Some(s) = size {
                el = el.text_size(t().fs(s));
            }
            if let Some(c) = color {
                el = el.text_color(rgb(c));
            }
            return el.child(text.to_string()).into_any_element();
        }
        let mut row = div().flex().min_w(t().d(0.)).overflow_hidden();
        for (part, hot) in crate::search::runs(text, q) {
            let mut seg = div().flex_none().whitespace_nowrap();
            if let Some(s) = size {
                seg = seg.text_size(t().fs(s));
            }
            if let Some(c) = color {
                seg = seg.text_color(rgb(c));
            }
            if hot {
                // 高亮的底色 / 字色跟 demo 一致（淡绿底 + 深绿字）。
                seg = seg.bg(rgb(t().p.accent_soft)).text_color(rgb(t().p.accent_fg));
            }
            row = row.child(seg.child(part));
        }
        row.into_any_element()
    }

    fn render_session_list(&self, cx: &mut Context<Self>) -> AnyElement {
        // 分支视图是左列的另一种内容：同一块地方，换一份名单。
        if self.branches {
            if let Some(root) = self.branch_of {
                return self.render_branch_list(root, cx);
            }
        }
        // 默认只画主线：`parent != null` 的是 fork 分支，只在分支视图里出现 ——
        // 不然同一条分支会在两个地方各出现一次。
        //
        // 置顶排序只在**主线**这一份名单里做（分支视图按树画，不掺置顶）。
        // 性能探针：`NOUS_PERF_SESSIONS=500` 时**只在渲染这一帧**把名单换成 500 条假行。
        // 不改状态 —— 改了会被轮询冲掉，而且假 id 会漏到点击里（`fake()` 说明写在那儿）。
        let fake: Vec<Session> = match crate::perf::rows() {
            Some(n) => crate::perf::fake(&self.sessions, n),
            None => Vec::new(),
        };
        let rows_of: &[Session] = if fake.is_empty() { &self.sessions } else { &fake };
        let mainline: Vec<&Session> = rows_of
            .iter()
            .filter(|s| s.parent.is_none())
            .collect();
        let in_order: Vec<i64> = mainline.iter().map(|s| s.id).collect();
        let ordered: Vec<&Session> = order_ids(&in_order, &self.pins)
            .into_iter()
            .filter_map(|id| mainline.iter().find(|s| s.id == id).copied())
            .collect();
        let q = self.query(cx);
        // 计数：不搜索报总数，搜索时报「命中 / 总数」。命中用 `search::hit` ——
        // 跟列表同一个口径，不另算一遍（两个口径迟早会不一致）。
        let total = mainline.len();
        let hits = if q.is_empty() {
            total
        } else {
            mainline
                .iter()
                .filter(|s| crate::search::hit(s, &q).is_some())
                .count()
        };
        let mut index = ListIndex::default();
        let t_build = std::time::Instant::now();
        let rows: Vec<AnyElement> = if q.is_empty() {
            // 没在搜：老样子。**一行都不动** —— 搜索不能把常态列表的顺序改了。
            ordered
                .iter()
                .enumerate()
                .map(|(slot, s)| {
                    index.push(s.id, slot);
                    self.session_row(s, &q, cx)
                })
                .collect()
        } else {
            self.search_rows(&ordered, &q, &mut index, cx)
        };
        // 量「这一帧构建了多少行的元素树」。注意这只是 CPU 那一半：布局和绘制在 GPUI 里
        // 另算，但列表行是纯文本 + 几个色块，元素树构建就是主成本。这条数一超标，
        // 剩下两半就不用量了。
        if !crate::perf::rows().is_none() {
            crate::perf::note(rows.len(), t_build.elapsed());
        }
        // 键盘导航跟着**这一帧真的画出来的东西**走：搜索分组、过滤、排序全已经反映在这里。
        // 每帧重算一份比在按键时另算一遍便宜得多（149 个 i64），也不会两边漂。
        *self.list_index.borrow_mut() = index;
        div()
            .flex()
            .flex_col()
            .w(px(t().list_w))
            .h_full()
            // `relative`：`＋` 菜单里「从模板起」那张清单绝对定位在这一列里
            // （见 `templates::preset_pick_overlay`）。
            .relative()
            .bg(rgb(t().p.list_bg))
            .child(
                // 顶部就一行：搜索框（计数内嵌右端）+ 一颗 `＋`。
                // 「NousDesk」那行删掉了 —— 四个不带任何操作的字白占 30px；新建入口也从
                // 一行文字缩成图标，点开是菜单（见 `render_new_chat_button`）。
                div()
                    .px(t().d(12.))
                    .pt(t().d(12.))
                    .pb(t().d(8.))
                    .flex()
                    .items_center()
                    .gap(t().d(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .child(self.render_search_box(&q, total, hits)),
                    )
                    .child(self.render_new_chat_button(cx)),
            )
            // 搜索框下面那一行：四颗图标按钮。
            .child(self.render_list_actions())
            // 连引擎中 / 连不上才占一行；正常时这行根本不存在（计数已经进了搜索框）。
            .children(
                self.status_line(cx)
                    .map(|s| div().px(t().d(12.)).pb(t().d(6.)).child(s)),
            )
            .child(
                div()
                    .id("session-scroll-area")
                    .relative()
                    .flex_1()
                    // `min_h(0)`：flex 项默认 `min-height: auto`，不加这行这个「视口」
                    // 会被内容撑到真实几万像素高，永远不需要滚（滚动条也就不会出现）。
                    .min_h(t().d(0.))
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        this.bar_hover(Bar::List, *hovered, cx)
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .size_full()
                            .id("session-scroll")
                            .overflow_y_scroll()
                            .track_scroll(&self.list_scroll)
                            // 三种「这一列为什么是空的」分开说：一条都没有 ≠ 筛没了 ≠ 还没拉到。
                            .children(if rows.is_empty() {
                                let phase = if self.loading {
                                    crate::states::Phase::loading("正在等引擎回会话清单")
                                } else if total == 0 {
                                    crate::states::Phase::empty(
                                        "一条会话都还没有",
                                        Some("点右上那颗 ＋ 建第一条"),
                                    )
                                } else {
                                    crate::states::Phase::empty(
                                        format!("「{q}」没有命中"),
                                        Some(format!("清掉搜索词，{total} 条都在")),
                                    )
                                };
                                vec![crate::states::inline(phase)]
                            } else {
                                rows
                            }),
                    )
                    .child(scrollbar::overlay(
                        "session-scrollbar",
                        &self.list_scroll,
                        self.bar(Bar::List).0,
                        self.bar(Bar::List).1,
                    )),
            )
            // 「从模板起」的模板清单：盖在列表上、压在这一列里，不铺到整窗。
            .children(self.preset_pick_overlay(cx))
            .into_any_element()
    }

    /// 聊天区：9 号方案的短主视图（最近 `KEEP` 条，可往上展开）。目录列由 `render()` 插在它左边。
    fn render_chat(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport_w = window.viewport_size().width.as_f32();
        // 窄窗（< 960）时顶栏要收着点：副标题和会话摘要 chip 一起塞，
        // 640 宽会把右边那颗按钮裁掉一半（截图里只剩半个字）。
        let narrow = viewport_w < NAV_COLUMN_MIN_W;
        // 会话页的弹层跟盘面共用同一套（`board_sheet`）。但**右格宽度不一样**：
        // 会话页比盘面多一栏「你问过的」目录（`nav_ui::NAV_W`），`pane_width` 没算它
        // —— 不扣掉的话弹层会按盘面的宽度居中，整块偏到右边去。
        // 这一列被折叠（或窄窗本来就不画）时就不能扣：否则弹层会缩成一条、偏左。
        let column_drawn = nav_column_shown(viewport_w, self.nav_folded);
        let mut m = crate::board_art::M::new(window.viewport_size(), self.tab);
        if column_drawn {
            m.w = (m.w - crate::nav_ui::NAV_W).max(1.);
        }
        let Some(id) = self.selected else {
            // 空态全 app 一个画法（`states`）：一句为什么 + 下一步，不居中、不铺满。
            return crate::states::view(
                crate::states::Phase::empty(
                    "还没选会话",
                    Some(if self.sessions.is_empty() {
                        "左栏一条都还没有 —— 点那颗 ＋ 建第一条"
                    } else {
                        "左栏点一条，或者按 ↑ ↓ 在列表里走"
                    }),
                ),
                None,
            )
            .into_any_element();
        };

        let session = self.sessions.iter().find(|s| s.id == id);
        let title = session
            .map(|s| s.name.clone())
            .unwrap_or_else(|| format!("会话 {id}"));
        // 顶栏那行「它带什么」。盘面上选的东西进会话之后就在这儿落脚 —— 否则
        // 四张卡看起来只是建会话时的一次性表单。
        let brief = session.map(brief_of).unwrap_or_default();

        // 9 号方案：主视图只留最近 KEEP 条。`nav.main_from` 被目录里点旧轮、
        // 点「更早的 N 条」、或被分页前插向上扩到 0 时才会变长（#100 修订：旧页
        // 拉回来要能往上读），顶栏给一颗「收起」把它还原。
        let from = self.nav.from_of(self.entries.len());
        let older = from;
        let short = self.nav.is_short(self.entries.len());

        let status: Vec<AnyElement> = if self.entries_loading {
            vec![
                div()
                    .p(t().d(12.))
                    .text_size(t().fs(12.))
                    .child("拉历史中…")
                    .into_any_element(),
            ]
        } else if let Some(e) = &self.entries_error {
            vec![
                div()
                    .p(t().d(12.))
                    .text_size(t().fs(12.))
                    .text_color(rgb(t().p.danger))
                    .child(format!("拉历史失败：{e}"))
                    .into_any_element(),
            ]
        } else if self.entries.is_empty() && self.inherited.is_none() {
            vec![
                div()
                    .p(t().d(12.))
                    .text_size(t().fs(12.))
                    .child("还没消息，先从模板开一条。")
                    .into_any_element(),
            ]
        } else {
            vec![]
        };

        // 主视图的气泡。前面挂「更早 N 条」入口（9 号方案的那扇门）。
        let mut main_rows: Vec<AnyElement> = Vec::new();
        if older > 0 && status.is_empty() {
            main_rows.push(crate::nav_ui::more_bar(older, cx));
            main_rows.push(
                div()
                    .mb(t().d(12.))
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.faint))
                    .child("下面是最近几轮 · 往上滚或点上面的条展开更早的")
                    .into_any_element(),
            );
        }
        // Desk fork：这条是分支会话 → 先把「分叉自谁 / 到第几条」和继承段画出来，
        // 再画本分支自己的。继承段只读、不进 `self.entries`（不参与分页与排除投影）。
        if let Some(inherited) = self.inherited.clone() {
            main_rows.extend(self.nav_rows(&inherited.entries, true, false, m.w, cx));
            main_rows.push(fork_divider(inherited.at));
        }
        main_rows.extend(status);
        if self.entries.len() > from {
            main_rows.extend(self.nav_rows(&self.entries[from..], true, true, m.w, cx));
        }

        div()
            // 弹层（「这个会话带什么」）按右格坐标 absolute 定位，得有个定位祖先。
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            // `min_w(0)` 不能省：flex 项默认 `min-width: auto`，历史里只要有一条
            // 折不开的长行（工具输出整段），这块就被撑得比窗口还宽（坑.md 16）。
            .min_w(t().d(0.))
            .h_full()
            .bg(rgb(t().p.chat_bg))
            .child(
                div()
                    .flex()
                    .h(t().d(48.))
                    .w_full()
                    .flex_none()
                    .items_center()
                    .gap(t().d(9.))
                    .px(t().d(12.))
                    .bg(rgb(t().p.list_bg))
                    // 目录列折叠后，聊天区顶栏最左边就是它的「再打开」入口 —— 位置
                    // 就是那一列原来占的左缘（demo 方案 1）。窗口本来就放不下这一列时
                    // 不画，否则点了只会撞回 960 那道闸。
                    .children(nav_expand_shown(viewport_w, self.nav_folded).then(|| {
                        crate::nav_ui::expand_button(cx)
                    }))
                    // 头像：透明人物，宽 22（取源 44），高按比例。
                    .child(self.head_avatar(id))
                    .child(div().flex_none().truncate().child(title))
                    .children((!narrow).then(|| {
                        div()
                            .id(ElementId::Name("chat-brief".into()))
                            .flex_none()
                            .max_w(t().d(300.))
                            .truncate()
                            .px(t().d(6.))
                            .py(t().d(2.))
                            .rounded(t().r(5.))
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.muted))
                            .hover(|s| {
                                s.bg(rgb(t().p.surface)).text_color(rgb(t().p.text))
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.open_session_sheet(id, cx);
                            }))
                            // 什么都没配也要有个入口：不然「加个模板」找不到地方。
                            .child(if brief.is_empty() {
                                "配置 ›".to_string()
                            } else {
                                brief
                            })
                    }))
                    .children((!narrow).then(|| {
                        div()
                            .flex_none()
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.muted))
                            .child({
                                // 继承段（父会话到分叉点为止）也算「看的这些条」，
                                // 否则分支会话自己 0 条时会写「最近 0 条」。
                                let inherited = self
                                    .inherited
                                    .as_ref()
                                    .map(|inh| inh.entries.len())
                                    .unwrap_or(0);
                                let shown = self.entries.len() - from + inherited;
                                if short {
                                    format!("主视图最近 {shown} 条")
                                } else {
                                    format!("已展开 {shown} 条")
                                }
                            })
                    }))
                    .child(div().flex_1())
                    // 静默重试的唯一文字信号（demo 04-B）：退避期间这里亮一颗「↻」；
                    // 重试成功，用户只看见这一下和发送键那一次脉冲。红条不出来。
                    .children(self.retry.active().then(|| {
                        div()
                            .id("retry-indicator")
                            .flex_none()
                            .px(t().d(6.))
                            .py(t().d(2.))
                            .rounded(t().r(5.))
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.warn))
                            .child("↻ 重试中")
                    }))
                    // 分支：分叉树唯一的入口。激活时变绿。
                    .child(self.branch_button(id, cx))
                    // Desk-A5（#84）：页头状态 chip（demo 方案 11 的 `hchip`）——
                    // 滚到哪儿都看得见「这一轮现在是什么相位」。
                    .children(self.stop_chip())
                    // Desk-A5（#84）：运行台账的入口（demo 方案 11 的「运行台账 ⌘.」）。
                    // 有可停对象才在场 —— 空表不开一颗永远空的按钮。
                    .children(self.ledger_entry(cx))
                    // 发件箱（Desk#60 · demo 03-B 方案 B）：状态区一行 + 一颗「发件箱 N」。
                    // 队列空时两样都不画 —— 一个永远空的按钮只会占地方。
                    // 只在**离线**时出这一行（「离线 · 已进发件箱 N」）。在线时队列里还有货
                    // 说明刚才补发没成，那颗「发件箱 N」按钮自己就报了数，不再说第二遍。
                    .children(
                        (!self.link.is_online())
                            .then(|| crate::outbox::status_text(false, self.outbox.len()))
                            .flatten()
                            .map(|text| {
                                div()
                                    .id("outbox-status")
                                    .flex_none()
                                    .px(t().d(4.))
                                    .text_size(t().fs(11.))
                                    .text_color(rgb(t().p.warn))
                                    .child(text)
                            }),
                    )
                    .children((!self.outbox.is_empty()).then(|| {
                        crate::outbox::header_button(self.outbox.len(), self.outbox_open, {
                            cx.listener(|this, _: &ClickEvent, _, cx| this.outbox_toggle(cx))
                        })
                    }))
                    .children((!short).then(|| crate::nav_ui::collapse_button(cx))),
            )
            // 连接状态条（Desk#62 · demo 05-B 方案 B）：标题栏**下面**整条，
            // 只在「断了 / 刚回来」时在场。红条带倒计时 +「立即重试」，绿条一闪即隐。
            // 为什么占一整行而不是标题栏里一颗圆点（那是方案 A）：断线是「此刻不能用」
            // 这件事，得占一整行才不会被扫过去，还要放得下倒计时和立即重试。
            .children(
                crate::link_bar::bar(&self.link, self.link_flash.is_some())
                    .map(|bar| crate::link_bar::render(bar, cx)),
            )
            // Desk fork：分支会话顶上常驻「分叉自 …」——它是上下文，不是内容，
            // 放滚动区里会被几百条历史埋掉（真机第一次验就是这样）。
            .children(
                self.inherited
                    .as_ref()
                    .map(|inherited| self.inherited_bar(inherited)),
            )
            .child(
                div()
                    // `on_hover` 挂在 `Stateful` 上，所以这里先给个 id。
                    .id("chat-scroll-area")
                    .relative()
                    .flex_1()
                    // 鼠标在这块内容上 → 滚动条出现（demo 的 3 号：平时一条线都没有）。
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        this.bar_hover(Bar::Chat, *hovered, cx)
                    }))
                    // demo 方案 11：点「这一栏以外」收起 —— 台账 / 范围展开都收，
                    // 不用去戳 Sheet 右上那颗 ✕。
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        let mut changed = this.ledger_open;
                        this.ledger_open = false;
                        if this.stop_scope_open {
                            this.stop_scope_open = false;
                            changed = true;
                        }
                        if changed {
                            cx.notify();
                        }
                    }))
                    .min_w(t().d(0.))
                    // 竖版的 `min_w(0)`：不加它这个「视口」会被内容撑到十几万像素高。
                    .min_h(t().d(0.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .size_full()
                            .id("chat-scroll")
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .on_scroll(cx.listener(|this, _e: &ScrollEvent, _, cx| {
                                // Desk#100：先看要不要拉更早的一页（它可能前插 / 挪下标），
                                // 再让目录对一次「我正在读哪一轮」。
                                this.paging_scroll(cx);
                                this.nav_spy(cx);
                            }))
                            .py(t().d(8.))
                            .children(main_rows)
                            // Desk-A5（#84）：排队输入（demo 的 `.p11-q`）——
                            // 停下之后每条去哪，停止前就能看见。
                            .children(self.stop_queue_panel())
                            // Desk-A5（#84）：停止收场的证据行（demo 方案 11 的 `.cut` +
                            // `.p11-ev`）——半截已落库、run 已离场、回执只代表送达。
                            .children(self.stop_evidence()),
                    )
                    .child(scrollbar::overlay(
                        "chat-scrollbar",
                        &self.scroll,
                        self.bar(Bar::Chat).0,
                        self.bar(Bar::Chat).1,
                    ))
                    // 发件箱抽屉：只盖聊天区（输入区还能用），版式全在 `outbox.rs`。
                    .children(self.outbox_overlay(window, cx))
                    // Desk-A4（demo 07）：忙时投递面板盖在最上层 —— 它是「这一句去哪儿」
                    // 的最后一步，不能被底下的东西抢焦点。遮罩只盖聊天区，四栏仍在（D4）。
                    .children(self.delivery_overlay(window, cx))
                    // Desk-A2（#81）窄态：点一块看完整明细（demo 方案 B 的浮层）。
                    .children(self.tool_detail_overlay(cx))
                    // Desk fork：从某次调用开分支的确认面板（居中弹窗，盖在最上面）。
                    .children(self.fork_overlay(window, cx)),
            )
            // Desk-A5（#84）：范围摘要行（demo 的「范围先行」）。常驻一行；
            // 点开才是三段归属（这一轮 / 跑完之后 / 后台常驻 / 排队输入）。
            .children(self.stop_scope_bar(cx))
            // 这一轮的失败就地显示：红条 + 重试 + 收起。不占左栏那条「连不上引擎」的通道。
            // 按钮左锚、文字放最后（GPUI 里长文字会把它右边的东西顶出屏幕）。
            // Desk-A5：**停止失败不走这条红条** —— 502 由冻结卡接管、平时由键下那行小字
            // 说明；同一个失败不叠两层错误面（`TurnError::Stop` 仍留着给卡片取原文）。
            .when_some(
                self.turn_error.clone().filter(|error| {
                    !matches!(error, TurnError::Stop(_))
                }),
                |el, error| {
                let (message, is_stop) = match error {
                    TurnError::Message(m) => (m, false),
                    TurnError::Stop(m) => (m, true),
                };
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(t().d(8.))
                        .w_full()
                        .px(t().d(12.))
                        .py(t().d(8.))
                        .bg(rgb(t().p.danger_soft))
                        .border_t(t().d(1.))
                        .border_color(rgb(t().p.danger_soft))
                        .child(
                            div()
                                .id("turn-error-retry")
                                .flex_shrink_0()
                                .px(t().d(10.))
                                .py(t().d(4.))
                                .rounded(t().r(4.))
                                .bg(rgb(t().p.danger_fg))
                                .text_size(t().fs(12.))
                                .text_color(rgb(t().p.on_accent))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    if is_stop {
                                        this.stop_generation(cx)
                                    } else {
                                        this.retry_last(window, cx)
                                    }
                                }))
                                .child("重 试"),
                        )
                        .child(
                            div()
                                .id("turn-error-dismiss")
                                .flex_shrink_0()
                                .px(t().d(6.))
                                .py(t().d(4.))
                                .text_size(t().fs(12.))
                                .text_color(rgb(t().p.danger_fg))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
                                    this.turn_error = None;
                                    cx.notify();
                                }))
                                .child("收起"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(t().d(0.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(t().fs(12.))
                                .text_color(rgb(t().p.danger_fg))
                                .child(short_text(&message, 90)),
                        ),
                )
            })
            .child({
                // 面板在场时发送键是灰的：这时回车归面板，点它也不该发出 `/deep`。
                let can_send = !self.slash_visible(cx)
                    && !self.input.read(cx).value().trim().is_empty();
                let (hint_tone, hint) = self.stop_hint();
                // 点输入区也算「点这一栏以外」：收起台账 / 范围展开（输入本身不受影响）。
                let close_overlays = cx.listener(|this, _: &ClickEvent, _, cx| {
                    let mut changed = this.ledger_open;
                    this.ledger_open = false;
                    if this.stop_scope_open {
                        this.stop_scope_open = false;
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                });
                div()
                    .id("composer-wrap")
                    .flex_none()
                    .w_full()
                    // 点输入区也算「点这一栏以外」：收起台账 / 范围展开（输入本身不受影响）。
                    .on_click(close_overlays)
                    .child(crate::composer::render(
                &self.input,
                crate::composer::State {
                    streaming: self.streaming,
                    // 面板在场时发送键是灰的：这时回车归面板，点它也不该发出 `/deep`。
                    can_send: !self.slash_visible(cx)
                        && !self.input.read(cx).value().trim().is_empty(),
                    // 忙时「追问」那颗（demo 07）：能力门亮着且有字才画。
                    can_follow_up: self.streaming
                        && !self.slash_visible(cx)
                        && !self.input.read(cx).value().trim().is_empty()
                        && self
                            .disabled_reason(crate::capability::Feature::FollowUp)
                            .is_none(),
                    // 门没开就把引擎那句原话摆在键位旁，不给一个按不动的假键。
                    follow_up_reason: self
                        .disabled_reason(crate::capability::Feature::FollowUp),
                    // 静默重试期间每重试一次闪一下（demo 04-B）：0 = 不闪。
                    pulse: self.retry.attempt(),
                    // Desk-A5：键的五态 + 锁输入 + 键下那行小字（都由 `stop_state` 派生）。
                    stop: crate::composer::Stop {
                        key: crate::stop_state::KeyView::of(
                            self.stop,
                            self.run_live || self.streaming,
                            can_send,
                            self.stop_elapsed(),
                        ),
                        locks_input: self.stop.locks_input(),
                        hint,
                        hint_tone,
                    },
                },
                self.composer_hint,
                self.composer_hover,
                cx.listener(|this, hovered: &bool, _, cx| this.composer_hover(*hovered, cx)),
                &self.composer_scroll,
                self.bar(Bar::Composer),
                cx.listener(|this, hovered: &bool, _, cx| {
                    this.bar_hover(Bar::Composer, *hovered, cx)
                }),
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.send(window, cx);
                }),
                cx.listener(|this, _: &ClickEvent, _window, cx| this.stop_generation(cx)),
                // 忙时那颗「追问」：和 `Ctrl ⏎` 同一条路（一句直发 followUp）。
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.send_follow_up(window, cx);
                }),
                self.slash_panel(cx),
                // Desk-A7（#86）方案 20：压缩卡（与输入卡同一组、7px 缝）。
                self.compaction_card(cx),
                &self.compaction_anchor,
                // 工具行的三样注入件（设置 / 草稿历史 / 长粘贴钩子）打成一包，
                // `render` 不再收 14 个散参数。
                crate::composer::Tools {
                    first_tool: self.cfg_first_tool(cx),
                    // 02-C：「草稿历史」那颗（跟设置同一套注入方式，composer 不持状态）。
                    draft_tool: self.drafts_tool(cx),
                    // Desk-A4：「这条话去哪儿」。**不看忙闲** —— 点它就开面板。
                    deliver_tool: self.deliver_tool(cx),
                    paste: crate::composer::Paste {
                        bar: self.paste_bar(cx),
                        on_paste: {
                            let me = cx.entity();
                            std::rc::Rc::new(
                                move |item: &gpui::ClipboardItem,
                                      _window: &mut Window,
                                      cx: &mut App| {
                                    me.update(cx, |this, cx| this.on_paste(item, cx))
                                },
                            )
                        },
                    },
                },
            ))
            })
            // 「这个会话带什么」那张弹层：跟盘面同一个 `board_sheet`，只是目标不同。
            .children(self.board_sheet(&m, cx))
            // Desk-A5（#84）：二级台账（demo 方案 11 的 08）与失败冻结卡。
            // 都排在后面画：GPUI 是后者盖前者（台账盖聊天区、失败卡盖整块）。
            .children(self.run_ledger(cx))
            .children(self.stop_failed_card(cx))
            .into_any_element()
    }

    /// SSE 连上了（Desk#62）：状态机记 `Online`、次数清零；**重连回来**就闪一条绿。
    ///
    /// 返回 `false` = 连的这段时间里会话已经换掉 —— 这一圈该退场，别去写别人的状态。
    fn link_up(
        &mut self,
        id: i64,
        rtt: Option<Duration>,
        now: Duration,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.stream_for != Some(id) {
            return false;
        }
        // 是不是「从不在线 → 在线」的那一次跃迁：**发件箱只在这一次补发**（Desk#60）。
        // 包括进程重启后第一次连上（盘上读回来的队列就是靠这一下送出去的）。
        let was_online = self.link.is_online();
        if self.link.on_connected(rtt, now) {
            log::info!("SSE 重连回来：会话 {id}（连上时刻 {now:?}）");
            self.flash_link(cx);
        }
        if !was_online {
            self.flush_outbox(cx);
        }
        cx.notify();
        true
    }

    // ── Desk-A5（#84 · demo 方案 11「缝合」）：摘要行 / 三段归属 / 台账 / 失败卡 ──
    //
    // 四个块的**文案与色调**都从 `stop_state` 的纯函数派生（`summary` / `KeyView`），
    // 这里只摆位置、挂回调；不再自己 match 状态写第二份文案。

    /// 6px 的语义圆点（摘要行 / 台账 / 失败卡共用）。
    fn stop_dot(tone: crate::stop_state::Tone) -> AnyElement {
        div()
            .flex_none()
            .w(px(6.))
            .h(px(6.))
            .rounded_full()
            .bg(rgb(crate::theme::tone_color(tone)))
            .into_any_element()
    }

    /// 收尾计时（`收尾 0:12`）的取值：只有请求中 / 收尾中才有时钟。
    fn stop_elapsed(&self) -> Option<Duration> {
        self.stop_began
            .filter(|_| self.stop.locks_input())
            .map(|start| start.elapsed())
    }

    /// 页头状态 chip（demo 方案 11 的 `hchip`）：相位 + 收尾计时。
    ///
    /// 没在跑、也没停止过程时**不画** —— 一个永远写着「可停止」的 chip 只是噪音。
    fn stop_chip(&self) -> Option<AnyElement> {
        use crate::stop_state::{StopState, Tone};
        let elapsed = self.stop_elapsed();
        let (tone, text) = match self.stop {
            StopState::Idle if !self.run_live && !self.streaming => return None,
            StopState::Idle => (Tone::Warn, "可停止".to_string()),
            StopState::Requesting => (Tone::Warn, "请求中".to_string()),
            StopState::Settling => (
                Tone::Warn,
                format!(
                    "收尾 {}",
                    crate::stop_state::clock(elapsed.unwrap_or_default())
                ),
            ),
            StopState::Stopped => (Tone::Ok, "已停止".to_string()),
            StopState::Failed => (Tone::Bad, "停止失败".to_string()),
            StopState::Continuing => (Tone::Warn, "继续跑".to_string()),
        };
        // demo 的 `.hchip` 默认文字是 text2（只有 `.live/.ok/.bad` 才上色）——
        // 空闲态的 dot 是 warn，但文字别跟着喊。
        let text_color = if matches!(self.stop, StopState::Idle) {
            t().p.text_2
        } else {
            crate::theme::tone_color(tone)
        };
        Some(
            div()
                .id("stop-chip")
                .flex_none()
                .flex()
                .items_center()
                .gap(px(5.))
                .h(px(20.))
                .px(px(7.))
                .rounded(t().r(4.))
                .border(t().d(1.))
                .border_color(rgb(t().p.line))
                .text_size(t().fs(11.))
                .text_color(rgb(text_color))
                .child(Self::stop_dot(tone))
                .child(text)
                .into_any_element(),
        )
    }

    /// 停止收场的两行证据（demo 方案 11 的 `.cut` + `.p11-ev`）：
    /// 半截已落库（停止不清聊天）+ run 离场（回执只代表送达）。
    ///
    /// 只在 durable 终态（`Stopped`）出现；`stop_scope` 在这一态被**保留**，
    /// 所以离场的是哪条 run 写得出来（不靠猜）。
    fn stop_evidence(&self) -> Option<AnyElement> {
        use crate::stop_state::Tone;
        if !matches!(self.stop, crate::stop_state::StopState::Stopped) {
            return None;
        }
        let mut lines: Vec<String> = Vec::new();
        if self.stop_partial > 0 {
            lines.push(format!(
                "半截 {} 字 · 已落库为 pi.assistant（停止不清聊天）",
                self.stop_partial
            ));
        }
        let run = self
            .stop_scope
            .run_id
            .map(|id| format!("run {id} 离场 · "))
            .unwrap_or_default();
        lines.push(format!("{run}回执只代表送达 · 下一句可以直接发"));
        Some(
            div()
                .flex()
                .items_start()
                .gap(px(6.))
                .mt(px(2.))
                .px(t().d(12.))
                .py(px(5.))
                .child(Self::stop_dot(Tone::Ok))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(t().fs(10.))
                        .text_color(rgb(t().p.text_2))
                        .child(lines.join(" · ")),
                )
                .into_any_element(),
        )
    }

    /// 排队输入面板（demo 方案 11 的 `.p11-q`）：停下之后去哪，
    /// 由每条自己的 `onAbort` 决定；结算后原地标「已撤回 / 保留」。
    ///
    /// 队列空时不画 —— 这一段只在真的排了东西时才有意义。
    fn stop_queue_panel(&self) -> Option<AnyElement> {
        use crate::stop_state::{StopState, Tone};
        let queue = &self.stop_scope.queue;
        if queue.is_empty() {
            return None;
        }
        let settled = matches!(
            self.stop,
            StopState::Requesting | StopState::Settling | StopState::Stopped
        );
        let mut rows: Vec<AnyElement> = Vec::new();
        for line in queue {
            let outcome = if settled {
                if line.keep {
                    "保留 · 下一轮作答，不重复气泡"
                } else {
                    "已撤回 · 不进下一轮"
                }
            } else if line.keep {
                "keep"
            } else {
                "withdraw"
            };
            let body_tone = if settled && !line.keep {
                Tone::Gray
            } else {
                Tone::Neutral
            };
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .py(px(2.))
                    .text_size(t().fs(10.))
                    .text_color(rgb(t().p.text_2))
                    .child(
                        div()
                            .flex_none()
                            .w(px(52.))
                            .font_family(t().mono)
                            .text_color(rgb(t().p.muted))
                            .child(line.mode.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(rgb(crate::theme::tone_color(body_tone)))
                            .child(line.text.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(t().mono)
                            .px(px(4.))
                            .rounded(t().r(3.))
                            .border(t().d(1.))
                            .border_color(rgb(if line.keep {
                                t().p.accent
                            } else {
                                t().p.line
                            }))
                            .text_color(rgb(if line.keep {
                                t().p.accent_fg
                            } else {
                                t().p.muted
                            }))
                            .child(line.policy()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(rgb(if settled {
                                t().p.text_2
                            } else {
                                t().p.muted
                            }))
                            .child(outcome),
                    )
                    .into_any_element(),
            );
        }
        Some(
            div()
                .ml(px(33.))
                .mr(t().d(12.))
                .max_w(t().d(560.))
                .mb(px(4.))
                .border(t().d(1.))
                .border_color(rgb(t().p.line_strong))
                .border_dashed()
                .rounded(t().r(7.))
                .bg(rgb(t().p.panel))
                .px(px(8.))
                .py(px(5.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(t().fs(10.))
                        .text_color(rgb(t().p.text_2))
                        .child(format!("排队输入 {} 条", queue.len()))
                        .child(
                            div()
                                .text_color(rgb(t().p.muted))
                                .child("停下之后去哪，由每条自己的 onAbort 决定"),
                        ),
                )
                .children(rows)
                .into_any_element(),
        )
    }

    /// 顶部「运行台账 ⌘.」入口：有可看的东西才在场（空表不开一个永远空的按钮）。
    fn ledger_entry(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // 有可看的东西才在场：范围 / 停止过程，或**这一轮在跑但基线还没同步**
        // （后者进去是一行「范围待同步」—— 比一颗不出现的入口更诚实）。
        if self.stop_scope.is_empty()
            && matches!(self.stop, crate::stop_state::StopState::Idle)
            && !self.run_live
            && !self.streaming
        {
            return None;
        }
        Some(
            div()
                .id("run-ledger-entry")
                .flex_none()
                .flex()
                .items_center()
                .gap(px(5.))
                .h(px(24.))
                .px(px(9.))
                .rounded(t().r(4.))
                .border(t().d(1.))
                .border_color(rgb(t().p.line))
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.text_2))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(t().p.surface)))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_ledger(cx)))
                .child("运行台账")
                .child(
                    div()
                        .font_family(t().mono)
                        .text_size(t().fs(10.))
                        .text_color(rgb(t().p.faint))
                        .border(t().d(1.))
                        .border_color(rgb(t().p.line))
                        .rounded(t().r(3.))
                        .px(px(3.))
                        .child("⌘."),
                )
                .into_any_element(),
        )
    }

    /// 范围摘要行（demo 的「范围先行」）：常驻一行，点开才是三段归属。
    fn stop_scope_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (tone, text) =
            crate::stop_state::summary(&self.stop_scope, self.stop, self.run_live || self.streaming);
        if self.stop_scope.is_empty()
            && matches!(self.stop, crate::stop_state::StopState::Idle)
            && !self.run_live
            && !self.streaming
        {
            return None;
        }
        let mut column = div()
            .flex_none()
            .flex()
            .flex_col()
            .mx(t().d(16.))
            .mb(t().d(6.))
            .child(
                div()
                    .id("stop-scope-summary")
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(9.))
                    .py(px(5.))
                    .rounded(t().r(6.))
                    .bg(rgb(t().p.panel))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line_soft))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(t().p.hover)).border_color(rgb(t().p.line)))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.stop_scope_toggle(cx)))
                    .child(Self::stop_dot(tone))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(t().fs(12.))
                            // demo 的 `.p11-sum` 文字是 text2，**只有圆点**带语义色
                            // （warn/ok/bad 喊在 dot 上，别让整行都在喊）。
                            .text_color(rgb(t().p.text_2))
                            .child(text),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(t().fs(9.))
                            .text_color(rgb(t().p.muted))
                            .child(if self.stop_scope_open { "▾" } else { "▸" }),
                    ),
            );
        if self.stop_scope_open {
            column = column.child(self.stop_groups(cx));
        }
        Some(column.into_any_element())
    }

    /// 三段归属（demo 的 09 折叠）：这一轮 / 跑完之后 / 后台常驻 / 排队输入。
    /// 收起时只占摘要那一行；展开上限 296px、内部滚动（不把聊天区顶成零）。
    fn stop_groups(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::stop_state::{StopState, Tone};
        let scope = &self.stop_scope;
        let elapsed = self.stop_elapsed();
        let settled = matches!(
            self.stop,
            StopState::Requesting | StopState::Settling | StopState::Stopped
        );
        let mut groups = div()
            .id("stop-groups")
            .mt(px(4.))
            .flex()
            .flex_col()
            .border(t().d(1.))
            .border_color(rgb(t().p.line))
            .rounded(t().r(8.))
            .bg(rgb(t().p.panel))
            .max_h(px(296.))
            .overflow_y_scroll();

        let has_any = !scope.is_empty();
        // ── g1：这一轮（run） ──
        if scope.run_id.is_some() || !matches!(self.stop, StopState::Idle) {
            let (tone, status, act) = match self.stop {
                StopState::Requesting => (Tone::Warn, "请求已发出".to_string(), "已发"),
                StopState::Settling => (
                    Tone::Warn,
                    format!("收尾中 {}", crate::stop_state::clock(elapsed.unwrap_or_default())),
                    "等终态",
                ),
                StopState::Stopped => (Tone::Ok, "已停止 · run 离场".to_string(), "—"),
                StopState::Failed => (Tone::Bad, "停止没送达".to_string(), "重试"),
                StopState::Continuing => (Tone::Warn, "继续跑".to_string(), "停止"),
                StopState::Idle => (Tone::Warn, "可停止".to_string(), "停止"),
            };
            let stop_here = act == "停止" || act == "重试";
            groups = groups.child(Self::stop_group(
                t().p.accent,
                Self::stop_group_head(
                    "stop-g1-act",
                    None,
                    "这一轮",
                    scope.run_id.map(|id| format!("run {id}")),
                    (tone, status),
                    act,
                    stop_here.then(|| {
                        Box::new(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.stop_generation(cx)
                        })) as ClickHandler
                    }),
                ),
                vec![
                    Self::stop_row(
                        "范围",
                        format!(
                            "run {} + 它的 run.afterRun 列；范围由引擎回答，Desk 不遍历父子。",
                            scope
                                .run_id
                                .map(|id| id.to_string())
                                .unwrap_or_else(|| "—".into())
                        ),
                        Tone::Neutral,
                    ),
                    Self::stop_note(format!(
                        "半截 {} 字已落库 · 停止不清聊天 · 重复点击不产生新语义。",
                        self.stop_partial
                    )),
                ],
            ));
        }

        // ── g2：跑完之后（run.afterRun，随这一轮） ──
        if !scope.after_run_lines.is_empty() {
            let mut body: Vec<AnyElement> = Vec::new();
            for line in &scope.after_run_lines {
                body.push(Self::stop_row(
                    &line.id.to_string(),
                    format!(
                        "{}{}",
                        line.detail(),
                        if line.kind.contains("afterRun") {
                            "；答已落库、会话仍忙。same Stop 会连它一起停，不单独发一次 abort。"
                        } else {
                            ""
                        }
                    ),
                    Tone::Neutral,
                ));
            }
            groups = groups.child(Self::stop_group(
                t().p.warn,
                Self::stop_group_head(
                    "stop-g2-act",
                    Some("▾"),
                    "跑完之后",
                    Some(
                        scope
                            .after_run_lines
                            .iter()
                            .map(|line| format!("task {} · {}", line.id, line.kind))
                            .collect::<Vec<_>>()
                            .join(" / "),
                    ),
                    (Tone::Warn, "随这一轮".to_string()),
                    "随 run",
                    None,
                ),
                body,
            ));
        }

        // ── g3：后台常驻（停不了；灰行自带理由） ──
        if !scope.background.is_empty() {
            let abort = self
                .caps
                .as_ref()
                .is_some_and(crate::capability::background_tasks_abort_enabled);
            let mut body: Vec<AnyElement> = scope
                .background
                .iter()
                .map(|line| {
                    Self::stop_row(&line.id.to_string(), line.detail(), Tone::Gray)
                })
                .collect();
            body.push(Self::stop_why(if abort {
                "引擎声明 backgroundTasks.abort = true，但单独停止的端点还没接线；这一轮只随 run 停。"
            } else {
                "灰的判据：backgroundTasks.abort = false —— 看得见、投得进，不等于停得掉。"
            }));
            groups = groups.child(Self::stop_group(
                t().p.disabled,
                Self::stop_group_head(
                    "stop-g3-act",
                    Some("⌑"),
                    "后台常驻",
                    Some(
                        scope
                            .background
                            .iter()
                            .map(|line| format!("task {}", line.id))
                            .collect::<Vec<_>>()
                            .join(" / "),
                    ),
                    (Tone::Gray, "停不了".to_string()),
                    "—",
                    None,
                ),
                body,
            ));
        }

        // ── g4：排队输入（pi.inbox；withdraw / keep 两条结果） ──
        if !scope.queue.is_empty() {
            let mut body: Vec<AnyElement> = Vec::new();
            for (index, line) in scope.queue.iter().enumerate() {
                let outcome = if settled {
                    if line.keep {
                        " → 保留 · 下一轮作答，不重复气泡"
                    } else {
                        " → 已撤回 · 不进下一轮"
                    }
                } else {
                    if line.keep {
                        " → 留下下一轮答"
                    } else {
                        " → 撤回"
                    }
                };
                body.push(Self::stop_row(
                    &format!("#{}", index + 1),
                    format!(
                        "{}「{}」· onAbort: {}{}",
                        line.mode,
                        line.text,
                        line.policy(),
                        outcome
                    ),
                    if line.keep { Tone::Neutral } else { Tone::Gray },
                ));
            }
            body.push(Self::stop_note(
                "两条结果不同，所以停止前就能看见它们分别去哪；撤回的不留气泡、不产生第二次回答。",
            ));
            groups = groups.child(Self::stop_group(
                t().p.link,
                Self::stop_group_head(
                    "stop-g4-act",
                    Some("▾"),
                    "排队输入",
                    Some(format!("pi.inbox · {}", scope.queue.len())),
                    (
                        if settled { Tone::Ok } else { Tone::Warn },
                        if settled {
                            format!("{} 条已结算", scope.queue.len())
                        } else {
                            "等这一轮".to_string()
                        },
                    ),
                    if settled { "撤回 / 保留" } else { "按 onAbort" },
                    None,
                ),
                body,
            ));
        }

        if !has_any {
            groups = groups.child(
                div()
                    .p(t().d(10.))
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.muted))
                    .child(if self.run_live || self.streaming {
                        "范围待同步：这一轮在跑，但还没有带 run 的基线（正在重连拉快照）。"
                    } else {
                        "没有可停对象（run 已离场，队列也空着）。"
                    }),
            );
        }
        groups.into_any_element()
    }

    fn stop_group(
        accent: u32,
        head: AnyElement,
        body: Vec<AnyElement>,
    ) -> AnyElement {
        div()
            // 左侧那道 2px 归属色（demo 的 `::before`）。GPUI 的 `border_color` 是四边共用，
            // 所以不再叠一条「上面 1px 浅线」—— 两道不同色的边框在这里会互相盖掉。
            .border_l(t().d(2.))
            .border_color(rgb(accent))
            .child(head)
            .child(
                div()
                    .px(px(11.))
                    .pt(px(3.))
                    .pb(px(7.))
                    .flex()
                    .flex_col()
                    .children(body),
            )
            .into_any_element()
    }

    fn stop_group_head(
        act_id: &'static str,
        chevron: Option<&'static str>,
        title: &'static str,
        id: Option<String>,
        (tone, status): (crate::stop_state::Tone, String),
        action: &'static str,
        on_action: Option<ClickHandler>,
    ) -> AnyElement {
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(11.))
            .py(px(5.))
            .bg(rgb(t().p.surface))
            .children(chevron.map(|chevron| {
                div()
                    .flex_none()
                    .text_size(t().fs(9.))
                    .text_color(rgb(t().p.muted))
                    .child(chevron)
            }))
            .child(
                div()
                    .flex_none()
                    .text_size(t().fs(12.))
                    .text_color(rgb(t().p.text))
                    .child(title),
            );
        if let Some(id) = id {
            row = row.child(
                div()
                    .flex_none()
                    .font_family(t().mono)
                    .text_size(t().fs(10.))
                    .text_color(rgb(t().p.muted))
                    .child(id),
            );
        }
        let actionable = on_action.is_some();
        row = row
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .flex_none()
                    .text_size(t().fs(10.))
                    .text_color(rgb(crate::theme::tone_color(tone)))
                    .child(Self::stop_dot(tone))
                    .child(status),
            );
        let act = |el: Div| {
            el.flex_none()
                .px(px(5.))
                .py(px(1.))
                .rounded(t().r(3.))
                .border(t().d(1.))
                .border_color(rgb(if actionable {
                    t().p.line
                } else {
                    t().p.line_soft
                }))
                .text_size(t().fs(10.))
                .text_color(rgb(if actionable {
                    t().p.text_2
                } else {
                    t().p.disabled
                }))
                .child(action)
        };
        // `.id()` 之后是 `Stateful<Div>`，不能与 `Div` 走同一个 `when_some`
        // （分支返回类型必须一致）；所以两边各自收成 `AnyElement`。
        let act: AnyElement = match on_action {
            Some(handler) => act(div())
                .id(ElementId::Name(act_id.into()))
                .cursor_pointer()
                .on_click(handler)
                .into_any_element(),
            None => act(div()).into_any_element(),
        };
        row = row.child(act);
        row.into_any_element()
    }

    fn stop_row(key: &str, body: String, tone: crate::stop_state::Tone) -> AnyElement {
        div()
            .flex()
            .items_start()
            .gap(px(6.))
            .py(px(2.))
            .text_size(t().fs(11.))
            .text_color(rgb(crate::theme::tone_color(tone)))
            .child(
                div()
                    .flex_none()
                    .w(px(26.))
                    .font_family(t().mono)
                    .text_size(t().fs(10.))
                    .text_color(rgb(t().p.muted))
                    .child(key.to_string()),
            )
            .child(div().flex_1().min_w(px(0.)).child(body))
            .into_any_element()
    }

    fn stop_note(text: impl Into<String>) -> AnyElement {
        div()
            .pl(px(32.))
            .pt(px(2.))
            .text_size(t().fs(10.))
            .text_color(rgb(t().p.muted))
            .child(text.into())
            .into_any_element()
    }

    fn stop_why(text: &'static str) -> AnyElement {
        div()
            .flex()
            .items_start()
            .gap(px(5.))
            .pt(px(3.))
            .text_size(t().fs(10.))
            .text_color(rgb(t().p.text_2))
            .child(Self::stop_dot(crate::stop_state::Tone::Gray))
            .child(text)
            .into_any_element()
    }

    /// 运行台账（demo 的 08 二级台账，只读）：对象 / 状态 / 操作三列 + 排队输入。
    /// 入口在聊天区顶栏；Esc / 点栏外收起，不给第二颗「停止」按钮。
    fn run_ledger(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::stop_state::{StopState, Tone};
        if !self.ledger_open {
            return None;
        }
        let scope = &self.stop_scope;
        let settled = matches!(
            self.stop,
            StopState::Requesting | StopState::Settling | StopState::Stopped
        );
        let (run_status, run_op, run_tone): (String, &str, Tone) = match self.stop {
            StopState::Requesting => ("运行中 · abort 在飞".into(), "已发", Tone::Warn),
            StopState::Settling => (
                "收尾中 · abortRequested".into(),
                "等终态",
                Tone::Warn,
            ),
            StopState::Stopped => ("已离场".into(), "—", Tone::Ok),
            StopState::Failed => (
                "运行中 · abort 失败".into(),
                "重试（见卡片）",
                Tone::Bad,
            ),
            StopState::Continuing => ("运行中".into(), "—", Tone::Warn),
            StopState::Idle => ("运行中".into(), "等终态", Tone::Neutral),
        };

        let mut rows: Vec<AnyElement> = Vec::new();
        if let Some(run) = scope.run_id {
            rows.push(Self::ledger_row(
                format!("run {run}"),
                run_status,
                run_op.to_string(),
                run_tone,
                false,
            ));
        }
        for line in &scope.after_run_lines {
            rows.push(Self::ledger_row(
                format!("task {}", line.id),
                line.detail(),
                "随 run".into(),
                Tone::Neutral,
                false,
            ));
        }
        for line in &scope.tools {
            rows.push(Self::ledger_row(
                format!("task {}", line.id),
                line.detail(),
                "随 run".into(),
                Tone::Neutral,
                false,
            ));
        }
        for line in &scope.background {
            rows.push(Self::ledger_row(
                format!("task {}", line.id),
                line.detail(),
                "停不了".into(),
                Tone::Gray,
                true,
            ));
        }
        if !scope.background.is_empty() {
            rows.push(
                div()
                    .pl(px(100.))
                    .pr(px(8.))
                    .py(px(4.))
                    .border_t(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .bg(rgb(t().p.surface))
                    .text_size(t().fs(10.))
                    .text_color(rgb(t().p.text_2))
                    .child(
                        "task 88 灰：backgroundTasks.abort=false · observe / signal 亮 ≠ abort 亮",
                    )
                    .into_any_element(),
            );
        }
        if matches!(self.stop, StopState::Failed)
            && let Some(TurnError::Stop(message)) = &self.turn_error
        {
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(2.))
                    .py(px(5.))
                    .border_t(t().d(1.))
                    .border_color(rgb(t().p.line_soft))
                    .text_size(t().fs(11.))
                    .child(
                        div()
                            .flex_none()
                            .w(px(92.))
                            .font_family(t().mono)
                            .text_color(rgb(t().p.text))
                            .child("abort"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_color(rgb(t().p.danger))
                            .child(short_text(&format!("失败 · {message}"), 48)),
                    )
                    .child(
                        div()
                            .id("ledger-abort-retry")
                            .flex_none()
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.accent_fg))
                            .cursor_pointer()
                            .underline()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.ledger_open = false;
                                this.stop_generation(cx);
                            }))
                            .child("重试"),
                    )
                    .into_any_element(),
            );
        }
        rows.push(
            div()
                .pt(px(12.))
                .text_size(t().fs(10.))
                .text_color(rgb(t().p.faint))
                .child("SUBMISSIONS / PI.INBOX")
                .into_any_element(),
        );
        for (index, line) in scope.queue.iter().enumerate() {
            let (status, op) = if settled {
                if line.keep {
                    ("保留 · 下一轮答".to_string(), "keep".to_string())
                } else {
                    ("已撤回 · onAbort withdraw".to_string(), "不再排队".to_string())
                }
            } else if line.keep {
                (
                    format!("队列中 · onAbort {}", line.policy()),
                    "留下".to_string(),
                )
            } else {
                (
                    format!("队列中 · onAbort {}", line.policy()),
                    "随停止撤回".to_string(),
                )
            };
            rows.push(Self::ledger_row(
                format!("#{} {}", index + 1, line.mode),
                format!("{status} · {}", line.text),
                op,
                if settled { Tone::Ok } else { Tone::Neutral },
                false,
            ));
        }
        if rows.is_empty() {
            rows.push(
                div()
                    .p(t().d(10.))
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.muted))
                    .child(if self.run_live || self.streaming {
                        "范围待同步：这一轮在跑，但还没有带 run 的基线（正在重连拉快照）。"
                    } else {
                        "这一轮没有可停对象。"
                    })
                    .into_any_element(),
            );
        }

        let sheet = div()
            .id("run-ledger")
            .absolute()
            .top(px(52.))
            .right(px(12.))
            .bottom(px(104.))
            .w(px(424.))
            .flex()
            .flex_col()
            .bg(rgb(t().p.panel))
            .border(t().d(1.))
            .border_color(rgb(t().p.line_strong))
            .rounded(t().r(11.))
            .shadow(vec![BoxShadow::new(
                t().d(0.),
                t().d(26.),
                rgba(t().p.shadow).into(),
            )
            .blur_radius(t().d(70.))])
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .px(px(13.))
                    .pt(px(10.))
                    .pb(px(8.))
                    .border_b(t().d(1.))
                    .border_color(rgb(t().p.line_soft))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .text_size(t().fs(14.))
                                    .text_color(rgb(t().p.text))
                                    .child("运行台账"),
                            )
                            .child(
                                div()
                                    .text_size(t().fs(11.))
                                    .text_color(rgb(t().p.muted))
                                    .child(format!(
                                        "会话 #{} 当前会话 · 只读 · 点外面或 Esc 收起",
                                        self.selected.unwrap_or(0)
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .id("run-ledger-close")
                            .flex_none()
                            .w(px(22.))
                            .h(px(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(t().fs(12.))
                            .text_color(rgb(t().p.muted))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(t().p.surface)))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.close_ledger(cx);
                            }))
                            .child("✕"),
                    ),
            )
            .child(
                div()
                    .id("run-ledger-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .px(px(13.))
                    .pb(px(8.))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .py(px(5.))
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.faint))
                            .child(div().flex_none().w(px(92.)).child("对象"))
                            .child(div().flex_1().child("状态"))
                            .child(div().child("操作")),
                    )
                    .children(rows),
            )
            .child(
                div()
                    .flex_none()
                    .px(px(13.))
                    .pt(px(7.))
                    .pb(px(9.))
                    .border_t(t().d(1.))
                    .border_color(rgb(t().p.line_soft))
                    .child(
                        div()
                            .flex()
                            .gap(px(5.))
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.muted))
                            .child(Self::stop_dot(Tone::Gray))
                            .child("停止只有一个入口（输入区右下那颗键）；这里只有「恢复同一次 abort」。"),
                    )
                    .child(
                        div()
                            .pt(px(4.))
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.faint))
                            .child("跨会话只到 busy 粒度：GET /v1/sessions 给 busy，live 只在 per-session snapshot 里 —— 台账不替你算全局状态。"),
                    ),
            );

        // 遮罩只盖聊天区（顶栏 48、输入区 104）：点它 = 关，输入区仍可点。
        let scrim = div()
            .id("run-ledger-scrim")
            .absolute()
            .top(px(48.))
            .left(px(0.))
            .right(px(0.))
            .bottom(px(104.))
            .bg(rgba(t().p.scrim))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.close_ledger(cx);
            }));

        Some(
            div()
                .absolute()
                .inset_0()
                .child(scrim)
                .child(sheet)
                .into_any_element(),
        )
    }

    fn ledger_row(
        id: String,
        status: String,
        op: String,
        tone: crate::stop_state::Tone,
        gray: bool,
    ) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .py(px(5.))
            .border_t(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .text_size(t().fs(11.))
            .child(
                div()
                    .flex_none()
                    .w(px(92.))
                    .font_family(t().mono)
                    .text_size(t().fs(11.))
                    .text_color(rgb(if gray { t().p.muted } else { t().p.text }))
                    .child(id),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_color(rgb(crate::theme::tone_color(tone)))
                    .child(Self::stop_dot(tone))
                    .child(
                        div()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(status),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(t().fs(10.))
                    .text_color(rgb(t().p.muted))
                    .child(op),
            )
            .into_any_element()
    }

    /// 停止失败（502）那张冻结卡（demo 的 04 失败壳压成两个选择）。
    ///
    /// 只有 `Failed` 这一态接管；「原样再发一次」= 同一个 abort（幂等），
    /// 「让它跑完」= `give_up`（继续跑，不是重试）。
    fn stop_failed_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::stop_state::StopState;
        if !matches!(self.stop, StopState::Failed) {
            return None;
        }
        let session = self.selected.unwrap_or(0);
        let message = match &self.turn_error {
            Some(TurnError::Stop(message)) => message.clone(),
            _ => "引擎没收到这次 abort".to_string(),
        };
        let scope = &self.stop_scope;
        let mut scope_rows: Vec<AnyElement> = Vec::new();
        if let Some(run) = scope.run_id {
            scope_rows.push(Self::freeze_scope_row(
                true,
                format!("run {run}"),
                format!("半截 {} 字保留", self.stop_partial),
                false,
            ));
        }
        for line in &scope.after_run_lines {
            scope_rows.push(Self::freeze_scope_row(
                true,
                format!("task {}", line.id),
                format!("{} · 随 run", line.kind),
                false,
            ));
        }
        for line in &scope.background {
            scope_rows.push(Self::freeze_scope_row(
                false,
                format!("task {}", line.id),
                format!("{} · abort=false", line.kind),
                true,
            ));
        }

        let card = div()
            .id("stop-failed")
            .w(px(540.))
            .max_w(px(540.))
            .bg(rgb(t().p.panel))
            .border(t().d(1.))
            .border_color(rgb(t().p.line_strong))
            .rounded(t().r(12.))
            .px(px(20.))
            .pt(px(18.))
            .pb(px(14.))
            .flex()
            .flex_col()
            .shadow(vec![BoxShadow::new(
                t().d(0.),
                t().d(30.),
                rgba(t().p.shadow).into(),
            )
            .blur_radius(t().d(80.))])
            // 顶上那条 3px 红条（demo 的 ::before）。
            .child(
                div()
                    .h(px(3.))
                    .rounded_full()
                    .bg(rgb(t().p.danger))
                    .mb(px(10.)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .font_family(t().mono)
                    .text_size(t().fs(10.))
                    .text_color(rgb(t().p.danger))
                    .child(Self::stop_dot(crate::stop_state::Tone::Bad))
                    .child(format!(
                        "ABORT · FAILED · ATTEMPT {}",
                        self.stop_attempt.max(1)
                    )),
            )
            .child(
                div()
                    .mt(px(6.))
                    .text_size(t().fs(20.))
                    .text_color(rgb(t().p.text))
                    .child("停止没送达"),
            )
            .child(
                div()
                    .mt(px(3.))
                    .text_size(t().fs(12.))
                    .text_color(rgb(t().p.muted))
                    .child("引擎没收到这次 abort；这一轮还在跑，半截正文还在长。下面的范围是刚才那一下本来会停的东西。"),
            )
            .child(
                // 引擎原话那块：3 个边是 `line`、左边 3px 是 danger。GPUI 的
                // `border_color` 四边共用，所以左侧红条用一颗独立子元素画，不靠两次覆盖。
                div()
                    .my(px(10.))
                    .flex()
                    .items_stretch()
                    .bg(rgb(t().p.surface))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .rounded(t().r(3.))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_none()
                            .w(px(3.))
                            .bg(rgb(t().p.danger)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .px(px(8.))
                            .py(px(6.))
                            .font_family(t().mono)
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.danger))
                            .child(format!("POST /v1/sessions/{session}/abort → {message}"))
                            .child(
                                div()
                                    .mt(px(3.))
                                    .text_size(t().fs(11.))
                                    .text_color(rgb(t().p.text_2))
                                    .child("引擎原话，不翻译。"),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .px(px(8.))
                    .py(px(7.))
                    .mb(px(10.))
                    .child(
                        div()
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.faint))
                            .child("这一下会停什么"),
                    )
                    .children(scope_rows),
            )
            .child(
                div()
                    .flex()
                    .gap(px(7.))
                    .child(
                        div()
                            .id("stop-failed-retry")
                            .flex_1()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(3.))
                            .px(px(8.))
                            .py(px(9.))
                            .rounded(t().r(5.))
                            .bg(rgb(t().p.danger))
                            .text_color(rgb(t().p.on_accent))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.stop_generation(cx);
                            }))
                            .child(div().text_size(t().fs(12.)).child("原样再发一次"))
                            .child(
                                div()
                                    .text_size(t().fs(9.))
                                    .opacity(0.7)
                                    .child("同一个 abort · 不带新字段"),
                            ),
                    )
                    .child(
                        div()
                            .id("stop-failed-continue")
                            .flex_1()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(3.))
                            .px(px(8.))
                            .py(px(9.))
                            .rounded(t().r(5.))
                            .border(t().d(1.))
                            .border_color(rgb(t().p.line_strong))
                            .text_color(rgb(t().p.text_2))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(t().p.hover)))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.give_up_stop(cx);
                            }))
                            .child(div().text_size(t().fs(12.)).child("让它跑完"))
                            .child(
                                div()
                                    .text_size(t().fs(9.))
                                    .opacity(0.7)
                                    .child("放弃停止 · 保留 running"),
                            ),
                    ),
            )
            .child(
                div()
                    .mt(px(8.))
                    .font_family(t().mono)
                    .text_size(t().fs(10.))
                    .text_color(rgb(t().p.faint))
                    .child("重放幂等 · 引擎回第一次的回执 · 不是「网络异常，请稍后再试」"),
            );

        let scrim = div()
            .id("stop-failed-scrim")
            .absolute()
            .inset_0()
            // 冻结层比普通浮层更重：这一屏接管整块聊天区，底下的键不该看着像能点。
            .bg(rgba(t().p.scrim_strong));

        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p(t().d(18.))
                .child(scrim)
                .child(card)
                .into_any_element(),
        )
    }

    fn freeze_scope_row(
        checked: bool,
        id: String,
        note: String,
        gray: bool,
    ) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(t().fs(11.))
            .text_color(rgb(if gray { t().p.muted } else { t().p.text_2 }))
            .child(
                div()
                    .flex_none()
                    .w(px(11.))
                    .h(px(11.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line_strong))
                    .text_size(t().fs(8.))
                    .text_color(rgb(t().p.panel))
                    .when(checked, |el| {
                        el.bg(rgb(t().p.text_2)).border_color(rgb(t().p.text_2))
                    })
                    .child(if checked { "✓" } else { "" }),
            )
            .child(
                div()
                    .font_family(t().mono)
                    .text_size(t().fs(11.))
                    .child(id),
            )
            .child(
                div()
                    .text_size(t().fs(10.))
                    .text_color(rgb(t().p.muted))
                    .child(note),
            )
            .into_any_element()
    }

    /// SSE 断了 / 连不上：状态机记 `Waiting`（下次重连排多久由它算，0.8s 起封顶 10s）。
    ///
    /// **这里不出红条**：传输层断开不是「这一轮生成失败」，红条只留给真的
    /// `task_failed` / `submission.unanswered`（那条通道在 `live.fail`）。
    fn link_down(&mut self, id: i64, cx: &mut Context<Self>) -> bool {
        if self.stream_for != Some(id) {
            return false;
        }
        let wait = self.link.on_disconnected();
        log::info!(
            "SSE 断开：会话 {id}，第 {} 次重连排在 {wait:?} 后",
            self.link.attempt()
        );
        cx.notify();
        true
    }

    /// 等待里的一片（250ms）：递减倒计时，告诉驱动方下一步。
    ///
    /// **倒计时就在这儿走表** —— 不是 `render` 里点火（那是「重画 → 再点火」的死循环），
    /// 也不是一条常驻 1s 定时器（不在等重连的时候白烧 CPU）。
    fn link_wait_step(&mut self, id: i64, slice: Duration, cx: &mut Context<Self>) -> LinkStep {
        if self.stream_for != Some(id) {
            return LinkStep::Leave;
        }
        let before = self.link.countdown_secs();
        let ready = self.link.tick(slice);
        // 倒计时是给人看的整秒：秒数变了才重绘，不是每 250ms 一次。
        if self.link.countdown_secs() != before {
            cx.notify();
        }
        if ready {
            LinkStep::Connect
        } else {
            LinkStep::Wait
        }
    }

    /// 「立即重试」：把倒计时掐到 0 —— 等待循环下一片（≤250ms）就去连。
    /// 次数不清零：这还是同一轮断线里的「手动催一下」，退避照旧往后数。
    pub(crate) fn retry_link_now(&mut self, cx: &mut Context<Self>) {
        if !self.link.retry_now() {
            return;
        }
        log::info!("手动重连：倒计时掐到 0");
        cx.notify();
    }

    /// 「↻ 已重连」闪一下（[`LINK_FLASH`] 之后自己收）。
    ///
    /// 照 `notify` 的写法：换一个代号 + 定时器对号收 —— 期间又重连一次，
    /// 旧定时器回来代号对不上，让它自己收自己那条。
    fn flash_link(&mut self, cx: &mut Context<Self>) {
        let token = self.link_flash.unwrap_or(0).wrapping_add(1);
        self.link_flash = Some(token);
        cx.notify();
        cx.spawn(async move |this, cx| {
            Timer::after(LINK_FLASH).await;
            let _ = this.update(cx, |this, cx| {
                if this.link_flash == Some(token) {
                    this.link_flash = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 把一段 entries 画成气泡列表（含正在生成的工具和半截回答）。
    ///
    /// `with_round`：这一轮的工具卡要不要挂在这一段末尾。分支会话的**继承段**
    /// （父会话到分叉点为止）传 `false` —— 那一段只读，时间线不重复叙事。
    fn nav_rows(
        &self,
        slice: &[Entry],
        with_round: bool,
        // `live` = 这一片是不是**当前会话正在流的**那一段。继承段（父会话到分叉点为止）
        // 传 `false`：卡照样按轮收，但当前轮的实时卡 / `live_tools` 不能插进别人的历史里。
        live: bool,
        pane_w: f32,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // Desk-A2（#81）：一轮的工具收成**一张卡**（折叠 = 11a 式状态摘要卡，
        // 展开 = 11 式时间轴），插在**本轮提问**（pi.user）之后。
        //
        // 两条来源、同一套画法：
        // - 当前轮：`live_tools`（引擎正在推的那份，含 park / 运行中）
        // - 更早的轮：`history::rounds_with_tools` 从结果 entry 反推（2026-12-17：
        //   以前收场就退回「每个结果一张小卡」，A2 在历史上等于不存在）
        // 当前轮里已经落成结果 entry 的调用由卡接管（`timeline_owns`），历史卡里
        // 也把仍在 `live_tools` 里的 callId 剔掉 —— 同一次调用不画两遍。
        let live_ids: std::collections::HashSet<&str> = if live {
            self.live_tools.iter().map(|run| run.id.as_str()).collect()
        } else {
            std::collections::HashSet::new()
        };
        // 当前轮的卡挂在本切片最后一条 pi.user 上（窗口没切到它时退回尾部）。
        let live_at = (with_round && live && !self.live_tools.is_empty())
            .then(|| {
                slice
                    .iter()
                    .rposition(|e| crate::history::classify(&e.kind) == crate::history::Kind::User)
            })
            .flatten();
        // 当前轮那一轮**整轮**交给实时卡（它才是权威）：历史里只补更早的轮。
        let rounds: std::collections::HashMap<usize, Vec<crate::live::ToolRun>> = if with_round {
            crate::history::rounds_with_tools(slice)
                .into_iter()
                .filter(|(at, _)| Some(*at) != live_at)
                .filter_map(|(at, runs)| {
                    let kept: Vec<_> = runs
                        .into_iter()
                        .filter(|run| !live_ids.contains(run.id.as_str()))
                        .collect();
                    (!kept.is_empty()).then_some((at, kept))
                })
                .collect()
        } else {
            std::collections::HashMap::new()
        };
        // 主视图里这些调用归卡叙事：结果 entry 不再单独画一张小卡。
        let mut covered: std::collections::HashSet<String> =
            live_ids.iter().map(|id| (*id).to_string()).collect();
        for runs in rounds.values() {
            for run in runs {
                covered.insert(run.id.clone());
            }
        }
        // 切片里没有提问时 `live_at` 是 None：历史卡还能靠下标定位，
        // 当前轮这张只能挂在尾部（`live_pending` 兜底）。
        let mut live_pending = with_round && live && !self.live_tools.is_empty();
        let mut out: Vec<AnyElement> = Vec::new();
        for (index, e) in slice.iter().enumerate() {
            // 空正文的气泡不画 —— 引擎对「有 entry 没内容」会给空串/null，
            // 画出来就是一个白方块（坑.md 第 7 条）。已被时间线接管的正文不再单独
            // 画一张小卡（那一轮的卡已经在下面了）。
            let owned = with_round
                && crate::history::tool_fact(e)
                    .and_then(|fact| fact.call_id)
                    .is_some_and(|id| covered.contains(&id));
            if entry_visible(e) && !owned {
                out.push(self.bubble(e, cx).into_any_element());
            }
            let is_user = crate::history::classify(&e.kind) == crate::history::Kind::User;
            if is_user && Some(index) == live_at {
                out.push(self.tools_round(&self.live_tools, LIVE_ROUND, pane_w, cx));
                live_pending = false;
            }
            if let Some(runs) = rounds.get(&index) {
                let key = runs
                    .first()
                    .map(|run| run.id.clone())
                    .unwrap_or_else(|| format!("round-{index}"));
                out.push(self.tools_round(runs, &key, pane_w, cx));
            }
        }
        if live_pending {
            out.push(self.tools_round(&self.live_tools, LIVE_ROUND, pane_w, cx));
        }
        // 正在生成的消息：跟助手气泡同一个样子，只是文字还在长。
        // onYield 的多段各一条（#80：一条 assistant message 结束 ≠ 整轮结束，
        // 上一段不清、下一段不提前结束）。
        for message in &self.live_messages {
            let text = message.text();
            if text.is_empty() {
                continue;
            }
            // Desk-A10（#89）判据 1：重连快照可能把已定稿的 assistant entry 并进了
            // 历史（onYield 的第一段），同一段不许再以 live 气泡画第二遍。
            if message.entry_id.as_deref().is_some_and(|id| {
                self.entries
                    .iter()
                    .any(|entry| crate::history::key(entry).as_deref() == Some(id))
            }) {
                continue;
            }
            out.push(self.live_bubble(&text));
        }
        out
    }

    /// 正在生成的那条助手消息的气泡：跟 `bubble` 同一个样子（同一套间距 / 圆角 /
    /// 底色），只是文字还在长。抽出来是因为 onYield 会一次画多条。
    fn live_bubble(&self, text: &str) -> AnyElement {
        div()
            .flex()
            .justify_start()
            .px(t().d(12.))
            .py(t().d(4.))
            .child(
                div()
                    .max_w(t().d(480.))
                    .px(t().d(12.))
                    .py(t().d(8.))
                    .rounded(t().r(6.))
                    .bg(rgb(t().p.bubble_other))
                    .child(text.to_string()),
            )
            .into_any_element()
    }

    // ── 会话内跳转：目录 + 主视图窗口（J + 9） ───────────────────────────

    /// 主视图裁剪的下限：**永远从最后一条用户消息起**。
    ///
    /// 原来只在活跃 run 期间推（Desk-A10 判据 5），不在跑就按 KEEP=12 硬切 ——
    /// 12 条按 entry 数，一刀下去常常落在最后一轮**中间**：那句提问被切掉，于是
    /// `rounds_with_tools` 在这片里找不到 `pi.user`，整轮的工具卡凭空消失，
    /// 退化成每个结果一张「工具输出」小卡（2026-12-18 真机：test5 最后那轮 8 次调用
    /// 全变回老样子，用户反馈「卡片没了」）。
    ///
    /// 所以下限跟 run 在不在跑无关：最后一轮要么整轮在场（含它的卡），要么这一轮
    /// 在抽屉里（`from` 本来就更早时不会切到它）。
    fn sync_nav_floor(&mut self) {
        self.nav.floor = crate::session_nav::active_floor(&self.entries);
    }

    /// 目录按天分组。水位取引擎给的 `readAt`，没给就不标红点。
    fn nav_groups(&self) -> Vec<crate::session_nav::NavDay> {
        let (read_at, has_unread) = self
            .selected
            .and_then(|id| self.unread.of(id))
            .map(|s| (s.read_at, s.unread > 0))
            .unwrap_or((None, false));
        // #94：灰态的两个来源都在引擎的投影面里 —— 上下文起点（reset / compaction
        // 下界）与每条 entry 的 `contextExcluded`。Desk 不存第二份。
        self.nav.groups(
            &self.entries,
            read_at,
            has_unread,
            self.live_state.context_start_entry_id(),
        )
    }

    // ── Desk-A6R3（#95）：上下文条目级管理（方案 01「目录勾选」） ────────────
    //
    // 灰态一律来自 #94 的投影（`contextExcluded` / `contextExcludedBy` +
    // `context.startEntryId`）；这里只把「轮 → 正文条目 / 灰带 / 计数」现算一份给
    // 目录与点击用，**不存第二份排除表**。写成功之后也不在本机改灰态 —— 引擎的
    // `entry_appended` 一帧就到，`history::project_context_edit` 落账。

    /// 目录的派生面：每轮的正文条目 + 灰带 + 可排除 / 可恢复集合。
    pub(crate) fn context_map(&self) -> crate::context_edit::Map {
        crate::context_edit::build(
            &self.entries,
            &self.nav_groups(),
            self.live_state.context_start_entry_id(),
        )
    }

    /// 目录底栏那行计数（只数正文）。
    fn context_stats(&self) -> crate::context_edit::Stats {
        crate::context_edit::stats(&self.entries, self.live_state.context_start_entry_id())
    }

    /// 一次上下文管理的动作（鼠标与键盘共用）。判定全在
    /// [`crate::context_edit::ContextEdit::step`] —— 这里只负责把结论落地。
    pub(crate) fn context_act(&mut self, act: crate::context_edit::Act, cx: &mut Context<Self>) {
        use crate::context_edit::Step;
        let gate = self.disabled_reason(crate::capability::Feature::ContextExclusions);
        let map = self.context_map();
        match self.ctxedit.step(act, &map, gate.as_deref()) {
            Step::Local => cx.notify(),
            Step::Stop(text) => {
                // 能力灰的那一句是「这个入口现在不能用」（红）；其余是「这一步不该发」
                // （说明性）。同一个出口，两种性质。
                let kind = if gate.is_some() {
                    log::info!("上下文管理被能力门拦下：{text}");
                    NoticeKind::Error
                } else {
                    NoticeKind::Info
                };
                self.notify(text, kind, cx);
            }
            Step::Post(plan) => self.context_post(plan, cx),
        }
    }

    /// 折 / 摊一条灰带（点带头的任意处）。纯本地视图态，不发请求。
    pub(crate) fn nav_toggle_band(&mut self, segment: usize, cx: &mut Context<Self>) {
        self.nav.toggle_band(segment);
        cx.notify();
    }

    /// 鼠标停在带头上（`true`）还是走开（`false`）—— 带头右端那颗动作钮靠它显隐。
    ///
    /// 240 宽塞不下常驻按钮；而「恢复整段」是重量级动作，藏着比常驻更安全。
    pub(crate) fn nav_band_hover(&mut self, segment: usize, hovered: bool, cx: &mut Context<Self>) {
        let was = self.nav.band_hover;
        self.nav.band_hover = hovered.then_some(segment);
        if was != self.nav.band_hover {
            cx.notify();
        }
    }

    /// 勾选一轮（目录行的勾选框）。**只是本地选择态**，不发请求。
    pub(crate) fn context_pick(&mut self, ids: &[i64], cx: &mut Context<Self>) {
        if !self.ctxedit.picking.on {
            return;
        }
        self.ctxedit.picking.toggle_all(ids);
        cx.notify();
    }

    /// 真发一次 `POST /v1/sessions/:id/context/exclusions`。
    ///
    /// 一次调用 = 一次提交（批量全成或全不成）；幂等锚复用规则在
    /// [`crate::context_edit::ContextEdit::begin`] 里（同一批重试不落第二条审计）。
    fn context_post(&mut self, plan: crate::context_edit::Plan, cx: &mut Context<Self>) {
        let Some(id) = self.selected else {
            return;
        };
        let Some(engine) = self.engine.clone() else {
            self.notify(
                "还没连上引擎 —— 去「≡ 更多」里重新连接",
                NoticeKind::Error,
                cx,
            );
            return;
        };
        if crate::TOKIO.get().is_none() {
            return;
        }
        let Some(anchor) = self.ctxedit.begin(plan, new_context_anchor()) else {
            self.notify("上一个请求还在路上 —— 一次只发一个", NoticeKind::Info, cx);
            return;
        };
        log::info!(
            "上下文 {}：会话 {id} 目标 {:?} · requestId={}（幂等锚）",
            match anchor.action {
                nous_engine::ContextAction::Exclude => "排除",
                nous_engine::ContextAction::Restore => "恢复",
            },
            anchor.entry_ids,
            anchor.request_id
        );
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else {
                return;
            };
            let action = anchor.action;
            let ids = anchor.entry_ids.clone();
            let request_id = anchor.request_id.clone();
            let got = handle
                .spawn(async move {
                    engine
                        .set_context_exclusions(id, action, &ids, &request_id)
                        .await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let got = match got {
                    Ok(got) => got,
                    Err(e) => {
                        // 任务自己挂了（不是引擎拒绝）：不发一句「已成功」，也不留
                        // 「一直在飞」的残局；锚留着，人再点一次就是同一个锚。
                        log::warn!("上下文排除任务挂了：{e}");
                        this.ctxedit.abandon();
                        this.notify(format!("任务挂了：{e}"), NoticeKind::Error, cx);
                        cx.notify();
                        return;
                    }
                };
                let reply = this.ctxedit.settle(&anchor, got);
                let kind = match reply.tone() {
                    crate::context_edit::Tone::Ok | crate::context_edit::Tone::Warn => {
                        NoticeKind::Info
                    }
                    crate::context_edit::Tone::Danger => NoticeKind::Error,
                };
                log::info!("上下文管理回执：{}", reply.text());
                this.notify(reply.text(), kind, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 引擎在 `/v1/sessions` 里给这条会话标的 `busy`（`"running"` / `"waiting"` …）。
    ///
    /// 只在列表新鲜时算数：一轮跑完最多 3 秒才从 `busy` 里消失，太旧的数据会让
    /// 刚发出去的那句回车又去弹面板（本该直发）。
    fn engine_busy(&self, id: Option<i64>) -> bool {
        busy_is_fresh(self.sessions_at.map(|at| at.elapsed()))
            && id.is_some_and(|id| {
                self.sessions
                    .iter()
                    .any(|s| s.id == id && s.busy.is_some())
            })
    }

    /// 这条会话「此刻在跑吗」——**三路合一**，别再各处自己拼：
    ///
    /// 1. `streaming`：我们自己发出了、还没结算的那一轮；
    /// 2. `run_live`：最近一次快照/事件说 `pi.live.run` 在场（含 afterRun）；
    /// 3. `engine_busy`：引擎在会话列表里标的 `busy` —— **引擎真相**。
    ///
    /// 2026-12-07 真机两次踩空（`坑.md` 147 / 148）：先是我们自己的提交回声被当成
    /// 收场，后是「提交已排上队、run 还没起」的空快照被当成收场，`streaming` 一清，
    /// `Ctrl K` 就只剩「没有在生成」。第 3 条不依赖我们自己的推断，专门堵这个洞。
    fn busy(&self) -> bool {
        busy_now(self.streaming, self.run_live, self.engine_busy(self.selected))
    }

    /// 这一轮在跑吗（`pi.live.run` 非 null 或正在收流）。排除会 **409 不排队** ——
    /// 先在这儿说一句，别让人点下去才知道。
    fn context_busy(&self) -> bool {
        self.busy()
    }

    /// 聊天区顶栏那颗「运行中 · 排除会 409」—— 忙时为什么点不动/会失败，先说。
    fn context_busy_pill(&self) -> Option<AnyElement> {
        self.context_busy().then(|| {
            div()
                .id("context-busy")
                .flex_none()
                .px(t().d(6.))
                .py(t().d(2.))
                .rounded(t().r(5.))
                .bg(rgb(t().p.warn_soft))
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.warn))
                .child("● 运行中 · 排除会 409")
                .into_any_element()
        })
    }

    /// 气泡下面那行灰标：**为什么模型看不见这条**，以及能不能恢复。
    /// 不是删除、不是归档 —— 文案不许让人读成「没了」。
    fn gray_flag(
        &self,
        e: &Entry,
        cause: crate::session_nav::GrayCause,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::session_nav::GrayCause;
        let id = e.id.as_i64();
        let (text, by, restore) = match cause {
            GrayCause::Excluded => (
                "⊘ 模型不可见",
                e.context_excluded_by(),
                true,
            ),
            GrayCause::Reset => ("◫ 在 reset 边界之前 · 模型不看 · 不可 restore", None, false),
        };
        let gate = self
            .disabled_reason(crate::capability::Feature::ContextExclusions);
        let label = match by {
            Some(by) => format!("{text} · 审计 #{by}"),
            None => text.to_string(),
        };
        let restore_button = restore.then(|| {
            let on_click = (gate.is_none() && id.is_some()).then(|| {
                let id = id.unwrap_or_default();
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.context_act(crate::context_edit::Act::Restore(vec![id]), cx);
                })
            });
            let clickable = on_click.is_some();
            div()
                .id(ElementId::Name(format!("ctx-restore-bubble-{id:?}").into()))
                .flex_none()
                .px(t().d(5.))
                .py(t().d(1.))
                .rounded(t().r(3.))
                .border_1()
                .border_color(rgb(if clickable {
                    t().p.accent_soft
                } else {
                    t().p.line_soft
                }))
                .bg(rgb(if clickable {
                    t().p.accent_soft
                } else {
                    t().p.disabled
                }))
                .text_size(t().fs(10.5))
                .text_color(rgb(if clickable {
                    t().p.accent_fg
                } else {
                    t().p.faint
                }))
                .when(clickable, |el| el.cursor_pointer())
                .when_some(on_click, |el, on_click| el.on_click(on_click))
                .child("恢复")
                .into_any_element()
        });
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(t().d(6.))
            .px(t().d(4.))
            .pt(t().d(2.))
            .text_size(t().fs(10.5))
            .text_color(rgb(t().p.muted))
            .child(label)
            .children(restore_button)
            .into_any_element()
    }

    /// 滚动容器里，第 `entry_index` 条历史是第几个孩子。
    ///
    /// **不能拿 entry 下标直接当孩子下标**：空正文的气泡被跳过（坑.md 7），
    /// 主视图前面还挂着「更早 N 条」和一行说明。
    /// 不对齐的话跳转会偏到别的轮次 —— 这是「目录点一下跳歪」的根因。
    ///
    /// `entry_index` 本身不画（空消息 / 内部 record）时先往后找最近的可见 entry
    /// （[`nearest_visible`]），找不到才 `None`。
    fn nav_child_of(&self, entry_index: usize) -> Option<usize> {
        // 判据 3（#99）：目标不可见（空消息 / 内部 record）就往后找最近的可见 entry，
        // 找不到才放弃。`nav_child_index` 的语义不动 —— 这里只决定「换成哪一条」。
        let entry_index = nearest_visible(&self.entries, entry_index)?;
        nav_child_index(
            &self.entries,
            entry_index,
            self.nav.from_of(self.entries.len()),
            self.entries_loading || self.entries_error.is_some(),
        )
    }

    // ── Desk#100：历史分页（自动拉旧页 + 滚动锚）────────────────────────

    /// 主视图滚到顶附近 → 自动拉更早的一页。
    ///
    /// 两条前置：首屏已经到手、引擎还给了 `next`。游标是引擎给的不透明串，
    /// 原样回传（`paging::Paging` 里没有页码）。
    ///
    /// **#100 修订：拉到的旧页要真的能看见** —— 前插之后主视图窗口向上扩到第 0 条
    /// （`paging::main_from_after_prepend`），视口顶上那条 entry 由
    /// [`Self::arm_anchor`] 钉回原位；想还原来回最近 12 条就用顶栏的「收起」。
    pub(crate) fn paging_scroll(&mut self, cx: &mut Context<Self>) {
        if self.entries_loading || self.selected.is_none() {
            return;
        }
        if !self.paging.has_more() {
            return;
        }
        if !crate::paging::at_top(self.scroll.offset().y.as_f32()) {
            return;
        }
        // 上一个锚还没落到像素级：那一帧的孩子坐标还是旧的，现在抓锚会抓错行。
        if self.anchor.is_some() {
            return;
        }
        self.load_older_page(cx);
    }

    /// 拉更早的一页：`GET /v1/entries?limit=PAGE&cursor=…`，翻正后按 id 并进历史。
    fn load_older_page(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected else {
            return;
        };
        let Some(cursor) = self.paging.begin() else {
            return;
        };
        let (Some(engine), Some(handle)) = (self.engine.clone(), crate::TOKIO.get().cloned()) else {
            self.paging.fail();
            return;
        };
        // 锚 / 下标都在**请求之前**抓：这一刻的布局还是用户看到的那一屏。
        let anchor = self.capture_anchor();
        let current = self.current_round_id();
        cx.spawn(async move |this, cx| {
            let result = handle
                .spawn(async move {
                    engine
                        .entries_page(id, Some(crate::paging::PAGE), Some(cursor.as_str()))
                        .await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                // 换过会话了：这一页是上一条会话的，不许并到新会话身上。
                if this.selected != Some(id) {
                    this.paging.fail();
                    return;
                }
                let page = match result {
                    Ok(Ok(page)) => page,
                    Ok(Err(e)) => {
                        log::warn!("拉更早的一页失败（已经看到的不动）：{e}");
                        this.paging.fail();
                        return;
                    }
                    Err(e) => {
                        log::warn!("拉更早的一页的任务挂了：{e}");
                        this.paging.fail();
                        return;
                    }
                };
                // 引擎新的在前，聊天区旧的在上：翻正再并（`history::merge` 按 id 幂等）。
                let next = page.next.clone();
                let older: Vec<Entry> = page.items.into_iter().rev().collect();
                let report = crate::history::merge(&mut this.entries, &older);
                this.sync_nav_floor();
                // #100 修订：窗口**向上扩**到第 0 条，刚拉到的旧页真的进主视图；
                // 顶栏那颗「收起」再把它还原成最近 12 条。
                this.nav.main_from =
                    crate::paging::main_from_after_prepend(this.nav.main_from, report.added);
                if let Some(current) = current.as_deref() {
                    this.rebind_nav_current(current);
                }
                if let Some(anchor) = anchor {
                    this.arm_anchor(anchor);
                }
                let outcome = this.paging.finish(&next, report.added);
                log::info!(
                    "更早的一页：+{} 条（第 {} 页，{outcome:?}）",
                    report.added,
                    this.paging.pages()
                );
                cx.notify();
            });
        })
        .detach();
    }

    /// 记下「视口顶上那一条 entry」：前插之后凭 **durable id** 找回来（不按下标）。
    ///
    /// 顶上是「更早 N 条」/ 状态行（不是 entry）时返回 `None` —— 那种情况前插
    /// 不改变这一屏，什么都不用做。
    fn capture_anchor(&self) -> Option<crate::paging::Anchor> {
        if self.entries.is_empty() {
            return None;
        }
        let (child, px) = self.scroll.logical_scroll_top();
        let from = self.nav.from_of(self.entries.len());
        let index = entry_at_child(
            &self.entries,
            child,
            from,
            self.entries_loading || self.entries_error.is_some(),
        )?;
        Some(crate::paging::Anchor {
            entry: crate::history::key(self.entries.get(index)?)?,
            child,
            px: px.as_f32(),
        })
    }

    /// 内容前插了：把锚定那行重新放回视口顶。
    ///
    /// 真正的落点在下一帧 prepaint（GPUI 拿到新布局之后才按 `scroll_to_top_of_item`
    /// 算偏移）；锚被挤出视窗（窗口滑到最新 12 条）就什么都不做 —— 宁可不动，
    /// 也不要把人甩到别处。
    fn arm_anchor(&mut self, anchor: crate::paging::Anchor) {
        let Some(index) = crate::paging::index_of(&self.entries, &anchor.entry) else {
            return;
        };
        let Some(child) = self.nav_child_of(index) else {
            return;
        };
        // 孩子下标变了才动视口：没变说明这一行没挪过，别碰用户的偏移（#100 的
        // 死代码 bug 就死在这条判据上，判据本身收在 `paging::rearmed_child`）。
        let Some(child) = crate::paging::rearmed_child(anchor.child, Some(child)) else {
            return;
        };
        self.scroll.scroll_to_top_of_item(child);
        self.anchor_frame = self.frame;
        self.anchor = Some(crate::paging::Anchor { child, ..anchor });
    }

    /// 把锚落到像素级：`scroll_to_top_of_item` 只保证「锚定那行在视口顶」，
    /// 用户当时在这一行里还滚掉了 `px` 像素。挂锚那一帧的孩子坐标还是旧布局的，
    /// 所以**等一帧**（`frame` 涨 2）再按新坐标落手；这中间用户自己滚了就把位置
    /// 还给他（不抢）。
    fn flush_anchor(&mut self) {
        let Some(anchor) = self.anchor.clone() else {
            return;
        };
        if self.frame < self.anchor_frame + 2 {
            return;
        }
        let Some(bounds) = self.scroll.bounds_for_item(anchor.child) else {
            self.anchor = None;
            return;
        };
        let top = self.scroll.bounds().top().as_f32();
        let child_top = bounds.top().as_f32();
        let offset = self.scroll.offset().y.as_f32();
        self.anchor = None;
        if (offset - (top - child_top)).abs() > 1.5 {
            // 这一行不在视口顶了 = 用户自己又滚过：他的位置优先。
            return;
        }
        let y = crate::paging::restore_offset(top, child_top, anchor.px);
        self.scroll.set_offset(point(px(0.), px(y)));
    }

    /// 目录当前高亮那一轮的起点 entry（durable id）。前插之后按它重绑下标。
    fn current_round_id(&self) -> Option<String> {
        let groups = self.nav_groups();
        let round = groups
            .iter()
            .flat_map(|g| g.rounds.iter())
            .find(|r| r.index == self.nav.current)?;
        crate::history::key(self.entries.get(round.entry_index)?)
    }

    /// 历史前插之后把目录高亮按 durable id 找回来 —— 轮次序号整段前移了，
    /// 高亮不重绑就会指到别的轮次上（#100 判据 3）。
    fn rebind_nav_current(&mut self, entry: &str) {
        let Some(at) = crate::paging::index_of(&self.entries, entry) else {
            return;
        };
        let groups = self.nav_groups();
        // 「最后一个起点不晚于它的轮次」：轮次按 `entry_index` 升序，走到头就停
        // （`filter(..).last()` 要白扫一遍整列，目录几百行时没必要）。
        let mut current = None;
        for round in groups.iter().flat_map(|g| g.rounds.iter()) {
            if round.entry_index > at {
                break;
            }
            current = Some(round.index);
        }
        if let Some(index) = current {
            self.nav.current = index;
        }
    }

    /// 当前高亮跟着主视图走（**只有一套「当前正文」**）。
    pub(crate) fn nav_spy(&mut self, cx: &mut Context<Self>) {
        let groups = self.nav_groups();
        if groups.is_empty() {
            return;
        }
        let from = self.nav.from_of(self.entries.len());
        let offset = self.scroll.offset();
        let bounds = self.scroll.bounds();
        let max_offset = self.scroll.max_offset();
        // 顶部 80px 那条线：最后一个越过它的用户消息就是「正在读的那轮」。
        // 贴底例外 —— 那时在看最新一轮，而它未必过了那条线。
        let viewport_h = bounds.size.height.as_f32();
        let at_bottom = -offset.y.as_f32() + viewport_h >= -max_offset.y.as_f32() - 4.0;
        let line = -offset.y.as_f32() + 80.0;
        let mut current = groups[0].rounds[0].index;
        for (i, e) in self.entries.iter().enumerate().skip(from) {
            if e.kind != "pi.user" {
                continue;
            }
            let b = self
                .nav_child_of(i)
                .and_then(|ix| self.scroll.bounds_for_item(ix));
            let Some(b) = b else { continue };
            if b.top().as_f32() > line {
                break;
            }
            if let Some(r) = groups
                .iter()
                .flat_map(|g| g.rounds.iter())
                .find(|r| r.entry_index == i)
            {
                current = r.index;
            }
        }
        if at_bottom && let Some(r) = groups.iter().flat_map(|g| g.rounds.iter()).last() {
            current = r.index;
        }
        let group = groups
            .iter()
            .find(|g| g.rounds.iter().any(|r| r.index == current))
            .map(|g| g.label.clone());
        let changed = self.nav.current != current;
        self.nav.current = current;
        // 自动展开当前组：H 单做时「正文在动、目录里找不到我」的那个坑。
        if let Some(g) = group {
            self.nav.reveal(&g);
        }
        if changed {
            // 目录自己别滚离视线：当前那组跟着进视口。
            if let Some(gi) = groups
                .iter()
                .position(|g| g.rounds.iter().any(|r| r.index == current))
            {
                self.nav.nav_scroll.scroll_to_top_of_item(gi);
            }
            cx.notify();
        }
    }

    /// 目录点一行。**只有一个落点：主视图**。
    ///
    /// 那一轮在窗口里就直接滚过去；在窗口外（比 `from` 更早）就把窗口往上扩到它，
    /// 再滚过去 —— 窗口一旦扩了就不收回来，顶栏给「收起，回到最近」还原成
    /// 最近 `KEEP` 条（原来的全量历史抽屉已删，见 `decisions.md` 2026-12-18）。
    pub(crate) fn nav_jump(&mut self, index: usize, _group: String, cx: &mut Context<Self>) {
        let groups = self.nav_groups();
        let Some(r) = groups
            .iter()
            .flat_map(|g| g.rounds.iter())
            .find(|r| r.index == index)
            .cloned()
        else {
            return;
        };
        self.nav.current = index;
        let from = self.nav.from_of(self.entries.len());
        if r.entry_index < from {
            self.nav.main_from = Some(r.entry_index);
        }
        if let Some(ix) = self.nav_child_of(r.entry_index) {
            self.scroll.scroll_to_top_of_item(ix);
        }
        cx.notify();
    }

    /// 主视图顶上那条「更早的 N 条」：把窗口一直扩到第 0 条（已经加载的那些全摆开）。
    ///
    /// 更早的页由 `paging_scroll` 在滚到顶时自动补，这里**不发请求、不猜游标**。
    pub(crate) fn nav_expand_all(&mut self, cx: &mut Context<Self>) {
        self.nav.main_from = Some(0);
        cx.notify();
    }

    /// 顶栏「收起，回到最近」：窗口还原成最近 `KEEP` 条，视口回到底部。
    pub(crate) fn nav_collapse(&mut self, cx: &mut Context<Self>) {
        self.nav.main_from = None;
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    /// 折叠 / 展开「你问过的」目录列（demo `demo/nav-collapse` 方案 1）。
    ///
    /// 纯界面动作：不碰引擎、不存盘，也不碰 `SessionNav`（窗口 / 折叠组 / 高亮）——
    /// 列折叠是「这条列占地方」，主视图窗口是「我读到哪一轮」，两件事分开。
    pub(crate) fn nav_toggle_column(&mut self, cx: &mut Context<Self>) {
        self.nav_folded = !self.nav_folded;
        cx.notify();
    }

    pub(crate) fn nav_toggle_fold(&mut self, cx: &mut Context<Self>) {
        let groups = self.nav_groups();
        let current_label = groups
            .iter()
            .find(|g| g.rounds.iter().any(|r| r.index == self.nav.current))
            .map(|g| g.label.as_str());
        let keys = crate::nav_ui::fold_targets(&groups, current_label);
        let any_open = keys.iter().any(|k| !self.nav.closed.contains(k));
        for k in keys {
            if any_open {
                self.nav.closed.insert(k);
            } else {
                self.nav.closed.remove(&k);
            }
        }
        cx.notify();
    }

    pub(crate) fn nav_toggle_group(&mut self, label: String, cx: &mut Context<Self>) {
        if !self.nav.closed.remove(&label) {
            self.nav.closed.insert(label);
        }
        cx.notify();
    }

    // ── 列表 / 气泡 ─────────────────────────────────────────

    /// 只在「连引擎中 / 连不上」时占一行。
    ///
    /// 会话数量原来也在这儿（`N 个会话`），现在搬进搜索框右端（`render_search_box` 的
    /// `suffix`）—— 两行并成一行，列表多出 20px。
    fn status_line(&self, _cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.loading {
            return Some(crate::states::inline(crate::states::Phase::loading(
                "正在连引擎",
            )));
        }
        let e = self.error.as_ref()?;
            // 连不上就告诉用户「改哪个文件」，别让他猜。
            // 没找到配置时把**找过的地方**全列出来 —— 只说「没找到」等于让人干瞪眼。
            let hint = match Config::path() {
                Some(p) => format!("配置文件：{}", p.display()),
                None => format!(
                    "没找到配置文件，找过：{}",
                    Config::candidates()
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(" · ")
                ),
            };
            Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(t().d(4.))
                    .text_size(t().fs(12.))
                    .text_color(rgb(t().p.danger))
                    .child(format!("连不上：{e}"))
                    .child(
                        div()
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.muted))
                            .child(hint),
                    )
                    .into_any_element(),
            )
    }

    /// 空会话那一行上摆什么。
    ///
    /// 为什么不是「有预览就用预览、没有就空着」：149 条主线里 **142 条的 `last` 真的是空的**
    /// （`/v1/sessions/:id/entries` 返回 `{"items":[]}`，不是列表漏了字段），空着等于
    /// 149 行只有名字，而其中 36 条还重名。摆上元信息至少能区分「谁开的、在哪个目录、什么模型」。
    ///
    /// 顺序按「能不能区分」排，`#id` 放最前：它是唯一一个不重复的字段。
    fn meta_line(s: &Session) -> String {
        let mut bits = vec![format!("#{}", s.id)];
        if let Some(tpl) = s.template.as_deref() {
            if !tpl.trim().is_empty() {
                bits.push(tpl.to_string());
            }
        }
        if let Some(m) = short_model(s.model.as_deref()) {
            bits.push(m);
        }
        if let Some(c) = short_cwd(s.cwd.as_deref()) {
            bits.push(c);
        }
        bits.join(" · ")
    }

    /// 聊天顶栏那一格：透明人物，宽 22（取源 44）。
    fn head_avatar(&self, id: i64) -> AnyElement {
        let (show, _) = crate::avatar::HEAD;
        match self.avatar_render(id, crate::avatar::Consumer::Head) {
            Some((slot, w, h, render)) => div()
                .flex_none()
                .w(t().d(slot))
                .h(t().d(slot))
                .flex()
                .items_center()
                .justify_center()
                .child(img(ImageSource::Render(render)).w(t().d(w)).h(t().d(h)))
                .into_any_element(),
            None => div().flex_none().w(t().d(show as f32)).into_any_element(),
        }
    }

    /// 会话行那一格头像：透明人物，宽 28（取源 56），高按人物比例。
    ///
    /// slot 宽固定 `INBOX`：人物是竖条，高由比例算，不撑列表行；没图时留同宽的空槽
    /// —— 名字不会因为「头像迟到」左右跳。
    fn row_avatar(&self, id: i64) -> AnyElement {
        let (show, _) = crate::avatar::INBOX;
        match self.avatar_render(id, crate::avatar::Consumer::Inbox) {
            Some((slot, w, h, render)) => div()
                .flex_none()
                .w(t().d(slot))
                .h(t().d(slot))
                .flex()
                .items_center()
                .justify_center()
                .child(img(ImageSource::Render(render)).w(t().d(w)).h(t().d(h)))
                .into_any_element(),
            None => div().flex_none().w(t().d(show as f32)).into_any_element(),
        }
    }

    fn session_row(&self, s: &Session, q: &str, cx: &mut Context<Self>) -> AnyElement {
        // 预览只是拿来做「有没有内容」的判断：**内容本身不再进列表**（2026-12-07 拍板，
        // 列表只留标题）。摘要的生成出口没变（`history::list_preview` 单一口径），
        // 会话搜索的预览栏还用它（`search.rs`）。
        let preview = crate::history::list_preview(s.last.as_ref());
        let selected = self.selected == Some(s.id);
        // `busy` 是 `"queued" | "running" | <task kind> | null`，不是布尔（`wire.md`）。
        let busy = s.busy.is_some();
        let id = s.id;
        let pinned = self.pins.contains(&id);
        // 置顶和归档都在 qrd3wh，但门不能串在一起：
        // 置顶服务没连上时菜单照样要挂上，只是那一项画成禁用态（见 `archive_menu`）。
        let pins_available = self.pins_client.is_some();

        // 左竖条常驻、平时是透明色：hover 时只换颜色，不换边框宽度 ——
        // 换成「hover 才加 2px 边框」的话，鼠标划过的瞬间整行文字会右移 2px。
        // 下边线放在外层（边框只有一种颜色，跟竖条共用会被 hover 一起染上）。
        //
        // `min_h(56)`：没有第二行内容的行（只有工具输出的）也跟别人一样高，列表才成一列节奏。
        let row = div()
            .flex()
            .flex_col()
            .justify_center()
            .min_h(t().d(56.))
            .pl(t().d(8.))
            .pr(t().d(10.))
            .py(t().d(6.))
            .gap(t().d(2.))
            .border_l(t().d(2.))
            .border_color(rgba(t().p.transparent))
            .when(selected, |el| el.bg(rgb(t().p.selected)))
            // 选中态优先：鼠标划在最上面那条时不把它的底色盖掉（`hover` 是后画的，
            // 不加这个条件会盖）。
            .when(!selected, |el| {
                el.hover(|s| {
                    s.bg(rgb(t().p.row_hover))
                        .border_color(rgb(t().p.accent))
                })
            })
            // 一行里三样东西：📌 / 名字 / 分支角标 / 时间。左半边 `flex_1` 占满并 truncate，
            // 右半边 `flex_none` 顶到右边 —— 谁都不会被谁顶出去（比 absolute 好使，也不会重叠）。
            .child(
                div()
                    .flex()
                    .w_full()
                    .items_center()
                    .gap(t().d(6.))
                    // 头像：透明人物（不画底 / 边 / 圆角），紧裁后按宽度缩。
                    .child(self.row_avatar(id))
                    // 📌 用 lucide 的 Pin（AllAssets 里有）
                    .when(pinned, |el| {
                        el.child(
                            Icon::new(IconName::Pin)
                                .text_color(rgb(t().p.ok_fg))
                                .size(t().d(13.)),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .child(Self::hl_line(&s.name, q, None, None)),
                    )
                    // 搜的时候多一个小标签：这一条是名字命中的还是内容命中的。
                    // 不搜的时候不占地方（`when` 整块不渲染）。
                    .when(!q.is_empty(), |el| {
                        el.children(crate::search::hit(s, q).map(|w| {
                            div()
                                .flex_none()
                                .px(t().d(3.))
                                .rounded(t().r(3.))
                                .border(t().d(1.))
                                .border_color(rgb(t().p.line_soft))
                                .text_size(t().fs(10.))
                                .text_color(rgb(t().p.faint))
                                .child(w.label())
                        }))
                    })
                    // 别用 `⑂`：雅黑里没这个字形，会退化成别的样子。
                    .when(self.descendant_count(id) > 0, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .text_size(t().fs(11.))
                                .text_color(rgb(t().p.accent))
                                .child(format!("{} 分支", self.descendant_count(id))),
                        )
                    })
                    .children(when_text(s.updated_at).map(|when| {
                        div()
                            .flex_none()
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.muted))
                            .child(when)
                    }))
                    // 机器角标：`machine` 有值就说明这条不是本机跑的（`j1900` / `9996696`）。
                    // 元信息那行里**不再重复**它 —— 同一行写两遍等于把噪声翻倍。
                    .children(s.machine.as_deref().filter(|m| !m.trim().is_empty()).map(|m| {
                        div()
                            .flex_none()
                            .px(t().d(3.))
                            .rounded(t().r(3.))
                            .border(t().d(1.))
                            .border_color(rgb(t().p.line_soft))
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.muted))
                            .child(m.to_string())
                    })),
            )
            // 第二行只有一个出口：左边是「正在输入…」或**空**（内容不再画），
            // 右边是未读红点（`flex_none`）。
            //
            // 早先拆成两个分支、红点挂在 `flex_col` 上，结果红点被拉伸成整条红带
            // —— 列容器里加子元素就是铺满宽度，红点得装在一个 `justify_end` 的横排里。
            .child(
                div()
                    .flex()
                    .w_full()
                    .items_center()
                    .gap(t().d(6.))
                    .child(if busy {
                        // 忙闲：一句「正在输入…」+ 一个小圆点。比一个「忙」字可读。
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .flex()
                            .items_center()
                            .gap(t().d(4.))
                            .child(
                                div()
                                    .flex_none()
                                    .size(t().d(6.))
                                    .rounded(t().r(3.))
                                    .bg(rgb(t().p.accent)),
                            )
                            .child(
                                div()
                                    .text_size(t().fs(12.))
                                    .text_color(rgb(t().p.accent))
                                    .child("正在输入…"),
                            )
                            .into_any_element()
                    } else if preview.is_empty() {
                        // 空会话：写元信息（`#id · 模板 · 模型 · cwd`），不写「空」两个字
                        // ——「空」在 149 行里重复 142 次，跟空白一样没信息量。
                        // 这行**不是对话内容**（是这条会话的标签），照旧画。
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .truncate()
                            .text_size(t().fs(12.))
                            .text_color(rgb(t().p.faint))
                            .child(Self::meta_line(s))
                            .into_any_element()
                    } else {
                        // 有内容但不画 —— 也**不留空行**（第二行只留给状态与红点）。
                        // 行高自然回落到 `min_h(56)`；`justify_center` 会把标题居中，
                        // 于是「没有内容的行」跟「原本就没有内容的行」长得一样。
                        div().flex_1().min_w(t().d(0.)).into_any_element()
                    })
                    .children(self.unread_badge(id)),
            );

        // 外层只负责两件事：下边线和点击。`.id()` 把 Div 转成 Stateful<Div>，
        // on_click 只存在于后者。
        let row = div()
            .w_full()
            .border_b(t().d(1.))
            .border_color(rgb(t().p.line_strong))
            .id(ElementId::Name(format!("sess-{id}").into()))
            .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                // 点了一行，键盘也算停在列表上：接着按 ↑↓ 应该继续换会话，
                // 而不是回到搜索框重新开始。
                this.list_keys = true;
                this.choose_session(id, cx);
            }))
            .child(row);

        // 右键菜单：打开 / 置顶 / ─── / 更多 › / 重命名 / 复制名字 / 导出 Markdown… /
        // ─── / 新建分支。
        // 「更多」里的归档 / 撕原件是**独立一层**的子菜单（见 `archive_menu.rs`），
        // 条目顺序、文案、动作映射都在那个模块里；这里只把产出的动作送回 `Desktop`。
        //
        // 菜单**永远挂上**：归档 / 撕原件 / 复制都走 qrd3wh，和置顶服务无关 ——
        // 早先按 `pins_client` 判了一刀，置顶一挂就整摞菜单（含「更多 › 归档」）
        // 跟着消失（评审必修 1）。置顶不可用时由 `archive_menu` 把那一条画成禁用态。
        //
        // 只能在链尾分支：`context_menu()` 返回的是 `ContextMenu<Stateful<Div>>`，
        // 换个类型就没法再串 `when`（类型对不上）。
        let this = cx.entity().downgrade();
        let target = crate::archive_menu::SessionTarget::new(id, s.name.clone());
        row.context_menu(move |menu, window, cx| {
            let this = this.clone();
            crate::archive_menu::build_menu(
                menu,
                window,
                cx,
                &target,
                pinned,
                pins_available,
                move |action, cx| {
                    let _ = this.update(cx, |this, cx| this.on_session_menu(action, cx));
                },
            )
        })
        .into_any_element()
    }

    /// 会话行右键菜单的出口（票 #5 / #6）。
    ///
    /// 每一项点下去都必须有可见结果（AGENTS：「按钮点下去没反应…都算 bug」）：
    /// 打开换会话、置顶写进内核、归档 / 撕原件走引擎、复制写剪贴板后弹确认、
    /// 导出拼一份 `.md` 落下载目录后弹路径。
    pub(crate) fn on_session_menu(
        &mut self,
        action: crate::archive_menu::SessionMenuAction,
        cx: &mut Context<Self>,
    ) {
        use crate::archive_menu::SessionMenuAction as A;
        match action {
            A::Open { id } => self.choose_session(id, cx),
            A::TogglePin { id } => self.toggle_pin(id, cx),
            A::CopyName { name } => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(name.clone()));
                log::info!("复制会话名字：{name}");
                // 写剪贴板本身没有可见结果（Wayland 上还可能被合成器丢掉），
                // 所以必须给一句确认 —— 否则就是「点下去像没反应」。
                self.notify("已复制会话名字", NoticeKind::Info, cx);
            }
            A::CopyId { id } => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(id.to_string()));
                log::info!("复制会话 id：{id}");
                self.notify("已复制会话 id", NoticeKind::Info, cx);
            }
            A::Export { id, name } => self.export_markdown(id, &name, cx),
            A::Archive { id, name } => self.archive_session(id, &name, cx),
            A::ArchiveAndPurge { id, name } => {
                // 右键一步到位：先弹红框，确认后先归档、成功再撕（true）。
                self.purge_confirm.request(id, name, true);
                cx.notify();
            }
            A::Rename { id } => self.open_rename(id, cx),
            A::Fork { id } => self.fork_session(id, cx),
        }
    }

    /// `导出 Markdown…`（票 #64 / demo 09-A）：把这条会话的全部历史拼成一份 `.md`
    /// 落进 `templates::export_dir()`（`~/下载` / `~/Downloads` / 家目录）。
    ///
    /// 右键的那条**可能不是当前打开的**，所以单独 `GET /v1/entries` 现拉，
    /// 不先 `select_session` —— 那会当着用户的面把聊天区换掉（笔记 §6 09-A）。
    ///
    /// 文件名 `<会话名>-<日期>.md` 已存在就覆盖：同一条会话同一天导两次，
    /// 下载目录里不该长出一串 `-1`、`-2`。
    fn export_markdown(&mut self, id: i64, name: &str, cx: &mut Context<Self>) {
        // 前置条件每一个都给出可见原因：没引擎 / 没后台线程 / 列表里找不到该会话，
        // 全都 `notify` 红字，不静默返回（AGENTS：「点下去没反应算 bug」）。
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", NoticeKind::Error, cx);
            return;
        };
        let Some(handle) = crate::TOKIO.get().cloned() else {
            self.notify("导出任务起不来：后台线程没就绪", NoticeKind::Error, cx);
            return;
        };
        let Some(session) = self.sessions.iter().find(|s| s.id == id).cloned() else {
            self.notify(format!("找不到会话 #{id}，列表可能刚刷新过"), NoticeKind::Error, cx);
            return;
        };

        log::info!("导出 Markdown：#{id} {name}");
        self.notify(format!("正在导出「{name}」…"), NoticeKind::Info, cx);
        cx.spawn(async move |this, cx| {
            // 拉历史走 tokio（跟 `select_session_inner` 同一条路），不在 gpui 执行器里 await。
            let fetched = handle.clone().spawn(async move { engine.entries(id).await }).await;
            let entries = match fetched {
                Ok(Ok(entries)) => entries,
                Ok(Err(e)) => {
                    let _ = this.update(cx, |this, cx| {
                        log::warn!("导出拉不到 #{id} 的 entries：{e}");
                        this.notify_error(&e, cx);
                    });
                    return;
                }
                Err(e) => {
                    let _ = this.update(cx, |this, cx| {
                        this.notify(format!("导出任务挂了：{e}"), NoticeKind::Error, cx)
                    });
                    return;
                }
            };

            // 引擎给的新的在前，文件里要旧的在上。**拼串 + 写盘整段都在 tokio 上**：
            // `cx.spawn` 跑在前台执行器（= UI 线程），一部长会话的 Markdown 拼完再
            // `fs::write` 会把窗口卡住（评审 2026-12-05 P0-6 —— 以前的注释写着「都在
            // 后台」，实际只有 `entries()` 走了 tokio）。回 UI 只做 `notify`。
            let written = handle
                .spawn(async move {
                    let mut items = entries.items;
                    items.reverse();
                    let opts = crate::export::Opts::now();
                    let doc = crate::export::export_markdown(&session, &items, opts.clone());
                    let path = crate::export::export_path(&session.name, &opts.stamp);
                    let res = std::fs::write(&path, doc.as_bytes());
                    (session.id, path, res)
                })
                .await;
            let _ = this.update(cx, |this, cx| match written {
                Ok((sid, path, Ok(()))) => {
                    log::info!("已导出 #{sid} 到 {}", path.display());
                    this.notify(format!("已导出到 {}", path.display()), NoticeKind::Info, cx);
                }
                Ok((_, path, Err(e))) => {
                    log::warn!("导出写不进 {}：{e}", path.display());
                    this.notify(
                        format!("写不进 {}：{e}", path.display()),
                        NoticeKind::Error,
                        cx,
                    );
                }
                // 后台任务没跑完（进程在退 / runtime 停了）：说一句，别静默。
                Err(e) => {
                    this.notify(format!("导出任务没跑完：{e}"), NoticeKind::Error, cx);
                }
            });
        })
        .detach();
    }

    /// `新建分支`：省掉 `entryId` / `name` 直接分叉 —— 引擎按「从最后一条」处理，
    /// 名字给默认（见 `wire.md` 的 `POST /v1/sessions/:id/fork`）。
    ///
    /// 成功后重拉列表（新分支要出现在分支视图里）+ 选中新会话 + 切盘上那只眼，
    /// 跟「新建盘面建完就进去」一套。失败弹引擎 `{error}` 原文。
    fn fork_session(&mut self, id: i64, cx: &mut Context<Self>) {
        self.fork_session_at(id, None, None, cx);
    }

    /// Desk fork：从 `entry`（`None` = 最后一条）开一条新分支，成功后**直接进去**。
    ///
    /// 用户拍板（2026-12-18）：入口在工具卡的铭牌 / 摘要卡卡头，面板是居中弹窗，
    /// 落点就是这条 —— 分叉完选中新会话（force=true）+ 重拉列表，不等第二下。
    ///
    /// 失败原样弹引擎的话：会话在跑 → `409 session is busy; fork after it settles`；
    /// 分叉点不存在 → 404。客户端不重试、不改写（`EngineError` 的 `retryable` 早判过）。
    fn fork_session_at(
        &mut self,
        id: i64,
        entry: Option<i64>,
        name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        log::info!(
            "新建分支：从 #{id} {} 分叉（名字 {:?}）",
            entry.map(|e| format!("#{e}"))
                .unwrap_or_else(|| "最后一条".into()),
            name
        );
        self.run_engine(
            cx,
            &format!("新建分支没成：{id}"),
            &format!("新建分支任务挂了：{id}"),
            async move {
                let forked = engine.fork(id, entry, name.as_deref()).await?;
                let _ = engine.set_selection(Some(forked.id)).await;
                Ok(forked)
            },
            move |this, forked, cx| {
                this.fork_at = None;
                let at_text = forked
                    .at_id()
                    .map(|at| format!("#{at}"))
                    .unwrap_or_else(|| "最后一条".into());
                this.notify(
                    format!("已新建分支 · 从 {at_text} 分叉"),
                    NoticeKind::Info,
                    cx,
                );
                // 新会话在列表里是 `parent != null` 的分支：重拉列表它才出现；
                // 然后直接进去（force=true，万一点之前正好选着它也要重新载入）。
                this.reload_sessions(None, cx);
                this.choose_session(forked.id, cx);
                // 继承段直接按「已知父子」拉（新会话还没进 `self.sessions`，
                // 走列表查父会查空 → 分支会话看起来是空的）。
                if let (Some(parent), Some(at)) = (Some(id), forked.at_id()) {
                    this.load_inherited_from(parent, at, cx);
                }
                // 分支视图**开着**时直接把根换到父会话；关着时记一笔一次性提示，
                // 等用户点「⑂ 分支」再用 —— 那时 `self.selected` 已经是新叉，
                // 拿它当根只会显示「还没有分支」（新叉自己没子）。
                this.fork_root_hint = Some(id);
                if this.branches {
                    this.branch_of = Some(id);
                    cx.notify();
                }
            },
            Self::notify_engine_failure,
        );
    }

    /// Desk fork：给某次**已经有结果**的调用开分叉面板（铭牌上的「⑂ 分叉」）。
    ///
    /// 还在跑的调用没有结果 entry：入口不画（`tool_fork_chip` 只在 `run.entry` 有值时出），
    /// 这里再兜一次 —— 引擎也只在会话空闲时才让分叉（409）。
    fn ask_fork(&mut self, run: &crate::live::ToolRun, cx: &mut Context<Self>) {
        let Some(current) = self.selected else { return };
        let Some(entry) = run.entry else {
            self.notify(
                "这次调用还没有结果，等它跑完再分叉",
                NoticeKind::Info,
                cx,
            );
            return;
        };
        let session_name = |this: &Self, id: i64| {
            this.sessions
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.name.clone())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| format!("会话 {id}"))
        };
        // 分叉点属于**哪条会话**：本会话自己的 entry → 本会话；
        // 继承段（父会话到分叉点为止）里的 entry → 父会话（从同一个点再开一条兄弟分支）。
        let in_own = self
            .entries
            .iter()
            .any(|e| e.id.as_i64() == Some(entry));
        let inherited_owner = (!in_own).then(|| {
            self.inherited
                .as_ref()
                .filter(|inh| inh.entries.iter().any(|e| e.id.as_i64() == Some(entry)))
                .map(|inh| inh.parent)
        }).flatten();
        let owner = inherited_owner.unwrap_or(current);
        let from = session_name(self, owner);
        let name = ForkPoint::default_name(&from, &run.name);
        self.fork_at = Some(ForkPoint {
            session: owner,
            entry,
            tool: run.name.clone(),
            from,
            name,
        });
        // 名字框初值 + 抢焦点在渲染那一帧做（要 `window`，见 `fork_fresh`）。
        self.fork_fresh.set(true);
        log::info!(
            "分叉面板：从 #{owner} 的 entry #{entry}（{}，{}）",
            run.name,
            if inherited_owner.is_some() { "继承段" } else { "本会话" }
        );
        cx.notify();
    }

    /// 关掉分叉面板（遮罩 / 取消 / ✕ / Esc 都走这里，状态只有一个出口）。
    fn close_fork(&mut self, cx: &mut Context<Self>) {
        if self.fork_at.take().is_some() {
            cx.notify();
        }
    }

    // ── 路线图弹窗（Obsidian Graph View 风格，`graph_view.rs`）──────────────

    /// 打开路线图：画 `root` 那棵家族（根 + 全部后代）。
    pub(crate) fn open_graph(&mut self, root: i64, cx: &mut Context<Self>) {
        self.graph_root = Some(root);
        let data = self.graph_data();
        self.graph_view.open_with(&data);
        log::info!(
            "路线图：根 {root}，{} 节点 / {} 边",
            data.nodes.len(),
            data.links.len()
        );
        cx.notify();
    }

    pub(crate) fn close_graph(&mut self, cx: &mut Context<Self>) {
        if self.graph_view.is_open() {
            self.graph_view.close();
            cx.notify();
        }
    }

    /// 每帧从会话列表拍一份图数据（开着时每帧重拍：轮询回来新会话要能长出来）。
    pub(crate) fn graph_data(&self) -> crate::graph_view::GraphData {
        let Some(root) = self.graph_root else {
            return crate::graph_view::GraphData::default();
        };
        crate::graph_view::collect_data(&self.sessions, root)
    }

    /// 路线图弹窗层（遮罩 + 弹窗本体）。挂在整窗 `body`（relative）上 ——
    /// 弹窗按**窗口几何**定位 absolute，要 window 大小的坐标系。
    fn graph_layer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if !self.graph_view.is_open() {
            return div().into_any_element();
        }
        let win = window.bounds();
        let w = (win.size.width.as_f32() * 0.9).min(880.);
        let h = win.size.height.as_f32() * 0.88;
        let popup = gpui::Bounds {
            origin: gpui::point(
                px((win.size.width.as_f32() - w) / 2.),
                px(win.size.height.as_f32() * 0.03),
            ),
            size: gpui::size(px(w), px(h)),
        };
        let canvas = gpui::Bounds {
            origin: gpui::point(
                px(popup.origin.x.as_f32()),
                px(popup.origin.y.as_f32()
                    + crate::graph_view::HEAD_H
                    + crate::graph_view::TOOL_H),
            ),
            size: gpui::size(px(w), px(h - crate::graph_view::HEAD_H - crate::graph_view::TOOL_H - crate::graph_view::FOOT_H)),
        };
        let data = self.graph_data();
        // 外层必须是**满窗的绝对容器**：弹窗 / 遮罩里的 `.absolute()` 是相对它解析的
        // （套一层普通 div 的话，它是流里一个零尺寸盒子，绝对子元素会被摆到窗外 ——
        // 表现得就像「点了没反应」）。`compaction` 那层是同一个写法。
        div()
            .absolute()
            .inset_0()
            .child(crate::graph_view::scrim(cx))
            .child(crate::graph_view::render(
                &mut self.graph_view,
                &data,
                popup,
                canvas,
                cx,
            ))
            .into_any_element()
    }

    /// 画布事件 → 图状态。坐标已由 `graph_view::render` 的回调换算成画布 local。
    pub(crate) fn graph_mouse_down(&mut self, local: (f32, f32), cx: &mut Context<Self>) {
        let data = self.graph_data();
        let _ = self.graph_view.on_mouse_down(local, &data);
        cx.notify();
    }

    pub(crate) fn graph_mouse_move(&mut self, local: (f32, f32), cx: &mut Context<Self>) {
        let data = self.graph_data();
        self.graph_view.on_mouse_move(local, &data);
        cx.notify();
    }

    pub(crate) fn graph_mouse_up(&mut self, local: (f32, f32), cx: &mut Context<Self>) {
        let data = self.graph_data();
        if let Some(id) = self.graph_view.on_mouse_up(local, &data) {
            // 点节点 = 打开那条会话，顺手收图（用户要看的就是它）。
            self.graph_view.close();
            self.choose_session(id, cx);
            return;
        }
        cx.notify();
    }

    pub(crate) fn graph_scroll(&mut self, local: (f32, f32), dy: f32, cx: &mut Context<Self>) {
        self.graph_view.on_scroll(local, dy);
        cx.notify();
    }

    pub(crate) fn graph_relayout(&mut self, cx: &mut Context<Self>) {
        self.graph_view.relayout();
        cx.notify();
    }

    /// 面板上的「开分支」：名字用面板里那份（可能改过），trim 后空就拦下。
    fn do_fork(&mut self, cx: &mut Context<Self>) {
        let Some(point) = self.fork_at.clone() else { return };
        let name = point.name.trim().to_string();
        if name.is_empty() {
            self.notify("分支名字不能是空的", NoticeKind::Info, cx);
            return;
        }
        self.fork_at = None;
        self.fork_session_at(point.session, Some(point.entry), Some(name), cx);
    }

    /// Desk fork：拉一条分支会话的**继承段**（父会话 `id <= at` 的 entry）。
    ///
    /// 引擎 0.1.50 不返回子会话的父链历史（`entries: []`），这一段只能客户端拼：
    /// 拉父会话（一页 1000，引擎上限）→ 截到分叉点（含它）→ 老的在前。
    /// **只读展示**：不并进 `self.entries`、不参与分页与排除投影。
    /// 拉不到就留空（日志一行），不把「没拉到的」画成「空的历史」。
    fn load_inherited(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(session) = self.sessions.iter().find(|s| s.id == id) else {
            return;
        };
        let Some(parent) = session.parent.clone() else {
            return;
        };
        let Some(at) = parent.at.as_ref().and_then(|at| match at {
            serde_json::Value::Number(n) => n.as_i64(),
            serde_json::Value::String(s) => s.parse().ok(),
            _ => None,
        }) else {
            log::warn!("会话 {id} 有 parent 但没有分叉点，继承段跳过");
            return;
        };
        self.load_inherited_from(parent.id, at, cx);
    }

    /// 已知「子 ← 父 @ at」时直接拉继承段（分叉刚回来的那条路 —— 那时新会话还没进
    /// `self.sessions`，靠列表查父会查空）。
    fn load_inherited_from(&mut self, parent_id: i64, at: i64, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else { return };
        let Some(handle) = crate::TOKIO.get().cloned() else { return };
        let name = self
            .sessions
            .iter()
            .find(|s| s.id == parent_id)
            .map(|s| s.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| format!("会话 {parent_id}"));
        self.inherited_gen = self.inherited_gen.wrapping_add(1);
        let generation = self.inherited_gen;
        cx.spawn(async move |this, cx| {
            let page = handle
                .spawn(async move { engine.entries_page(parent_id, Some(1000), None).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                // 已经切走 / 又分了一次叉：迟到的回包不认。
                if this.inherited_gen != generation {
                    return;
                }
                match page {
                    Ok(Ok(page)) => {
                        let entries = crate::history::inherited_upto(&page.items, at);
                        log::info!(
                            "继承段：父会话 {} 的 {} 条（截到 #{}，共 {} 条）",
                            parent_id,
                            page.items.len(),
                            at,
                            entries.len()
                        );
                        this.inherited = Some(Inherited {
                            parent: parent_id,
                            at,
                            name,
                            entries,
                        });
                        cx.notify();
                    }
                    Ok(Err(e)) => log::warn!("继承段没拉到（父会话 {}）：{e}", parent_id),
                    Err(e) => log::warn!("继承段任务挂了（父会话 {}）：{e}", parent_id),
                }
            });
        })
        .detach();
    }

    /// 未读数红点。0 条就返回 `None`（别画个「0」在那儿）。
    ///
    /// `99+` 封顶：条数到三位数对谁都没信息量。
    fn unread_badge(&self, id: i64) -> Option<AnyElement> {
        let n = self.unread.count(id);
        if n == 0 {
            return None;
        }
        Some(
            div()
                .flex_none()
                .min_w(t().d(18.))
                .h(t().d(18.))
                .px(t().d(5.))
                .rounded(t().r(9.))
                .bg(rgb(t().p.badge))
                .flex()
                .items_center()
                .justify_center()
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.on_accent))
                .child(if n > 99 {
                    "99+".to_string()
                } else {
                    n.to_string()
                })
                .into_any_element(),
        )
    }

    /// 聊天区顶部那颗「⑂ 分支」。
    ///
    /// 点一下：左列从「全部会话」切成「这条会话的分支」；再点一下切回去。
    /// 没有分支也照样画（灰的），点进去是空状态「还没有分支」——
    /// 按钮时有时无会让人以为功能坏了。
    fn branch_button(&self, id: i64, cx: &mut Context<Self>) -> AnyElement {
        // 数字说的是**当前这个视图**有几条分支：开了分支视图就报根的数字，
        // 不然点到一条末端分支时角标会变成 0，看着像「视图空了」。
        let n = match (self.branches, self.branch_of) {
            (true, Some(root)) => self.descendant_count(root),
            _ => self.descendant_count(id),
        };
        let on = self.branches;
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(t().d(5.))
            .px(t().d(10.))
            .h(t().d(28.))
            .rounded(t().r(6.))
            .border_1()
            .border_color(rgb(if on { t().p.accent } else { t().p.line_strong }))
            .bg(rgb(if on { t().p.accent } else { t().p.panel }))
            .text_size(t().fs(13.))
            .text_color(rgb(if on { t().p.on_accent } else { t().p.text_2 }))
            .id(ElementId::Name("branch-toggle".into()))
            .cursor_pointer()
            .hover(|el| el.bg(rgb(if on { t().p.accent_hover } else { t().p.hover })))
            .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                if this.branches {
                    this.exit_branches(cx);
                } else {
                    // 刚 fork 过就优先锁到父会话；一次性，用完清掉。
                    let root = this
                        .fork_root_hint
                        .take()
                        .unwrap_or_else(|| this.selected.unwrap_or(id));
                    this.enter_branches(root, cx);
                }
            }))
            .child(
                Icon::new(IconName::GitBranch)
                    .with_size(Size::Size(t().d(15.)))
                    .text_color(rgb(if on { t().p.on_accent } else { t().p.text_2 })),
            )
            .child("分支")
            .children(if n > 0 {
                Some(
                    div()
                        .flex_none()
                        .px(t().d(5.))
                        .rounded(t().r(8.))
                        .bg(rgb(if on {
                            t().p.accent_hover
                        } else {
                            t().p.chat_bg
                        }))
                        .text_size(t().fs(11.))
                        .child(format!("{n}")),
                )
            } else {
                None
            })
            .into_any_element()
    }

    // ── Desk-A2（#81）：工具时间线（v4 demo 方案 11a：状态摘要卡 ↔ 11 时间轴）──
    //
    // 语义归 `live.rs` 的 `ToolRun`（durable callId、set/append 分家、快照冻结），
    // 口径归 `tool_ui`（纯函数：状态 → 类别 / 耗时 / park 说法 / 父子分组），
    // 这里只画。**没有一处按到达顺序猜状态**，没有一处自己算时长。

    /// 结果 entry 里的那条 durable 事实（耗时 / 名字）。
    ///
    /// 按 **callId** 对账，不按 entry id：嵌套调用的结果根本不在 entry 里
    /// （`NestedCallDoc` 只在调用方进程里，`decisions.md` Desk-A2 判据 3）。
    fn tool_fact(&self, run: &crate::live::ToolRun) -> Option<crate::history::ToolFact> {
        self.entries.iter().find_map(|entry| {
            crate::history::tool_fact(entry)
                .filter(|fact| fact.call_id.as_deref() == Some(run.id.as_str()))
        })
    }

    /// 时间线卡片里的正文：结果 entry 到了就以它为准（原文，剥壳），
    /// 否则用实时累积的那份（`done` 之后冻结 —— `decisions.md` Desk-A2 判据 5）。
    ///
    /// 借用返回（`Cow`）：实时那份是 `run.output` 本身，不每帧克隆一遍正文
    /// （Desk-A11 判据 9 的正文是有上限的，但 16ms 一帧克隆仍是无谓的开销）。
    fn tool_body<'a>(&'a self, run: &'a crate::live::ToolRun) -> Option<std::borrow::Cow<'a, str>> {
        if let Some(entry) = self.entries.iter().find(|entry| {
            crate::history::tool_fact(entry)
                .and_then(|fact| fact.call_id)
                .is_some_and(|call_id| call_id == run.id)
        }) {
            let body = crate::md::strip_harness(entry.text.as_deref().unwrap_or_default());
            if !body.trim().is_empty() {
                return Some(std::borrow::Cow::Owned(body));
            }
        }
        if run.output.trim().is_empty() {
            None
        } else {
            Some(std::borrow::Cow::Borrowed(run.output.as_str()))
        }
    }

    /// 这张卡展开着没有：**默认按状态现算**（运行中 / 失败的展开），
    /// `closed_tools` / `open_tools` 只记用户手动拨过的那几张。
    fn tool_open(&self, run: &crate::live::ToolRun) -> bool {
        if self.closed_tools.contains(&run.id) {
            return false;
        }
        if self.open_tools.contains(&run.id) {
            return true;
        }
        matches!(
            crate::tool_ui::ToolState::of(run).tone(),
            crate::tool_ui::Tone::Run | crate::tool_ui::Tone::Bad
        )
    }

    fn tools_round(
        &self,
        tools: &[crate::live::ToolRun],
        key: &str,
        pane_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.round_open(key) {
            self.tools_timeline(tools, key, pane_w, cx)
        } else {
            self.tools_aggregate(tools, key, pane_w, cx)
        }
    }

    /// 这张卡展开着没有。**当前轮**的状态在 `tools_tree_open`（换轮会收回），
    /// 历史里每一轮各记一笔（`rounds_open`，按这一轮第一个 callId 认身份）。
    fn round_open(&self, key: &str) -> bool {
        if key == LIVE_ROUND {
            return self.tools_tree_open;
        }
        self.rounds_open.contains(key)
    }

    fn set_round_open(&mut self, key: &str, open: bool) {
        if key == LIVE_ROUND {
            self.tools_tree_open = open;
        } else if open {
            self.rounds_open.insert(key.to_string());
        } else {
            self.rounds_open.remove(key);
        }
    }

    /// 折叠态 = v4 demo 方案 **11a「状态摘要卡」**：一张卡说完「跑到哪了、最新输出、
    /// 谁嵌套在谁下、哪几条坏了」—— 分段条 + 计数 + 最新输出 + 嵌套面包屑 + 失败码。
    /// 点整张卡（或「展开 ▸」）回到方案 11 的时间轴（同一份 `live_tools`，不另算状态）。
    fn tools_aggregate(
        &self,
        tools: &[crate::live::ToolRun],
        key: &str,
        pane_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let narrow = pane_w < TOOL_CARD_NARROW_W;
        let account = crate::tool_ui::summary(tools);
        let groups = crate::tool_ui::groups(tools);
        let key = key.to_string();
        let click_key = key.clone();

        // task 号：本轮第一个顶层调用所在的任务（没有就 `—`，不编）。
        // 当前轮才有 task id；历史是从结果 entry 反推的，没有就整段不画（不写 `task —`）。
        let task_text = groups.first().and_then(|g| g.run.task_id).map(|id| format!("task {id}"));
        // 累计耗时：各调用 duration 之和（引擎不给本轮开始时刻，不编墙钟）。
        let total_ms: u64 = tools
            .iter()
            .filter_map(|run| crate::tool_ui::duration_ms(run, self.tool_fact(run).as_ref()))
            .sum();
        let dur_text = crate::tool_ui::dur_text((total_ms > 0).then_some(total_ms));

        // 最新输出 snippet：优先「正在跑」的那个的增量输出；没有就取最近有输出的；
        // 都没有 → 最近一条结果 entry 的正文兜底（快工具没有「正在长」的过程，不造假）。
        let snippet: Option<String> = tools
            .iter()
            .rev()
            .find(|run| {
                !run.output.is_empty()
                    && matches!(
                        crate::tool_ui::ToolState::of(run).tone(),
                        crate::tool_ui::Tone::Run
                    )
            })
            .or_else(|| tools.iter().rev().find(|run| !run.output.is_empty()))
            .map(|run| run.output.clone())
            .or_else(|| {
                self.entries.iter().rev().find_map(|entry| {
                    let fact = crate::history::tool_fact(entry)?;
                    let hit = tools
                        .iter()
                        .any(|run| run.id == fact.call_id.as_deref().unwrap_or("\u{0}"));
                    hit.then(|| entry.text.clone().unwrap_or_default())
                })
            })
            .map(|text| {
                // 只留尾部：snippet 是「现在长到哪」，不是完整输出（完整在时间轴铭牌里）。
                let n = text.chars().count();
                if n > 240 {
                    text.chars().skip(n - 240).collect()
                } else {
                    text
                }
            });

        // 嵌套面包屑：`script ▸ search ✓ 3.0s · read ▸ 8s · 结果不进顶层`。
        let nestlines: Vec<String> = groups
            .iter()
            .filter(|g| !g.kids.is_empty())
            .map(|g| {
                let kids = g
                    .kids
                    .iter()
                    .map(|kid| {
                        let glyph = match crate::tool_ui::ToolState::of(kid).tone() {
                            crate::tool_ui::Tone::Done => "✓",
                            crate::tool_ui::Tone::Run => "▸",
                            crate::tool_ui::Tone::Park => "⏸",
                            crate::tool_ui::Tone::Bad => "✕",
                            crate::tool_ui::Tone::Other => "·",
                        };
                        let dur =
                            crate::tool_ui::duration_ms(kid, self.tool_fact(kid).as_ref())
                                .map(|ms| format!(" {}", crate::tool_ui::dur_text(Some(ms))))
                                .unwrap_or_default();
                        format!("{} {}{}", kid.name, glyph, dur)
                    })
                    .collect::<Vec<_>>()
                    .join(" · ");
                format!("{} ▸ {} · 结果不进顶层", g.run.name, kids)
            })
            .collect();

        // 失败码 chips：本轮所有调用的诊断码，去重保序。
        let mut fail_codes: Vec<String> = Vec::new();
        for run in tools {
            if let Some(code) = crate::tool_ui::diag_code(run)
                && !fail_codes.contains(&code)
            {
                fail_codes.push(code);
            }
        }
        let segments: Vec<AnyElement> = [
            (crate::tool_ui::Tone::Done, ""),
            (crate::tool_ui::Tone::Run, ""),
            (crate::tool_ui::Tone::Park, ""),
            (crate::tool_ui::Tone::Bad, ""),
        ]
        .into_iter()
        .filter(|(tone, _)| account.ratio(*tone) > 0.0)
        .map(|(tone, _)| {
            div()
                .flex_none()
                .h_full()
                .w(relative(account.ratio(tone)))
                .bg(rgb(tool_tone_color(tone)))
                .into_any_element()
        })
        .collect();
        let legend = |tone: crate::tool_ui::Tone, glyph: &str, count: usize, label: &str| {
            div()
                .flex()
                .items_center()
                .gap(t().d(4.))
                .child(
                    div()
                        .flex_none()
                        .size(t().d(5.))
                        .rounded(t().r(3.))
                        .bg(rgb(tool_tone_color(tone))),
                )
                .child(format!("{glyph} {count} {label}"))
        };
        div()
            .flex()
            .flex_col()
            .mx(t().d(18.))
            .mt(t().d(8.))
            .mb(t().d(14.))
            .p(t().d(11.))
            .max_w(t().d(640.))
            .rounded(t().r(10.))
            .border_1()
            .border_color(rgb(t().p.line_soft))
            .bg(rgb(t().p.panel))
            .shadow(vec![
                BoxShadow::new(t().d(0.), t().d(1.), hsla(0., 0., 0., 0.04)).blur_radius(t().d(4.)),
            ])
            // 点整张卡回时间轴（demo 11a 的 `vcard.clickable`），按钮是同一件事的显式入口。
            .id(ElementId::Name("tools-card".into()))
            .cursor_pointer()
            .on_click({
                let click_key = click_key.clone();
                cx.listener(move |this, _: &ClickEvent, _w, cx| {
                    this.set_round_open(&click_key, true);
                    log::info!("工具时间线 -> 展开（点摘要卡）");
                    cx.notify();
                })
            })
            // ── 卡头：本轮执行 · task · 几次调用 · 几个嵌套 · 累计 · [展开 ▸] ──
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(t().d(8.))
                    .child(
                        div()
                            .flex_none()
                            .text_size(t().fs(13.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("本轮执行"),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(crate::board_art::mono())
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.faint))
                            .child({
                                let mut line = String::new();
                                if let Some(task) = &task_text {
                                    line.push_str(task);
                                    line.push_str(" · ");
                                }
                                line.push_str(&format!(
                                    "{} 次调用 · {} 嵌套",
                                    account.total, account.nested
                                ));
                                line
                            }),
                    )
                    .child(div().flex_1())
                    // Desk fork：整轮的分叉入口（分叉点 = 本轮最后一个落了结果的调用）。
                    // 与铭牌上那颗同一套；窄态不出（那里点整卡就是展开 / 浮层）。
                    // Desk fork：整轮的分叉入口。B 形态下也留着 —— 点块是「看明细」，
                    // 这颗是「从这轮最后一次调用开分支」，两件事各占一个热区。
                    .children(
                        groups
                            .iter()
                            .rev()
                            .map(|g| &g.run)
                            .find(|run| run.entry.is_some())
                            .and_then(|run| self.tool_fork_chip(run, cx)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(crate::board_art::mono())
                            .text_size(t().fs(9.))
                            .text_color(rgb(t().p.text))
                            .child(format!("累计 {dur_text}")),
                    )
                    .child(
                        div()
                            .id(ElementId::Name("tools-expand".into()))
                            .flex_none()
                            .px(t().d(4.))
                            .py(t().d(2.))
                            .rounded(t().r(4.))
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.accent_fg))
                            .cursor_pointer()
                            .hover(|el| el.bg(rgb(t().p.accent_soft)))
                            .on_click({
                                let click_key = click_key.clone();
                                cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                this.set_round_open(&click_key, true);
                                log::info!("工具时间线 -> 展开");
                                cx.notify();
                                })
                            })
                            .child("展开 ▸"),
                    ),
            )
            // ── 分段条：完成/运行/等待/需处理 各占几成 ──
            .child(
                div()
                    .flex()
                    .h(t().d(5.))
                    .mt(t().d(10.))
                    .mb(t().d(6.))
                    .rounded(t().r(3.))
                    .bg(rgb(t().p.surface))
                    .overflow_hidden()
                    .children(segments),
            )
            // ── 图例 ──
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(t().d(11.))
                    .text_size(t().fs(9.5))
                    .text_color(rgb(t().p.muted))
                    .child(legend(
                        crate::tool_ui::Tone::Done,
                        "✓",
                        account.done,
                        "完成",
                    ))
                    .child(legend(crate::tool_ui::Tone::Run, "▸", account.run, "运行"))
                    .child(legend(
                        crate::tool_ui::Tone::Park,
                        "⏸",
                        account.park,
                        "等待",
                    ))
                    .child(legend(
                        crate::tool_ui::Tone::Bad,
                        "✕",
                        account.bad,
                        "需处理",
                    )),
            )
            // ── 最新输出：现在长到哪（demo 11a 的 snippet，尾部 + 光标）──
            // 窄态（< 520）不出这块：demo 方案 B 的取舍 —— 窄格里它只能显示三行，
            // 还不如把高度留给「哪几次调用了什么」，明细点开看。
            .children((!narrow).then_some(snippet).flatten().map(|text| {
                div()
                    .mt(t().d(9.))
                    .px(t().d(7.))
                    .py(t().d(5.))
                    .h(t().d(52.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(rgb(t().p.line_soft))
                    .bg(rgb(t().p.code_bg))
                    .font_family(crate::board_art::mono())
                    .text_size(t().fs(9.5))
                    .text_color(rgb(t().p.text_2))
                    .child(format!("{text}▌"))
                    .into_any_element()
            }))
            // ── 嵌套面包屑：script ▸ search ✓ 3.0s · read ▸ 8s ──
            .children(nestlines.iter().map(|line| {
                div()
                    .mt(t().d(6.))
                    .font_family(crate::board_art::mono())
                    .text_size(t().fs(8.5))
                    .text_color(rgb(t().p.muted))
                    .child(line.clone())
                    .into_any_element()
            }))
            // ── 失败码 chips：哪种坏，带码一眼看出 ──
            .when(!fail_codes.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(t().d(4.))
                        .mt(t().d(6.))
                        .children(fail_codes.iter().map(|code| {
                            div()
                                .flex_none()
                                .px(t().d(4.))
                                .py(t().d(1.))
                                .border_1()
                                .border_color(rgb(t().p.danger))
                                .font_family(crate::board_art::mono())
                                .text_size(t().fs(8.))
                                .text_color(rgb(t().p.danger_fg))
                                .child(code.clone())
                                .into_any_element()
                        })),
                )
            })
            // ── 卡脚：这张卡是什么、怎么展开 ──
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(t().d(8.))
                    .mt(t().d(8.))
                    .pt(t().d(5.))
                    .border_t_1()
                    .border_color(rgb(t().p.line_soft))
                    .font_family(crate::board_art::mono())
                    .text_size(t().fs(8.5))
                    .text_color(rgb(t().p.muted))
                    .child("最新输出按提交节奏长 · 失败原因带诊断码")
                    .child(div().flex_1())
                    .child("点卡片展开时间轴"),
            )
            .into_any_element()
    }

    /// Desk fork：确认面板（demo 的「① 居中弹窗」）。
    ///
    /// 只写**已经知道的事实**：分叉点 entry、从哪条会话、带上到这里的上下文。
    /// 名字是**输入框**（2026-11-19 反转 `decisions.md`）：默认名打底，当场可改，
    /// 回车或「开分支」提交；空名字拦下不发。
    fn fork_overlay(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let point = self.fork_at.as_ref()?;
        // 刚打开：默认名填进输入框、抢焦点（跟 rename_box 同一个套路）。
        if self.fork_fresh.replace(false) {
            self.rename_input.update(cx, |input, cx| {
                input.set_value(point.name.clone(), window, cx);
            });
            let handle = self.rename_input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        let kv = |label: &str, value: String| {
            div()
                .flex()
                .gap(t().d(10.))
                .text_size(t().fs(10.))
                .font_family(crate::board_art::mono())
                .child(
                    div()
                        .flex_none()
                        .w(t().d(52.))
                        .text_color(rgb(t().p.muted))
                        .child(label.to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .text_color(rgb(t().p.text_2))
                        .child(value),
                )
        };
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(0., 0., 0., 0.26))
                .id(ElementId::Name("fork-scrim".into()))
                .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.close_fork(cx)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .w(relative(0.9))
                        .max_w(t().d(520.))
                        .rounded(t().r(12.))
                        .border_1()
                        .border_color(rgb(t().p.line))
                        .bg(rgb(t().p.panel))
                        .overflow_hidden()
                        .shadow(vec![
                            BoxShadow::new(t().d(0.), t().d(18.), hsla(0., 0., 0., 0.24))
                                .blur_radius(t().d(50.)),
                        ])
                        // 点面板本身不关（遮罩才关）
                        .id(ElementId::Name("fork-panel".into()))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(t().d(8.))
                                .px(t().d(14.))
                                .pt(t().d(12.))
                                .pb(t().d(6.))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(t().fs(14.))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child("⑂ 从这次调用开分支"),
                                )
                                .child(
                                    div()
                                        .id(ElementId::Name("fork-close".into()))
                                        .flex_none()
                                        .cursor_pointer()
                                        .text_size(t().fs(13.))
                                        .text_color(rgb(t().p.muted))
                                        .hover(|el| el.text_color(rgb(t().p.text)))
                                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                                            this.close_fork(cx)
                                        }))
                                        .child("✕"),
                                ),
                        )
                        .child(
                            div()
                                .mx(t().d(14.))
                                .p(t().d(10.))
                                .rounded(t().r(8.))
                                .border_1()
                                .border_color(rgb(t().p.line_soft))
                                .bg(rgb(t().p.panel_alt))
                                .flex()
                                .flex_col()
                                .gap(t().d(3.))
                                .child(kv(
                                    "分叉点",
                                    format!(
                                        "#{} · 本轮 {} 之后",
                                        point.entry,
                                        if point.tool.trim().is_empty() {
                                            "调用".to_string()
                                        } else {
                                            point.tool.clone()
                                        }
                                    ),
                                ))
                                .child(kv("从", point.from.clone()))
                                .child(kv(
                                    "会带上",
                                    "这段对话到分叉点为止的全部上下文".to_string(),
                                )),
                        )
                        .child(
                            div()
                                .px(t().d(14.))
                                .pt(t().d(10.))
                                .text_size(t().fs(10.))
                                .text_color(rgb(t().p.muted))
                                .child("新分支的名字"),
                        )
                        .child(
                            div()
                                .mx(t().d(14.))
                                .mt(t().d(4.))
                                .px(t().d(9.))
                                .py(t().d(7.))
                                .rounded(t().r(7.))
                                .border_1()
                                .border_color(rgb(t().p.line))
                                .child(Input::new(&self.rename_input).small()),
                        )
                        .child(
                            div()
                                .px(t().d(14.))
                                .pt(t().d(8.))
                                .pb(t().d(4.))
                                .text_size(t().fs(11.))
                                .text_color(rgb(t().p.muted))
                                .child(
                                    "分叉出去是一条独立会话：这边接着聊不受影响，那边从这条往下走。",
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(t().d(8.))
                                .px(t().d(14.))
                                .py(t().d(10.))
                                .mt(t().d(6.))
                                .border_t_1()
                                .border_color(rgb(t().p.line_soft))
                                .child(
                                    div()
                                        .id(ElementId::Name("fork-cancel".into()))
                                        .px(t().d(13.))
                                        .py(t().d(6.))
                                        .rounded(t().r(7.))
                                        .border_1()
                                        .border_color(rgb(t().p.line))
                                        .text_size(t().fs(12.5))
                                        .text_color(rgb(t().p.text_2))
                                        .cursor_pointer()
                                        .hover(|el| el.bg(rgb(t().p.hover)))
                                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                                            this.close_fork(cx)
                                        }))
                                        .child("取消"),
                                )
                                .child(
                                    div()
                                        .id(ElementId::Name("fork-go".into()))
                                        .px(t().d(13.))
                                        .py(t().d(6.))
                                        .rounded(t().r(7.))
                                        .bg(rgb(t().p.accent))
                                        .text_size(t().fs(12.5))
                                        .text_color(rgb(t().p.on_accent))
                                        .cursor_pointer()
                                        .hover(|el| el.bg(rgb(t().p.accent_hover)))
                                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                                            this.do_fork(cx)
                                        }))
                                        .child("开分支"),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Desk fork：铭牌上的「⑂ 分叉」——**只有落了结果的调用才有**（还在跑的没有分叉点）。
    ///
    /// 用户拍板入口方案 B（时间轴每块铭牌一颗），所以这颗按钮常显淡色、hover 变强调色：
    /// hover 才出在真机上等于「发现不了」，而且窄态没有 hover、触屏也没有。
    /// 点它 = 开确认面板（`ask_fork`），**不展开 / 不折叠**这块（`stop_propagation`）。
    fn tool_fork_chip(
        &self,
        run: &crate::live::ToolRun,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        run.entry?;
        let key = run.id.clone();
        Some(
            div()
                .id(ElementId::Name(format!("tool-fork-{key}").into()))
                .flex_none()
                .ml(t().d(4.))
                .px(t().d(5.))
                .py(t().d(1.))
                .rounded(t().r(4.))
                .border_1()
                .border_color(rgb(t().p.line))
                .bg(rgb(t().p.panel))
                .font_family(crate::board_art::mono())
                .text_size(t().fs(8.))
                .text_color(rgb(t().p.muted))
                .cursor_pointer()
                .hover(|el| {
                    el.bg(rgb(t().p.accent_soft))
                        .border_color(rgb(t().p.accent))
                        .text_color(rgb(t().p.accent_fg))
                })
                .tooltip({
                    let tip = "从这次调用开分支（之后的对话从这条起）";
                    move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx)
                    }
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                    // 这颗按钮在「点整块 = 展开/收起」的热区里，必须拦住冒泡，
                    // 否则点一下分叉顺带把正文展开了。
                    cx.stop_propagation();
                    if let Some(run) = this
                        .live_tools
                        .iter()
                        .chain(std::iter::empty())
                        .find(|r| r.id == key)
                        .cloned()
                    {
                        this.ask_fork(&run, cx);
                        return;
                    }
                    // 历史里的调用：从结果 entry 反推同一份形状，再开面板。
                    // 继承段（父会话的历史）也要找 —— 那里点分叉 = 从同一个点再开一条兄弟。
                    let mut found = crate::live::history_runs(&this.entries)
                        .into_iter()
                        .find(|r| r.id == key);
                    if found.is_none()
                        && let Some(inh) = &this.inherited
                    {
                        found = crate::live::history_runs(&inh.entries)
                            .into_iter()
                            .find(|r| r.id == key);
                    }
                    if let Some(run) = found {
                        this.ask_fork(&run, cx);
                    }
                }))
                .child("⑂ 分叉")
                .into_any_element(),
        )
    }

    /// Desk fork：分支会话顶上那条「分叉自 …」（demo 第三屏的绿色细条）。
    fn inherited_bar(&self, inherited: &Inherited) -> AnyElement {
        div()
            .mx(t().d(18.))
            .mb(t().d(10.))
            .px(t().d(10.))
            .py(t().d(6.))
            .rounded(t().r(8.))
            .border_1()
            .border_color(rgb(t().p.line_soft))
            .bg(rgb(t().p.accent_soft))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(t().d(8.))
            .font_family(crate::board_art::mono())
            .text_size(t().fs(10.))
            .text_color(rgb(t().p.accent_fg))
            .child("分叉自")
            .child(
                div()
                    .flex_none()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(inherited.name.clone()),
            )
            .child(format!("#{}", inherited.at))
            .child(
                div()
                    .flex_1()
                    .text_size(t().fs(9.5))
                    .text_color(rgb(t().p.muted))
                    .child(format!("继承 {} 条 · 来自主线", inherited.entries.len())),
            )
            .into_any_element()
    }

    /// 展开态 = 方案 11 的时间轴：一条竖轴串起本轮，左列是**调用顺序**（方点 = 状态），
    /// 每块铭牌带实参 / 诊断 / 子调用子刻度。
    ///
    /// 左列 = 调用开始时刻（epoch 毫秒 → 本地 `HH:MM:SS`）。
    ///
    /// 真相优先取引擎 `tasks[].startedAt`；引擎跑的过程中不推快照，拿不到时退回
    /// 「desk 收到 `tool_execution_start` 的时刻」（本地观测，`live.rs::ToolRun::seen_at`）。
    /// 两样都没有（重建的历史卡）就不写时间，不编。
    fn tools_timeline(
        &self,
        tools: &[crate::live::ToolRun],
        key: &str,
        pane_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let narrow = pane_w < TOOL_CARD_NARROW_W;
        let account = crate::tool_ui::summary(tools);
        let groups = crate::tool_ui::groups(tools);
        let key = key.to_string();
        let click_key = key.clone();
        let mut items: Vec<AnyElement> = Vec::new();
        for group in groups.iter() {
            let state = crate::tool_ui::ToolState::of(group.run);
            let tone = state.tone();
            items.push(
                div()
                    .flex()
                    .items_start()
                    .mb(t().d(7.))
                    .child(
                        div()
                            .flex_none()
                            .w(t().d(52.))
                            .pt(t().d(8.))
                            .pr(t().d(4.))
                            .text_right()
                            .font_family(crate::board_art::mono())
                            .text_size(t().fs(8.5))
                            .text_color(rgb(t().p.muted))
                            .child(tool_clock(group.run)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(t().d(20.))
                            .flex()
                            .justify_center()
                            .pt(t().d(9.))
                            .child(
                                div()
                                    .flex_none()
                                    .size(t().d(7.))
                                    .rounded(t().r(1.))
                                    .bg(rgb(tool_dot_color(tone))),
                            ),
                    )
                    .child(self.tool_plate(group.run, &group.kids, false, narrow, cx))
                    .into_any_element(),
            );
        }
        div()
            .flex()
            .flex_col()
            .px(t().d(18.))
            .pt(t().d(12.))
            .pb(t().d(24.))
            // ── 顶栏：这是 11a 摘要卡展开的样子，原路收回 ──
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(t().d(7.))
                    .px(t().d(8.))
                    .py(t().d(4.))
                    .mb(t().d(8.))
                    .border_1()
                    .border_color(rgb(t().p.line))
                    .bg(rgb(t().p.panel))
                    .font_family(crate::board_art::mono())
                    .text_size(t().fs(8.5))
                    .child(div().flex_none().size(t().d(5.)).bg(rgb(t().p.text)))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_size(t().fs(9.))
                            .text_color(rgb(t().p.text))
                            .child("11a · 状态摘要卡"),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(rgb(t().p.muted))
                            .child("已展开为 11 的完整时间轴"),
                    )
                    .child(
                        div()
                            .id(ElementId::Name("tools-collapse".into()))
                            .flex_none()
                            .ml_auto()
                            .px(t().d(6.))
                            .py(t().d(3.))
                            .border_1()
                            .border_color(rgb(t().p.line))
                            .text_size(t().fs(8.5))
                            .text_color(rgb(t().p.text))
                            .cursor_pointer()
                            .hover(|el| el.bg(rgb(t().p.panel_alt)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                this.set_round_open(&click_key, false);
                                log::info!("工具时间线 -> 折叠成摘要卡");
                                cx.notify();
                            }))
                            .child("▾ 折叠成摘要卡"),
                    ),
            )
            // ── 台账抬头（跟 demo 的 RUN LOG 同一行） ──
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_baseline()
                    .gap(t().d(9.))
                    .pb(t().d(6.))
                    .mb(t().d(5.))
                    .border_b_1()
                    .border_color(rgb(t().p.line))
                    .font_family(crate::board_art::mono())
                    .text_size(t().fs(9.))
                    .text_color(rgb(t().p.muted))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.text))
                            .child("RUN LOG · TOOL AXIS"),
                    )
                    .child("·")
                    .child(format!(
                        "session {}",
                        self.selected
                            .map(|id| id.to_string())
                            .unwrap_or_else(|| "—".into())
                    ))
                    .child("·")
                    .children(groups.first().and_then(|g| g.run.task_id).map(|id| {
                        div().flex_none().child(format!("task {id}"))
                    }))
                    .children(
                        groups
                            .first()
                            .and_then(|g| g.run.task_id)
                            .map(|_| div().flex_none().child("·")),
                    )
                    .child(format!("{} 次调用", account.total))
                    .child("·")
                    .child(format!("{} 嵌套", account.nested))
                    .child("·")
                    .child(format!(
                        "now {}",
                        chrono::Local::now().format("%H:%M:%S")
                    )),
            )
            .when(!narrow, |el| {
                el.child(
                    div()
                        .text_size(t().fs(10.))
                        .text_color(rgb(t().p.muted))
                        .mb(t().d(9.))
                        .child(
                            "左列 = 调用开始时刻（引擎 tasks[].startedAt；引擎没推就退回收到 start 帧的时刻），\
                             方点 = 状态；嵌套子调用在父铭牌钢架里带子刻度",
                        ),
                )
            })
            // ── 竖轴 + 铭牌 ──
            .child(
                div()
                    .relative()
                    .w_full()
                    .min_w(t().d(0.))
                    .child(
                        div()
                            .absolute()
                            .left(t().d(62.))
                            .top(t().d(2.))
                            .bottom(t().d(8.))
                            .w(gpui::px(1.))
                            .bg(rgb(t().p.faint)),
                    )
                    .children(items),
            )
            .into_any_element()
    }

    /// 窄态点开的那一块的**明细浮层**（demo 方案 B）：完整实参 / 输出 / 读数。
    ///
    /// 为什么需要它：聊天区窄到 520 以下时，块内塞不下正文（一行半的形态），
    /// 再往下压就回到「挤成一团」的老问题。明细单独一层，内容可以按窗口宽度排。
    fn tool_detail_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let wanted = self.tool_detail.clone()?;
        // 当前轮的槽优先（还在跑的话正文最新）；否则从历史 entry 反推同一份形状 ——
        // 两处给的是同一个 `ToolRun`，所以浮层只有一套画法。
        let run = self
            .live_tools
            .iter()
            .find(|run| run.id == wanted)
            .cloned()
            .or_else(|| {
                crate::live::history_runs(&self.entries)
                    .into_iter()
                    .find(|run| run.id == wanted)
            })?;
        let state = crate::tool_ui::ToolState::of(&run);
        let tone = state.tone();
        let fact = self.tool_fact(&run);
        let earned = crate::tool_ui::duration_ms(&run, fact.as_ref());
        let body = self.tool_body(&run).map(|text| text.into_owned());
        let args = crate::tool_ui::args_text(&run)
            .or_else(|| crate::tool_ui::park_line(&run))
            .unwrap_or_else(|| "—".into());
        let clock = tool_clock(&run);
        // 值一律画成**可选中**的 TextView（div().child("…") 是死的，拖不动）。
        // 短值走行内代码（等宽、不换行），实参走代码块（原样保留换行）。
        let kv_inline = |label: &str, value: String| {
            div()
                .flex()
                .gap(t().d(8.))
                .items_start()
                .text_size(t().fs(9.5))
                .font_family(crate::board_art::mono())
                .child(
                    div()
                        .flex_none()
                        .w(t().d(46.))
                        .text_color(rgb(t().p.muted))
                        .child(label.to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .child(selectable_inline(&format!("kv-{label}"), &value)),
                )
        };
        let kv_block = |label: &str, value: String| {
            div()
                .flex()
                .gap(t().d(8.))
                .items_start()
                .child(
                    div()
                        .flex_none()
                        .w(t().d(46.))
                        .pt(t().d(2.))
                        .text_size(t().fs(9.5))
                        .font_family(crate::board_art::mono())
                        .text_color(rgb(t().p.muted))
                        .child(label.to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .child(selectable_inline(&format!("kv-{label}"), &value)),
                )
        };
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(0., 0., 0., 0.28))
                .id(ElementId::Name("tool-detail-scrim".into()))
                // absolute 浮层必须 occlude：否则鼠标命中的是**下面**那层（聊天区），
                // 于是点击穿到工具卡、滚轮带着聊天区一起滚、TextView 收不到 mouse down
                // 也就拖不出选区。库里 dialog 也是这么写的（`config_panel.rs` 同一处理）。
                .occlude()
                .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                    this.tool_detail = None;
                    this.detail_bar_shown = false;
                    this.detail_bar_hot = false;
                    // 关掉就到此为止：接着往下传会把这一下点到背后的工具卡上
                    // （真机踩过：点遮罩，结果在聊天区点开了另一个工具条）。
                    cx.stop_propagation();
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .w(relative(0.9))
                        .max_w(t().d(680.))
                        .max_h(relative(0.82))
                        .rounded(t().r(10.))
                        .border_1()
                        .border_color(rgb(t().p.line))
                        .bg(rgb(t().p.panel))
                        .overflow_hidden()
                        .shadow(vec![
                            BoxShadow::new(t().d(0.), t().d(18.), hsla(0., 0., 0., 0.22))
                                .blur_radius(t().d(48.)),
                        ])
                        // 点面板本身不关（遮罩才关）
                        .id(ElementId::Name("tool-detail-panel".into()))
                        .on_click(cx.listener(|_, _: &ClickEvent, _w, cx| {
                            // 浮层里的点击在浮层里结束：不冒到遮罩（那会关窗），
                            // 更不许穿到背后的工具卡（点一下浮层空白 = 开了另一条）。
                            cx.stop_propagation();
                        }))
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(t().d(7.))
                                .px(t().d(12.))
                                .py(t().d(9.))
                                .border_b_1()
                                .border_color(rgb(t().p.line))
                                .child(
                                    div()
                                        .flex_none()
                                        .size(t().d(6.))
                                        .rounded(t().r(1.))
                                        .bg(rgb(tool_dot_color(tone))),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(t().fs(12.5))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child(run.name.to_uppercase()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .font_family(crate::board_art::mono())
                                        .text_size(t().fs(9.))
                                        .text_color(rgb(t().p.muted))
                                        .child(format!("{} · {}", state.badge(), state.zh())),
                                )
                                .child(div().flex_1())
                                .child(
                                    div()
                                        .id(ElementId::Name("tool-detail-close".into()))
                                        .flex_none()
                                        .px(t().d(6.))
                                        .py(t().d(2.))
                                        .rounded(t().r(4.))
                                        .text_size(t().fs(11.))
                                        .text_color(rgb(t().p.muted))
                                        .cursor_pointer()
                                        .hover(|el| el.bg(rgb(t().p.hover)))
                                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                                            this.tool_detail = None;
                                            this.detail_bar_shown = false;
                                            this.detail_bar_hot = false;
                                            cx.notify();
                                        }))
                                        .child("关闭"),
                                ),
                        )
                        .child(
                            div()
                                .relative()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_h(t().d(0.))
                                .id(ElementId::Name("tool-detail-wrap".into()))
                                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                    // 鼠标在浮层上 → 条在场（苹果：指针在滚动区域里时条不淡出）。
                                    if *hovered {
                                        this.detail_bar_shown = true;
                                        this.detail_bar_hot = true;
                                        cx.notify();
                                    } else if this.detail_bar_hot {
                                        this.detail_bar_hot = false;
                                        this.fade_detail_bar(cx);
                                    }
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_1()
                                        .min_h(t().d(0.))
                                        .gap(t().d(4.))
                                        .px(t().d(12.))
                                        .py(t().d(9.))
                                        .id(ElementId::Name("tool-detail-body".into()))
                                        .track_scroll(&self.tool_detail_scroll)
                                        .on_scroll(cx.listener(|this, _: &ScrollEvent, _, cx| {
                                            // 一滚就亮（苹果 overlay）：900ms 后开始淡出，再 250ms 收掉。
                                            this.detail_bar_shown = true;
                                            this.detail_bar_hot = true;
                                            this.fade_detail_bar(cx);
                                            cx.notify();
                                        }))
                                        .overflow_y_scroll()
                                        .child(kv_inline("开始", clock))
                                .child(kv_inline("调用", run.id.clone()))
                                .child(kv_block("实参", args))
                                .child(kv_inline(
                                    "结果",
                                    format!(
                                        "{} · {}",
                                        crate::tool_ui::dur_text(earned),
                                        size_text(run.output.len())
                                    ),
                                ))
                                .children(body.map(|text| {
                                    div()
                                        .mt(t().d(6.))
                                        .p(t().d(8.))
                                        .border_1()
                                        .border_color(rgb(t().p.line_soft))
                                        .bg(rgb(t().p.code_bg))
                                        .font_family(crate::board_art::mono())
                                        .text_size(t().fs(9.5))
                                        .text_color(rgb(t().p.text_2))
                                        .child(selectable_code("tool-detail", &text))
                                        .into_any_element()
                                })),
                                )
                                .child(scrollbar::overlay_tone(
                                    "tool-detail-bar",
                                    &self.tool_detail_scroll,
                                    self.detail_bar_shown,
                                    self.detail_bar_hot,
                                    scrollbar::Tone::Float,
                                )),
                        ),
                )
                .into_any_element(),
        )
    }

    /// 浮层滚动条的淡出计时：900ms 后开始淡出（hot=false），再 250ms 真的把元素撤掉。
    /// 连滚时 `detail_bar_gen` 会变，旧定时器看到代号不对就自己退出。
    fn fade_detail_bar(&mut self, cx: &mut Context<Self>) {
        self.detail_bar_gen = self.detail_bar_gen.wrapping_add(1);
        let ticket = self.detail_bar_gen;
        cx.spawn(async move |this, cx| {
            Timer::after(Duration::from_millis(900)).await;
            this.update(cx, |this, cx| {
                if this.detail_bar_gen != ticket {
                    return;
                }
                this.detail_bar_hot = false;
                cx.notify();
            })
            .ok();
            Timer::after(scrollbar::FADE).await;
            this.update(cx, |this, cx| {
                if this.detail_bar_gen != ticket {
                    return;
                }
                this.detail_bar_shown = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 一块铭牌：竖排状态钢印 | 主体（名字 / 实参 / 说明 / 输出 / 诊断）| 读数栏，
    /// 下面挂嵌套子调用（带子刻度的钢架）。点抬头展开 / 收起正文。
    fn tool_plate(
        &self,
        run: &crate::live::ToolRun,
        kids: &[&crate::live::ToolRun],
        nested: bool,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = crate::tool_ui::ToolState::of(run);
        let tone = state.tone();
        let fact = self.tool_fact(run);
        // 窄态（demo 方案 B）：块内不展开正文，点这块弹浮层看完整实参 / 输出。
        let open = self.tool_open(run) && !narrow;
        let bad = matches!(tone, crate::tool_ui::Tone::Bad);
        let key = run.id.clone();
        let head_key = key.clone();
        let body = if open { self.tool_body(run) } else { None };
        let earned = crate::tool_ui::duration_ms(run, fact.as_ref());
        let mut rows: Vec<AnyElement> = Vec::new();
        if narrow {
            // demo B（2026-12-18 定案）：条里**不放实参**——长命令会把条撑得比别人高一倍，
            // 一列参差不齐。条固定两行：状态 + 行数在抬头，这里只放读数。
            rows.push(
                div()
                    .flex_none()
                    .font_family(crate::board_art::mono())
                    .text_size(t().fs(9.))
                    .text_color(rgb(t().p.muted))
                    .truncate()
                    .child(format!(
                        "{} | {} | {}",
                        size_text(run.output.len()),
                        crate::tool_ui::dur_text(earned),
                        crate::tool_ui::short_call_id(&run.id),
                    ))
                    .into_any_element(),
            );
        } else {
            rows.push(
                div()
                    .flex_none()
                    .text_size(t().fs(9.5))
                    .text_color(rgb(t().p.text_2))
                    .truncate()
                    .child(
                        // demo 的 p-args：实参在前（有就显示实参）；park 的说明归下一行 meta。
                        crate::tool_ui::args_text(run)
                            .or_else(|| crate::tool_ui::park_line(run))
                            .unwrap_or_else(|| "—".to_string()),
                    )
                    .into_any_element(),
            );
            rows.push(
                div()
                    .flex_none()
                    .mt(t().d(2.))
                    .text_size(t().fs(9.5))
                    .text_color(rgb(t().p.muted))
                    .child(crate::tool_ui::meta_line(run, fact.as_ref()))
                    .into_any_element(),
            );
            // 模型原参数 vs 实参：`beforeTool` 改写过才出这两行（否则是同一份）。
            if crate::tool_ui::args_rewritten(run)
                && let Some(model) = &run.model_arguments
            {
                rows.push(
                    div()
                        .flex_none()
                        .mt(t().d(2.))
                        .font_family(crate::board_art::mono())
                        .text_size(t().fs(9.))
                        .text_color(rgb(t().p.faint))
                        .child(format!(
                            "模型参数 {} → 实参 {}（beforeTool 改写）",
                            crate::tool_ui::json_text(model),
                            crate::tool_ui::args_text(run).unwrap_or_default()
                        ))
                        .into_any_element(),
                );
            }
            if let Some(text) = &body {
                let lines = text.lines().count().max(1);
                // 高度跟着行数走，但封顶（长输出在块里滚，别把聊天区顶穿 —— 坑.md 16）。
                let height = (lines as f32 * 15. + 12.).clamp(36., 132.);
                rows.push(
                    div()
                        .id(ElementId::Name(format!("tool-body-{key}").into()))
                        .w_full()
                        .min_w(t().d(0.))
                        .h(gpui::px(height))
                        .mt(t().d(5.))
                        .px(t().d(8.))
                        .py(t().d(5.))
                        .border_1()
                        .border_color(rgb(t().p.line_soft))
                        .bg(rgb(t().p.code_bg))
                        // 两轴都裁：窄栏里不回顶穿卡片（`overflow_y_scroll` 只管 y，x 还会露出来）。
                        .overflow_y_scroll()
                        .overflow_x_scroll()
                        .whitespace_nowrap()
                        .child(selectable_code(&format!("tl-{key}"), text))
                        .into_any_element(),
                );
            }
        }
        // 诊断：失败的卡自己带码，不出全局模型失败红条（decisions 判据 6）。
        if let Some(code) = crate::tool_ui::diag_code(run) {
            rows.push(
                div()
                    .flex_none()
                    .mt(t().d(4.))
                    .font_family(crate::board_art::mono())
                    .text_size(t().fs(9.))
                    .text_color(rgb(t().p.danger_fg))
                    .child(format!(
                        "[{code}] {}",
                        crate::tool_ui::error_text(run).unwrap_or_default()
                    ))
                    .into_any_element(),
            );
        } else if bad && let Some(reason) = crate::tool_ui::error_text(run) {
            rows.push(
                div()
                    .flex_none()
                    .mt(t().d(4.))
                    .font_family(crate::board_art::mono())
                    .text_size(t().fs(9.))
                    .text_color(rgb(t().p.danger_fg))
                    .child(reason)
                    .into_any_element(),
            );
        }
        if let Some(text) = crate::tool_ui::truncation_text(run) {
            rows.push(
                div()
                    .flex_none()
                    .mt(t().d(3.))
                    .text_size(t().fs(9.))
                    .text_color(rgb(t().p.warn))
                    .child(text)
                    .into_any_element(),
            );
        }
        let readout = |label: &str, value: String| {
            div()
                .flex()
                .justify_between()
                .gap(t().d(6.))
                .px(t().d(6.))
                .py(t().d(1.))
                .border_b_1()
                .border_color(rgb(t().p.line_soft))
                .child(
                    div()
                        .flex_none()
                        .text_size(t().fs(7.5))
                        .text_color(rgb(t().p.muted))
                        .child(label.to_string()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(rgb(t().p.text))
                        .truncate()
                        .child(value),
                )
        };
        let main = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(t().d(0.))
            .px(t().d(if nested { 8. } else { 10. }))
            .py(t().d(if nested { 4. } else { 6. }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(t().d(7.))
                    .child(
                        div()
                            .flex_none()
                            .text_size(t().fs(8.))
                            .text_color(rgb(t().p.faint))
                            .child(if open { "▾" } else { "▸" }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(t().fs(if nested { 10. } else { 11. }))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(run.name.to_uppercase()),
                    )
                    .when(!narrow, |el| {
                        el.child(
                            div()
                                .flex_1()
                                .min_w(t().d(0.))
                                .ml_auto()
                                .font_family(crate::board_art::mono())
                                .text_size(t().fs(8.5))
                                .text_color(rgb(t().p.faint))
                                .truncate()
                                .child(run.id.clone()),
                        )
                    })
                    // demo B：窄态抬头就把「这轮干了什么」说完（状态 + 行数），
                    // 下面那行只留读数。条高固定 46px，一列齐平。
                    .when(narrow, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .min_w(t().d(0.))
                                .ml(t().d(2.))
                                .font_family(crate::board_art::mono())
                                .text_size(t().fs(9.))
                                .text_color(rgb(t().p.muted))
                                .truncate()
                                .child(format!(
                                    "{} · {} 行",
                                    state.zh(),
                                    crate::tool_ui::line_count(&run.output)
                                )),
                        )
                    })
                    // Desk fork：这颗铭牌的「⑂ 分叉」。只有落了结果的调用才出。
                    // B 形态下照出 —— 点块是「看明细」，点这颗才是「从这次调用开分支」，
                    // 点击时已 stop_propagation，不会顺带弹浮层。
                    .children(self.tool_fork_chip(run, cx))
                    // 窄态：告诉人这块能点（demo B 的「看明细」）。
                    .when(narrow, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .ml_auto()
                                .font_family(crate::board_art::mono())
                                .text_size(t().fs(7.5))
                                .text_color(rgb(t().p.faint))
                                .child("看明细"),
                        )
                    }),
            )
            .children(rows);
        // 铭牌那一行：钢印 | 主体 | 读数栏（抬头是折叠开关，见下面的包法）。
        // `flex_wrap`：窄栏（右格只有 300 来 px）时读数栏自己换到下一行，
        // 不把主体挤成 40px 一条、也不往卡外顶。
        let row = div()
            .flex()
            .flex_wrap()
            .items_stretch()
            .when(narrow, |el| el.h(t().d(46.)).overflow_hidden())
            .border_1()
            .border_color(rgb(t().p.line))
            .bg(rgb(if bad { t().p.danger_soft } else { t().p.panel }))
            .child(
                // 竖排钢印（demo 用 `writing-mode: vertical-rl`；GPUI 没有，逐字竖排）。
                div()
                    .flex_none()
                    .w(t().d(if nested { 22. } else { 26. }))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .py(t().d(4.))
                    .bg(rgb(tool_strip_bg(tone)))
                    .children(state.badge().chars().map(|ch| {
                        div()
                            .text_size(t().fs(if nested { 7. } else { 8. }))
                            .text_color(rgb(t().p.on_accent))
                            .child(ch.to_string())
                    })),
            )
            .child(main)
            // 读数栏：窄态不出（demo 方案 B）—— 128px 的固定列在 300px 的聊天区里
            // 是压垮排版的那一根稻草；DUR / 行数已经在 meta 行里说过一遍。
            .when(!narrow, |el| {
                el.child(
                    div()
                        .flex_none()
                        .w(t().d(if nested { 112. } else { 128. }))
                        .flex()
                        .flex_col()
                        .justify_center()
                        .border_l_1()
                        .border_color(rgb(t().p.line))
                        .font_family(crate::board_art::mono())
                        .text_size(t().fs(8.5))
                        .child(readout(
                            "TASK",
                            match run.task_id {
                                Some(id) => format!("#{id}"),
                                None => "—".to_string(),
                            },
                        ))
                        .child(readout("CALL", crate::tool_ui::short_call_id(&run.id)))
                        .child(readout("DUR", crate::tool_ui::dur_text(earned)))
                        .child(readout(
                            "BYTES",
                            if body.is_some() {
                                size_text(run.output.len())
                            } else {
                                "—".to_string()
                            },
                        )),
                )
            });
        // 抬头（连同正文区，跟 demo 的 `.fold-head` 一致）是折叠开关；
        // 缩进画在钢架里。
        let plate = div()
            .flex_1()
            .min_w(t().d(0.))
            .flex()
            .flex_col()
            .child(
                div()
                    .id(ElementId::Name(format!("tool-plate-{head_key}").into()))
                    .flex()
                    .items_stretch()
                    .cursor_pointer()
                    // 钢印只是三个字母，状态的中文说法挂在 hover 上（demo 的 title）。
                    .tooltip({
                        let tip = format!("{} · {}", state.zh(), run.id);
                        move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(tip.clone())
                                .build(window, cx)
                        }
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                        // 窄态：点这块 = 打开浮层看明细（demo 方案 B），
                        // 块内不再就地展开（一行半的形态里塞不下正文）。
                        if narrow {
                            this.tool_detail = Some(key.clone());
                            log::info!("工具铭牌 {key} -> 浮层明细");
                            cx.notify();
                            return;
                        }
                        if open {
                            this.closed_tools.insert(key.clone());
                            this.open_tools.remove(&key);
                        } else {
                            this.closed_tools.remove(&key);
                            this.open_tools.insert(key.clone());
                        }
                        log::info!("工具铭牌 {key} -> {}", if open { "收起" } else { "展开" });
                        cx.notify();
                    }))
                    .child(row),
            )
            .when(!kids.is_empty(), |el| {
                el.child(
                    div()
                        .relative()
                        .pt(t().d(0.))
                        .pb(t().d(7.))
                        .border_t_1()
                        .border_color(rgb(t().p.line_soft))
                        .child(
                            div()
                                .absolute()
                                .left(t().d(53.))
                                .top(t().d(0.))
                                .bottom(t().d(7.))
                                .w(gpui::px(1.))
                                .bg(rgb(t().p.faint)),
                        )
                        .children(kids.iter().map(|kid| self.tool_kid(kid, narrow, cx))),
                )
            });
        plate.into_any_element()
    }

    /// 嵌套子调用：46 格序号 + 子方点 + 更小一档的铭牌（钢架里的一条）。
    fn tool_kid(&self, run: &crate::live::ToolRun, narrow: bool, cx: &mut Context<Self>) -> AnyElement {
        let tone = crate::tool_ui::ToolState::of(run).tone();
        div()
            .flex()
            .items_start()
            .mt(t().d(6.))
            .child(
                div()
                    .flex_none()
                    .w(t().d(44.))
                    .pt(t().d(11.))
                    .pr(t().d(4.))
                    .text_right()
                    .font_family(crate::board_art::mono())
                    .text_size(t().fs(8.))
                    .text_color(rgb(t().p.faint))
                    .child(crate::tool_ui::short_call_id(&run.id)),
            )
            .child(
                div()
                    .flex_none()
                    .w(t().d(18.))
                    .flex()
                    .justify_center()
                    .pt(t().d(13.))
                    // 方点外面套一圈背景色，把竖轴盖住（demo 的 box-shadow 遮罩）。
                    .child(
                        div()
                            .flex_none()
                            .p(t().d(2.))
                            .bg(rgb(if matches!(tone, crate::tool_ui::Tone::Bad) {
                                t().p.danger_soft
                            } else {
                                t().p.panel
                            }))
                            .child(
                                div()
                                    .flex_none()
                                    .size(t().d(5.))
                                    .bg(rgb(tool_dot_color(tone))),
                            ),
                    ),
            )
            .child(self.tool_plate(run, &[], true, narrow, cx))
            .into_any_element()
    }

    /// 工具卡片（甲案：一行细灰条，点开在**块内**滚动）。
    ///
    /// 为什么非要卡片：工具输出是**机器说的话**，混在气泡里既读不出来，也会把聊天区撑坏
    /// （一整段 `ls -l` 能撑得比窗口还宽，见 `坑.md` 16）。
    ///
    /// 标题里那个名字只有实时流给得起；历史里的 `pi.tool-result` 只有输出，
    /// 所以老会话显示「工具输出 · N 行」—— **不从输出内容反推是 bash 还是 read**，那是算命。
    fn tool_card(
        &self,
        key: &str,
        name: Option<&str>,
        raw: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = strip_harness(raw);
        let open = self.open_tools.contains(key);
        let lines = text.lines().count().max(1);
        let bytes = text.len();
        // 失败判据只用引擎自己的标记：剥完壳以 `[error]` 开头。
        let failed = text.trim_start().starts_with("[error]");
        let title = name
            .map(|n| n.to_string())
            .unwrap_or_else(|| "工具输出".to_string());
        let k = key.to_string();
        let for_copy = text.clone();

        // 外层是列（卡片头一行、正文在下面），但卡片头自己包一层 `flex_row`：
        // 直接在列里放「一行东西」，它会被拉成整行宽，甲案那股「一小条」的味道就没了
        // （跟坑.md 19 同一个病）。
        div()
            .flex()
            .flex_col()
            .items_start()
            .px(t().d(12.))
            .py(t().d(4.))
            .child(
                div().flex().flex_row().child(
                    div()
                        .id(ElementId::Name(format!("tool-{key}").into()))
                        .flex()
                        .items_center()
                        .gap(t().d(7.))
                        // 不收宽度上限：长标题会被外层挤成一条缝。`max_w` 是给整条卡片的。
                        .max_w(t().d(520.))
                        .px(t().d(10.))
                        .py(t().d(5.))
                        .rounded(t().r(5.))
                        .border_1()
                        .border_color(rgb(t().p.line_soft))
                        .bg(rgb(t().p.panel))
                        .cursor_pointer()
                        .hover(|el| el.bg(rgb(t().p.panel_alt)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                            let opened = this.open_tools.insert(k.clone());
                            if !opened {
                                this.open_tools.remove(&k);
                            }
                            log::info!("工具卡片 {k} -> {}", if opened { "展开" } else { "收起" });
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex_none()
                                .text_size(t().fs(10.))
                                .text_color(rgb(t().p.muted))
                                .child(if open { "▾" } else { "▸" }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .size(t().d(6.))
                                .rounded(t().r(3.))
                                .bg(rgb(if failed { t().p.badge } else { t().p.accent })),
                        )
                        .child(div().flex_none().text_size(t().fs(12.5)).child(title))
                        .child(
                            div()
                                .flex_none()
                                .text_size(t().fs(11.))
                                .text_color(rgb(t().p.muted))
                                .child(if failed && lines == 1 {
                                    "失败".to_string()
                                } else if failed {
                                    format!("失败 · {lines} 行")
                                } else {
                                    format!("{lines} 行 · {}", size_text(bytes))
                                }),
                        )
                        // 复制整段。代码块里划选后按 Ctrl+C 不一定会复制（键盘上下文分不到
                        // TextView 上），所以给一个明面出口 —— 长输出本来就是「整段拿走」。
                        .child(
                            div()
                                .id(ElementId::Name(format!("copy-{key}").into()))
                                .flex_none()
                                .px(t().d(6.))
                                .py(t().d(1.))
                                .rounded(t().r(4.))
                                .text_size(t().fs(11.))
                                .text_color(rgb(t().p.accent))
                                .cursor_pointer()
                                .hover(|el| el.bg(rgb(t().p.accent_soft)))
                                .on_click(cx.listener(move |_this, _: &ClickEvent, _w, cx| {
                                    // 不拦的话这一下会连带把卡片展开/收起
                                    cx.stop_propagation();
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        for_copy.clone(),
                                    ));
                                    log::info!("复制了工具输出：{} 字", for_copy.len());
                                }))
                                .child("复制"),
                        ),
                ),
            )
            .when(open, |el| {
                el.child(
                    div()
                        .id(ElementId::Name(format!("tool-body-{key}").into()))
                        .mt(t().d(2.))
                        // 宽高都用**固定值**，不用 `max_*`：`max_*` 在「内容比它大」时扛不住，
                        // 一行 487 行的代码能直接铺满整个聊天区（gpui 里 `min-width:auto`
                        // 那一套，见坑.md 16）。
                        .w(t().d(560.))
                        .h(t().d(190.))
                        // 窄栏（右格 ~300px）里 560px 宽的块会溢出卡片：夹到父宽
                        .max_w_full()
                        .min_w(t().d(0.))
                        .overflow_y_scroll()
                        .overflow_x_scroll()
                        // 不折行：等宽代码一折行缩进就全乱了，宁可让它在块里横向滚
                        .whitespace_nowrap()
                        .px(t().d(10.))
                        .py(t().d(8.))
                        .border_l_2()
                        .border_color(rgb(t().p.line_strong))
                        .bg(rgb(t().p.panel_alt))
                        .font_family("Consolas")
                        .text_size(t().fs(11.5))
                        .text_color(rgb(t().p.text_2))
                        .child(selectable_code(&format!("tb-{key}"), &text)),
                )
            })
            .into_any_element()
    }

    /// 消息行那一格头像：透明人物，宽 40（取源 80），高按比例。
    ///
    /// `me = true` 时是 Desk 图标（用户那头，跟最左列「聊天」同一枚 SVG，
    /// 单色跟强调色走）—— 用户不是 Robohash 的角色，也不该占一个「人物」的位。
    fn msg_avatar(&self, id: i64, me: bool) -> AnyElement {
        let (show, _) = crate::avatar::MSG;
        if me {
            // 用户那头是 Desk 图标（最左列「聊天」那枚），透明、单色、跟强调色走。
            return div()
                .flex_none()
                .w(t().d(show as f32))
                .h(t().d(show as f32))
                .child(
                    Icon::empty()
                        .data(crate::rail_icons::RailIcon::Chats.svg())
                        .with_size(Size::Size(t().d(show as f32)))
                        .text_color(rgb(t().p.accent)),
                )
                .into_any_element();
        }
        match self.avatar_render(id, crate::avatar::Consumer::Message) {
            Some((slot, w, h, render)) => div()
                .flex_none()
                .w(t().d(slot))
                .h(t().d(slot))
                .flex()
                .items_center()
                .justify_center()
                .child(img(ImageSource::Render(render)).w(t().d(w)).h(t().d(h)))
                .into_any_element(),
            None => div().flex_none().w(t().d(show as f32)).into_any_element(),
        }
    }

    fn bubble(&self, e: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let text = e.text.clone().unwrap_or_default();
        // 头像的 seed 是会话 id（`Entry` 上没有会话字段，调用方就是这个会话）。
        let sess = self.selected.unwrap_or(0);
        // Desk-A6R3（#95）：正文气泡挂灰标（为什么模型看不见它 + 恢复入口）。
        // 灰态来自 #94 的投影，不在这几算。
        let gray_flag = {
            let cause = crate::session_nav::gray_cause(
                e,
                self.live_state.context_start_entry_id(),
            );
            cause.map(|cause| self.gray_flag(e, cause, cx))
        };
        match e.kind.as_str() {
            "pi.user" => {
                // D3：引用仍是正文，卡片是渲染层认出来的（内核不认附件类型）。
                let (body, refs) = crate::attachments::split_references(&text);
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .px(t().d(12.))
                    .py(t().d(4.))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(t().d(8.))
                            .justify_end()
                            .child(self.msg_avatar(sess, true))
                            .child(
                                div()
                                    .max_w(t().d(480.))
                                    .min_w(t().d(0.))
                                    .px(t().d(12.))
                                    .py(t().d(8.))
                                    .rounded(t().r(6.))
                                    .bg(rgb(t().p.bubble_me))
                                    .child(selectable(&format!("u-{}", e.id), &body, t().p.text))
                                    .children(refs.iter().map(|r| {
                                        let meta = self.resource_meta.get(&r.id);
                                        resource_card_element(&r.id, &r.name, meta)
                                    })),
                            ),
                    )
                    .children(gray_flag)
                    .into_any_element()
            }
            "pi.assistant" => div()
                .flex()
                .flex_col()
                .items_start()
                .px(t().d(12.))
                .py(t().d(4.))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(t().d(8.))
                        .justify_start()
                        .child(self.msg_avatar(sess, false))
                        .child(
                            div()
                                .max_w(t().d(480.))
                                .min_w(t().d(0.))
                                .px(t().d(12.))
                                .py(t().d(8.))
                                .rounded(t().r(6.))
                                .bg(rgb(t().p.bubble_other))
                                .child(selectable(&format!("a-{}", e.id), &text, t().p.text)),
                        ),
                )
                .children(gray_flag)
                .into_any_element(),
            "pi.tool-result" => self.tool_card(&e.id.to_string(), None, &text, cx),
            // Desk-A7（#86）判据 8：`pi.compaction` 持摘要 + firstKept，是**上下文事件**，
            // 不冒充普通 assistant 回答。desk 侧画成一张摘要卡（方案 20 的
            // `.entrysum`）：正文摘掉 `<summary>` 壳，脚注写 firstKept。
            // 压缩前后的 token 数不画 —— 那是 usage 记账（判据 12 归 Desk-A8）。
            "pi.compaction" => {
                let first_kept = e.parent.as_ref().and_then(|p| {
                    p.as_i64()
                        .or_else(|| p.as_str().and_then(|s| s.parse().ok()))
                });
                let reason = e
                    .extra
                    .get("data")
                    .and_then(|data| data.get("reason"))
                    .and_then(|reason| reason.as_str());
                div()
                    .flex()
                    .justify_start()
                    .px(t().d(12.))
                    .py(t().d(4.))
                    .child(
                        div().max_w(t().d(660.)).min_w(t().d(0.)).child(
                            crate::compaction_ui::summary_entry(
                                &text,
                                &crate::history::key(e).unwrap_or_default(),
                                first_kept,
                                reason,
                            ),
                        ),
                    )
                    .into_any_element()
            }
            // Desk-A10（#89）判据 11：系统提示条不是聊天正文（原文留在导出 / 历史里）。
            "pi.system" | "pi.reset" => div()
                .flex()
                .justify_center()
                .px(t().d(12.))
                .py(t().d(4.))
                .child(
                    div()
                        .text_size(t().fs(11.))
                        .text_color(rgb(t().p.muted))
                        .child(boundary_notice(&e.kind, &text).unwrap_or_default()),
                )
                .into_any_element(),
            _ => div()
                .flex()
                .justify_center()
                .px(t().d(12.))
                .py(t().d(4.))
                .child(div().text_size(t().fs(11.)).text_color(rgb(t().p.muted)).child(text))
                .into_any_element(),
        }
    }
}

/// 用户气泡里 `resource #r-12 deploy.log` 那一行认出来的附件卡片（D3，方案 A 内联 chip）。
///
/// 消息格式仍是**普通正文** —— 内核不认附件类型；这里只把正文里严格形状的一行
/// 渲染成卡片。`meta` 可选：有就显示 `GET /v1/resources/:id` 的 bytes / mime（D4），
/// 没拉到就退回正文引用里的原名 + id，不假装知道体积。
fn resource_card_element(
    id: &str,
    name: &str,
    meta: Option<&serde_json::Value>,
) -> AnyElement {
    let bytes = meta
        .and_then(|m| m.get("bytes").and_then(serde_json::Value::as_u64))
        .map(|n| format!("{} B", crate::attachments::thousand(n as usize)));
    let mime = meta
        .and_then(|m| m.get("mime").and_then(serde_json::Value::as_str))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let detail = match (bytes, mime) {
        (Some(b), Some(m)) => format!("{b} · {m}"),
        (Some(b), None) => b,
        (None, Some(m)) => m,
        (None, None) => String::new(),
    };
    div()
        .flex()
        .items_center()
        .gap(t().d(6.))
        .w_full()
        .mt(t().d(6.))
        .px(t().d(7.))
        .py(t().d(3.))
        .rounded(t().r(5.))
        .border(t().d(1.))
        .border_color(rgba(t().p.accent_tint))
        .bg(rgb(t().p.accent_soft))
        .child(
            Icon::new(IconName::FileText)
                .with_size(Size::Size(t().d(12.)))
                .text_color(rgb(t().p.accent_fg)),
        )
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .overflow_hidden()
                .text_ellipsis()
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.accent_fg))
                .child(name.to_string()),
        )
        .children(
            (!detail.is_empty()).then(|| {
                div()
                    .flex_none()
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.muted))
                    .child(detail)
            }),
        )
        .child(
            div()
                .flex_none()
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.muted))
                .child(format!("#{id}")),
        )
        .into_any_element()
}

/// 比较两次未读表：有几个会话是**新**多出未读的。
///
/// `viewing` 是当前正在流的会话 —— 它不算（那条路自己会响，见 `attend`）。
///
/// 抽成纯函数是因为这是这一层唯一容易写错的地方：少算一个就不响了，
/// 多算一个就响两声，两种都只有真机等一轮跑完才会发现。
#[cfg(test)]
fn bumped_sessions(prev: &Unread, next: &Unread, viewing: Option<i64>) -> usize {
    bumped_ids(prev, next, viewing).len()
}

/// 哪几条会话的未读**新**涨了（durable id）。`bumped_sessions` 只回数量；
/// 通知要名字，所以这里回 id 单。
fn bumped_ids(prev: &Unread, next: &Unread, viewing: Option<i64>) -> Vec<i64> {
    let viewing = viewing.map(|id| id.to_string());
    let mut ids: Vec<i64> = next
        .0
        .iter()
        .filter(|(id, st)| {
            if viewing.as_deref() == Some(id.as_str()) {
                return false;
            }
            // 表里没有的会话按 0 算 —— 引擎说"覆盖所有会话"，但别在上面押命。
            st.unread > prev.0.get(*id).map(|s| s.unread).unwrap_or(0)
        })
        .filter_map(|(id, _)| id.parse::<i64>().ok())
        .collect();
    // 引擎是 map（无序）；测试与通知文案要稳定顺序。
    ids.sort_unstable();
    ids
}

/// 顶栏那行「这个会话带什么」：`deepseek-v4-flash · smart-ass · 5 技能 · 只读`。
///
/// 空的部分**不占位** —— 四个 `·` 排成一排比什么都没有还难看。`skills` 只在有选中时
/// 出现（`0 技能` 是噪声，没有就是没有）。
fn brief_of(s: &Session) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(m) = short_model(s.model.as_deref()) {
        parts.push(m);
    }
    if let Some(tpl) = s.template.as_deref().map(str::trim).filter(|x| !x.is_empty()) {
        parts.push(tpl.to_string());
    }
    if !s.skills.is_empty() {
        parts.push(format!("{} 技能", s.skills.len()));
    }
    if s.read_only {
        parts.push("只读".into());
    }
    parts.join(" · ")
}

/// 左栏顺序：**置顶的在前**（顺序照 `pins` 给的），其余保持原来那套顺序。
///
/// 纯函数（只吃 id），所以能直接拿数字做单测 —— 排序这种事写错一次能烦一星期。
/// `"volc-ark/deepseek-v4-flash-260425"` → `"deepseek-v4-flash"`。
///
/// 摘掉两样：provider 前缀（最后一截才是模型名），和尾部 `-260425` 这种快照日期
/// （引擎把日期直接挂在名字上，留着会让 `deepseek-v4-flash-260425` 这种长串把整行吃满）。
/// `"undefined/undefined"` 是引擎真给过的值，当作没有 —— 画出来是纯噪声。
// ── 头像：对话页与设置页共用的一条取图链 ──────────────────────────────
//
// 从 `settings.rs` 挪过来的：对话页（会话行 / 消息行）也要头像，
// 两个页面各写一份取图链迟早会漂。缓存是 `Desktop::avatars` 那一份。
impl Desktop {
    /// 头像那个小客户端：地址就是 `desktop.toml` 那一个，token 走 `auth` 同一个注入点。
    pub(crate) fn avatar_client(&self) -> Option<nous_engine::media::MediaClient> {
        let url = url::Url::parse(&self.conn.host).ok()?;
        let token = self.conn.resolve_token();
        match nous_engine::media::MediaClient::new(url, token.as_deref()) {
            Ok(client) => Some(client),
            Err(e) => {
                log::warn!("头像客户端建不起来：{e}");
                None
            }
        }
    }

    /// 问一次包的清单（后台，回来 `cx.notify`）。
    pub(crate) fn avatar_load_package(&mut self, package: String, cx: &mut Context<Self>) {
        let Some(client) = self.avatar_client() else {
            self.avatars.borrow_mut().set_package(&package, None);
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let listing = {
                let client = client.clone();
                let package = package.clone();
                handle.spawn(async move { client.listing(&package).await }).await
            };
            let _ = this.update(cx, |this, cx| {
                this.chat_avatar_pkg_flying = false;
                match listing {
                    Ok(Ok(listing)) => {
                        let info = (listing.declared && !listing.layers.is_empty()).then(|| {
                            crate::avatar::PackageInfo {
                                format: listing.format.clone(),
                                layers: listing.layers.clone(),
                                colors: listing.colors.clone(),
                            }
                        });
                        log::info!(
                            "对话头像：清单回来了 {package}（declared={} 层={} 配色={}）",
                            listing.declared,
                            listing.layers.len(),
                            listing.colors.len()
                        );
                        if info.is_none() {
                            log::info!("头像：{package} 没有可用的图层");
                        }
                        this.avatars.borrow_mut().set_package(&package, info);
                    }
                    Ok(Err(e)) => {
                        log::info!("头像清单取不到：{package} {e}");
                        this.avatars.borrow_mut().set_package(&package, None);
                    }
                    Err(e) => {
                        log::info!("头像清单任务挂了：{package} {e}");
                        this.avatars.borrow_mut().set_package(&package, None);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 取缺的图层字节（一张一张来，回来 `cx.notify`）。
    pub(crate) fn avatar_load_layers(
        &mut self,
        package: String,
        picked: Vec<nous_engine::media::Picked>,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.avatar_client() else { return };
        let missing: Vec<nous_engine::media::Picked> = picked
            .into_iter()
            .filter(|p| {
                let key = format!("{package}/{}", p.path);
                self.avatars.borrow().blob(&package, &p.path).is_none() && !self.avatar_flying.contains(&key)
            })
            .collect();
        if missing.is_empty() {
            return;
        }
        for p in &missing {
            self.avatar_flying.insert(format!("{package}/{}", p.path));
        }
        for layer in missing {
            let key = format!("{package}/{}", layer.path);
            let name = layer
                .path
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string();
            let client = client.clone();
            let package = package.clone();
            cx.spawn(async move |this, cx| {
                let Some(handle) = crate::TOKIO.get().cloned() else { return };
                let image = {
                    let client = client.clone();
                    let package = package.clone();
                    let layer = layer.clone();
                    let name = name.clone();
                    handle
                        .spawn(async move {
                            client
                                .bytes(&package, &layer.layer, layer.color.as_deref(), &name, None)
                                .await
                        })
                        .await
                };
                let _ = this.update(cx, |this, cx| {
                    this.avatar_flying.remove(&key);
                    match image {
                        Ok(Ok(image)) => {
                            log::info!(
                                "对话头像：图层 OK {package}/{}（{} 字节）",
                                layer.path,
                                image.bytes.len()
                            );
                            this.avatars.borrow_mut().set_blob(&package, &layer.path, image.bytes)
                        }
                        Ok(Err(e)) => log::info!("头像图层取不到：{package}/{} {e}", layer.path),
                        Err(e) => log::info!("头像图层任务挂了：{package}/{} {e}", layer.path),
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// 对话页的头像：元素库 / 清单拉一次，然后按「列表顺序」把缺的图层排队下载。
    ///
    /// 一帧调用一次（`render` 里，聊天页才调），不是每行调一次。
    /// 同时飞的请求最多 [`Self::MAX_AVATAR_FLYING`] 条：列表上百行，冷启动全发会把
    /// 引擎和 UI 都堵住；按列表顺序发，等于先满足看得见的那些行。
    /// 下载回来的帧会再进这里（`avatar_load_layers` 落地时 `cx.notify()`）。
    pub(crate) fn ensure_chat_avatars(&mut self, cx: &mut Context<Self>) {
        if self.chat_avatar_stage & 1 == 0 {
            self.chat_avatar_stage |= 1;
            log::info!("对话头像：开始拉链路（tab 聊天页）");
        }
        if !self.chat_avatar_asked {
            self.chat_avatar_asked = true;
            if self.elements_state.data.is_none() && !self.elements_state.loading {
                self.load_elements(false, cx);
            }
        }
        // 启动竞速（2026-12-10 真机）：第一帧 engine 还是 None，上面那发
        // `load_elements` 报「还没连上引擎」就没了；`chat_avatar_asked` 已置位，
        // 不补的话元素库永远空 —— agent 头像整条链路哑掉，用户头（Desk 图标）
        // 因为不依赖引擎反而正常。连上后补拉一次，只补一次。
        if self.chat_avatar_retry
            && self.elements_state.data.is_none()
            && !self.elements_state.loading
            && self.engine.is_some()
        {
            self.chat_avatar_retry = false;
            log::info!("对话头像：引擎连上了，补拉元素库（启动竞速）");
            self.load_elements(false, cx);
        }
        if self.chat_avatar_ready {
            return;
        }
        let Some(package) = self.chat_avatar_package() else {
            if self.chat_avatar_stage & 2 == 0 {
                self.chat_avatar_stage |= 2;
                log::info!(
                    "对话头像：元素库还没数据（error={:?}，loading={}）",
                    self.elements_state.error,
                    self.elements_state.loading
                );
            }
            return;
        };
        if self.chat_avatar_stage & 4 == 0 {
            self.chat_avatar_stage |= 4;
            log::info!("对话头像：包定了 = {package}");
        }
        if !self.avatars.borrow().asked(&package) {
            if !self.chat_avatar_pkg_flying {
                self.chat_avatar_pkg_flying = true;
                self.avatar_load_package(package, cx);
            }
            return;
        }
        if self.avatars.borrow().package(&package).is_none() {
            // 问过了、没有：别再问（负缓存）。
            self.chat_avatar_ready = true;
            return;
        }
        let ids: Vec<i64> = self.sessions.iter().map(|s| s.id).collect();
        let mut slots = Self::MAX_AVATAR_FLYING.saturating_sub(self.avatar_flying.len());
        let mut all_cached = true;
        for id in ids {
            let picked = crate::avatar::preview_layers(
                &self.avatars.borrow(),
                &package,
                &format!("sess-{id}"),
                ColorMode::Whole,
                &[],
            );
            let Some(picked) = picked else {
                all_cached = false;
                continue;
            };
            for layer in picked {
                // 判「这一层下过没有」，不是「这个形状下过没有」：同层共用一个目录。
                if self.avatars.borrow().has_layer(&package, &layer.layer, layer.color.as_deref()) {
                    continue;
                }
                all_cached = false;
                if slots == 0 {
                    continue;
                }
                slots -= 1;
                self.avatar_load_layers(package.clone(), vec![layer], cx);
            }
        }
        if all_cached {
            self.chat_avatar_ready = true;
            if self.chat_avatar_stage & 16 == 0 {
                self.chat_avatar_stage |= 16;
                log::info!("对话头像：图层全齐（chat_avatar_ready）");
            }
        }
    }

    /// 同时在飞的取图上限（一帧最多补这么多）。
    const MAX_AVATAR_FLYING: usize = 4;

    /// 已经挑好层的那张脸，按档位画出来：`(槽位边长, 图宽, 图高, RenderImage)`。
    ///
    /// 三个消费方（会话行 / 消息行 / 顶栏）共用这一条，尺寸只从 [`crate::avatar::Consumer`]
    /// 来。seed 是会话 id —— 同一条会话在列表、消息、顶栏里永远是同一张脸。
    /// 槽位是正方形（微信式 contain，见 decisions.md 2026-12-10）；图在槽内居中。
    /// 没下载齐 / 清单没到就回 `None`（调用方留空槽，别画占位块）。
    pub(crate) fn avatar_render(
        &self,
        id: i64,
        consumer: crate::avatar::Consumer,
    ) -> Option<(f32, f32, f32, std::sync::Arc<RenderImage>)> {
        let (slot, source) = consumer.size();
        let package = self.chat_avatar_package()?;
        // 一次借用拿到挑图 + 合成：`preview_layers` 吃 `&AvatarCache`，
        // 中间那句 `borrow()` 的临时值如果活到 `borrow_mut()`，就是同一个 RefCell
        // 借两次（运行时 panic，不是编译错）。
        let mut cache = self.avatars.borrow_mut();
        let picked = crate::avatar::preview_layers(
            &cache,
            &package,
            &format!("sess-{id}"),
            ColorMode::Whole,
            &[],
        )?;
        let image = crate::avatar::image(&mut cache, &package, &picked, source)?;
        // 微信式方槽 contain（2026-12-10 用户拍板）：槽位固定 `slot × slot` 正方形，
        // 人物在里面等比缩到**宽高都不超槽**再居中。之前「宽固定、高随人物比例」
        // 会让竖长条的机器人比气泡还高、行高矮不一 —— 那不是 IM 的长相。
        let scale = slot as f64
            / (image.rgba.width().max(1) as f64).max(image.rgba.height().max(1) as f64);
        let (w, h) = (
            (image.rgba.width() as f64 * scale) as f32,
            (image.rgba.height() as f64 * scale) as f32,
        );
        Some((slot as f32, w, h, crate::avatar::render_image(&image.rgba)))
    }
}

fn short_model(model: Option<&str>) -> Option<String> {
    let tail = model?
        .split('/')
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != "undefined")
        .next_back()?;
    if let Some((head, digits)) = tail.rsplit_once('-') {
        if digits.len() == 6 && digits.chars().all(|c| c.is_ascii_digit()) && !head.is_empty() {
            return Some(head.to_string());
        }
    }
    Some(tail.to_string())
}

/// `/opt/Nous/content/new1/map/qrd3wh` → `…/map/qrd3wh`；`/root` → `/root`。
///
/// 会话列表里 90% 的 `cwd` 是同一个目录，只要末两段就够区分，前面全部省略成 `…`。
fn short_cwd(cwd: Option<&str>) -> Option<String> {
    let cwd = cwd?.trim();
    if cwd.is_empty() {
        return None;
    }
    let parts: Vec<&str> = cwd.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() <= 2 {
        return Some(cwd.to_string());
    }
    Some(format!("…/{}", parts[parts.len() - 2..].join("/")))
}

fn order_ids(in_order: &[i64], pins: &[i64]) -> Vec<i64> {
    let mut out: Vec<i64> = Vec::with_capacity(in_order.len());
    for id in pins {
        if in_order.contains(id) && !out.contains(id) {
            out.push(*id);
        }
    }
    for id in in_order {
        if !out.contains(id) {
            out.push(*id);
        }
    }
    out
}

/// 错误原文可能很长（引擎把上游 400 的整段 JSON 递上来）。红条只给人看前 90 个字，
/// 全文在 `%LOCALAPPDATA%` 下的 `nousdesk/desktop.log` 里。
fn short_text(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if out.chars().count() < text.chars().count() {
        out.push('…');
    }
    out
}

/// 连引擎：拿配置 → 直连这一个地址 → 拉会话列表 + 设备信息 + 能力表。全在 tokio 上。
///
/// 配置**从调用方传进来**，不在这里再读一次盘：设置页刚保存完就重连，
/// 重新读盘会让「保存了什么」和「连了什么」有可能对不上。
async fn load_engine(
    cfg: Config,
    recent: Recent,
) -> Result<
    (
        Arc<EngineClient>,
        Vec<Session>,
        Option<nous_engine::types::Device>,
        String,
        Option<nous_engine::Capabilities>,
        Option<usize>,
        Vec<String>,
    ),
    String,
> {
    let token = cfg.resolve_token();
    let engine = EngineClient::with_token(&cfg.host, Duration::from_secs(10), token.as_deref())
        .map_err(|e| e.to_string())?;
    let sessions = active_sessions(engine.sessions().await.map_err(|e| e.to_string())?.items);
    let mut sessions = sessions;
    sort_sessions(&mut sessions, &recent);
    // 设备信息只用于「关于」展示 + DEMO 角标，拿不到不妨碍连接。
    let device = engine.device().await.ok();
    // 能力表拿不到就当没有：所有功能面按 Unknown 灰掉，不猜。
    let caps = engine.capabilities().await.ok();
    // Desk#14：运行时路由对齐只是提示，拿不到 / 解析失败都不拦连接。
    let (route_count, route_drift) = match engine.routes().await {
        Ok(snapshot) => {
            let mut client = nous_engine::client_paths()
                .iter()
                .chain(nous_engine::stats_paths())
                .chain(nous_engine::pin_paths())
                .map(|(m, p)| format!("{m} {p}"))
                .collect::<Vec<_>>();
            client.push("GET v1/_routes".to_string());
            let routes: Vec<_> = snapshot
                .routes
                .iter()
                .map(|r| (r.method.as_str(), r.path.as_str()))
                .collect();
            let client: Vec<_> = client.iter().map(String::as_str).collect();
            crate::capability::route_drift(&client, &routes)
        }
        Err(_) => (0, Vec::new()),
    };
    let route_count = if route_count == 0 { None } else { Some(route_count) };
    Ok((
        Arc::new(engine),
        sessions,
        device,
        cfg.host.clone(),
        caps,
        route_count,
        route_drift,
    ))
}

/// Desk#17：multi-window `selection` 决策的**唯一两处判断**（其余都是 I/O）。
///
/// 聚焦才轮询（失焦停，别拿电池换同步）；正在编辑 / 发送时不抢焦点；
/// 远端 id 变了才切本地会话。这里只做布尔决策，GPUI 定时器和 HTTP 在调用方。
pub(crate) fn selection_poll_allowed(
    focused: bool,
    streaming: bool,
    editing: bool,
    has_engine: bool,
) -> bool {
    focused && !streaming && !editing && has_engine
}

/// 一轮轮询**实际会产生哪些 GET**（#17 判据 2 的计数缝）。
///
/// `start_poll` 从这一个对象派生请求：失焦 / 编辑 / 流式 / 没连引擎时三个都不发；
/// 聚焦轮才发 sessions + unread + selection。测试数 `selection` 这一项，
/// 不必启真定时器也能证明「失焦不发 `GET /v1/selection`」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PollTargets {
    pub sessions: bool,
    pub unread: bool,
    pub selection: bool,
}

/// 「忙」的两路来源合一：任一成立就算在跑（`Desktop::busy` 的口径，测试钉在这里）。
///
/// 单列成自由函数是为了能被测：两条来路各自都出过事（`streaming` 被秒回看门狗
/// 清掉、`run_live` 依赖快照），合成规则只该有一份。
pub(crate) fn busy_now(streaming: bool, run_live: bool, engine_busy: bool) -> bool {
    streaming || run_live || engine_busy
}

/// 会话列表那份快照还新不新（引擎 `busy` 只在 5 秒内算数）。
pub(crate) fn busy_is_fresh(age: Option<std::time::Duration>) -> bool {
    age.is_some_and(|age| age < std::time::Duration::from_secs(5))
}

/// 投递面板该不该开：**忙**（三路合一）或被引擎拒过那一句，而且手上有字
/// （被拒那句的正文在 `pending` 里，不占输入框）。
pub(crate) fn delivery_opens(busy: bool, rejected: bool, body_empty: bool) -> bool {
    (busy || rejected) && !(body_empty && !rejected)
}

pub(crate) fn poll_targets(
    focused: bool,
    streaming: bool,
    editing: bool,
    has_engine: bool,
) -> PollTargets {
    let go = selection_poll_allowed(focused, streaming, editing, has_engine);
    // **会话列表比另外两项要早一步理解**（2026-12-07）：引擎在 `/v1/sessions` 的
    // `busy` 是「这一轮到底在不在跑」唯一靠得住的来源（快照是连接时那份，一轮起在
    // 连上之后就没有 run 可看）。它要是只在「空闲且没在打字」时才拉，偏偏在用
    // 投递面板的那一刻是**最旧的** —— 那还判什么忙闲。所以聚焦且连着引擎就拉：
    // 每 3 秒一个小 JSON，比一次误判便宜。
    PollTargets {
        sessions: focused && has_engine,
        unread: go,
        selection: go,
    }
}

pub(crate) fn should_adopt_remote_selection(
    local: Option<i64>,
    remote: Option<i64>,
    streaming: bool,
    editing: bool,
) -> bool {
    // 远端清空（None）不算「切到别的会话」：那边关窗/退出了，不该把这边拖进空态。
    match remote {
        Some(id) => Some(id) != local && !streaming && !editing,
        None => false,
    }
}

/// Desk#17 负向哨兵的可测缝：`PUT /v1/default` 成功后，把**回包**的 default
/// 抄进本地模型编目快照。删掉这次复制，设置页那行就会显示旧值（票面判据 1）。
pub(crate) fn apply_default_receipt(
    models: &mut nous_engine::types::Models,
    receipt: nous_engine::types::ModelRef,
) {
    models.default = Some(receipt);
}

/// 归档掉 `gone` 之后，右栏该退到哪一条。
///
/// `sessions` 是**已经排好序**的列表（`sort_sessions` + 置顶那一套，跟左栏看到的一致），
/// 取第一条不是它的 = 「最近一条能说话的」。`busy` 的不排除：在跑的会话也能看。
/// 取不到就 `None`，调用方据此回空态（清 entries + 停 SSE）。
pub(crate) fn next_selection_after_archive(sessions: &[Session], gone: i64) -> Option<i64> {
    sessions.iter().find(|s| s.id != gone).map(|s| s.id)
}

/// 侧栏只列**没归档**的会话。
///
/// 引擎按 #67 口径会把已归档会话连同 `archived` 墓碑一起返回（`wire.md`
/// 「本库口径」：显示/隐藏是客户端的事，不许在引擎里滤行）。墓碑是对象不是布尔，
/// 出现过一次（`purged` 前 / 后）都算归档；捞回后墓碑回到 `null`，那一行自然回来。
///
/// 所有「把 `GET /v1/sessions` 灌进侧栏」的入口都必须过这里 —— 少一处，
/// 归档成功那一行就还挂在列表里，看起来像「点了没反应」。
pub(crate) fn active_sessions(items: Vec<Session>) -> Vec<Session> {
    items.into_iter().filter(|s| s.archived.is_none()).collect()
}

/// 引擎错误的提示语：[`EngineError::Engine`] 的 `message` **原文**逐字给用户
/// （409 会列出活分支，那些字有用），不加前缀、不翻译、不截断。
/// 网络 / URL 层没有引擎的 `message`，用 `Display` —— 那种错误没有「原文」可言。
pub(crate) fn error_notice(err: &EngineError) -> String {
    match err {
        EngineError::Engine { message, .. } => message.clone(),
        other => other.to_string(),
    }
}

/// Desk-A6R3（#95）：上下文排除写请求的幂等锚。
///
/// **不是**「每次点击一个新锚」：同一批目标的重试要靠同一个锚（忙时 409 之后重发
/// 不落第二条审计）。这里只负责铸一个新锚，复用规则在
/// [`crate::context_edit::ContextEdit::begin`]。
fn new_context_anchor() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("desk-ctx-{n}-{}", std::process::id())
}

/// 会话排序。**聊过的一律在上面，只有壳子的在下面** —— 两堆分开排。
///
/// 以前是一个比较器把两套刻度混着比：`last.id`（全局单调的 entry 序号，真聊过的会话是
/// 几百）跟会话 id（空会话是 1500+）。结果 **15 条真聊过的会话全部掉到 111 名以后**，
/// 上面 110 行是 134 条空壳（2026-11-16 量出来的，见 `验证.md`）。这不是调参能救的，
/// 是两个序列根本不可比。
///
/// 现在是两层：
///
/// 1. **有 `last` 的**：按 `last.id` 倒序 = 最后说话的在最上面。`EntryId` 全局单调
///    （durable 的 `conversation-tails` 就靠这条），实测也成立：session 465 → 483、
///    session 2 → 411。所以这一层**不需要时间**。
/// 2. **没有 `last` 的**：先看本机「最近打开」（`recent.rs`，只在这台机器上），
///    再退化成会话 id 倒序（= 建的先后）。引擎对这 134 条什么时间都不给，
///    本地那份是唯一能让「我刚点开的那条」浮上来的东西。
///
/// 置顶再叠在这一切之上（`order_ids`），不在这个比较器里。
fn sort_sessions(sessions: &mut [Session], recent: &Recent) {
    sessions.sort_by_key(|s| std::cmp::Reverse(sort_key(s, recent)));
}

/// 排序键。三段的含义见 `sort_sessions`：`(层, 层内小档, 数值)`，整套降序。
///
/// 第一段的取值：`2` = 有对话，`1` = 空会话。
fn sort_key(s: &Session, recent: &Recent) -> (u8, u8, u64) {
    if let Some(entry) = s.last.as_ref().and_then(|l| l.id.as_i64()) {
        return (2, 0, entry.max(0) as u64);
    }
    // 引擎偶尔给 `updatedAt`（毫秒）：它比「本机什么时候点开」更硬，先认它。
    // 秒级排序就够了，所以统一折成秒。
    if let Some(ms) = s.updated_at {
        return (1, 2, (ms.max(0) as u64) / 1000);
    }
    if let Some(ts) = recent.ts(s.id) {
        return (1, 1, ts);
    }
    (1, 0, s.id.max(0) as u64)
}

/// 一行的「长相」。轮询时只比这个，不变就不 `cx.notify()`。
/// 活跃度：最后一条 entry 的 id。没有 entry 的新会话退化成会话 id。
///
/// **只给「有没有新动静」用**（轮询比对、分支视图），**不要**拿它排左栏 ——
/// 左栏的排序要分层，见 `sort_sessions`。
pub(crate) fn activity_of(s: &Session) -> i64 {
    s.last.as_ref().and_then(|l| l.id.as_i64()).unwrap_or(s.id)
}

/// 一段**可选中**的文本。
///
/// GPUI 里 `div().child("…")` 画出来的是死的 StyledText，鼠标拖不动 —— 整个界面
/// 一个字都复制不出来就是这个原因。`TextView` 才有选区（拖选、双击选词、Ctrl+C）。
///
/// 真渲染 markdown：标题、粗体、列表、表格、代码块都按语法走。
/// 代码块带高亮 + 一个「复制」（见 `code_highlighter` / `code_copy_button`）。
fn selectable(id: &str, text: &str, color: u32) -> TextView {
    TextView::markdown(ElementId::Name(format!("t-{id}").into()), chat_md(text))
        .selectable(true)
        .text_size(t().fs(13.5))
        .text_color(rgb(color))
        .style(md_style())
        .code_block_actions(code_copy_button)
        // 全局同一份 Arc：框架靠这个判断「这块代码没变，别重算高亮」
        .shared_code_block_highlighter(code_highlighter())
}

/// 一段**可选中**的等宽文本（工具输出、代码）。
///
/// 包成代码块：markdown 才不会把 `#`、`- `、`|` 这些当成标题/列表/表格去排版，
/// 空白也原样保留。围栏长度跟着内容走（[`crate::export::fenced_code`]）——
/// 那段纯逻辑搬去 export 了，导出工具输出用的也是同一个。
/// 一行**可选中**的短值（放在 kv 右边）：行内代码的等宽 + 不换行，
/// 但背后是 TextView —— 拖选、双击选词、Ctrl+C 跟正文里一样。
fn selectable_inline(id: &str, text: &str) -> TextView {
    // 值里本身有反引号时换成撇号：行内代码不能被自己的内容截断。
    let body = format!("`{}`", text.replace('`', "'"));
    TextView::markdown(ElementId::Name(format!("ti-{id}").into()), body)
        .selectable(true)
        .text_size(t().fs(9.5))
        .text_color(rgb(t().p.text_2))
}

fn selectable_code(id: &str, text: &str) -> TextView {
    TextView::markdown(
        ElementId::Name(format!("tc-{id}").into()),
        crate::export::fenced_code(text),
    )
    .selectable(true)
    .text_size(t().fs(11.5))
    .font_family("Consolas")
    .text_color(rgb(t().p.text_2))
}

/// 给人看的体积：`12 B` / `1.9 KB`。
fn size_text(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    }
}

/// 时间线一步的类别色（demo 05 的分段条 / chip 小点、11 的图例）。
///
/// 映射只有这一处：`run = 主色`（正在长）、`park = 警告`、`done = 成功`、
/// `bad = 错误`、`other = 淡灰`（认不出的状态不假装是四类之一）。
/// 时间线左列：这次调用的**开始时刻**（`HH:MM:SS`，本地时区）。
///
/// 真相优先用引擎 `tasks[].startedAt`（快照里给的）；引擎跑的过程中不推快照，
/// 拿不到时就退回「desk 收到 start 帧的时刻」（本地观测，`live.rs::ToolRun::seen_at`）。
/// 两样都没有就不写时刻（`--:--:--`），**不编一个**。
fn tool_clock(run: &crate::live::ToolRun) -> String {
    use chrono::TimeZone as _;
    let epoch = run.started_at.or(run.seen_at);
    match epoch.and_then(|ms| chrono::Local.timestamp_millis_opt(ms).single()) {
        Some(time) => time.format("%H:%M:%S").to_string(),
        None => "--:--:--".to_string(),
    }
}

/// Desk fork：继承段与本分支之间的那条分割线（demo 第三屏的「分叉点」）。
fn fork_divider(at: i64) -> AnyElement {
    div()
        .mx(t().d(18.))
        .my(t().d(10.))
        .flex()
        .items_center()
        .gap(t().d(8.))
        .font_family(crate::board_art::mono())
        .text_size(t().fs(9.5))
        .text_color(rgb(t().p.muted))
        .child(div().flex_1().h(gpui::px(1.)).bg(rgb(t().p.line)))
        .child(
            div()
                .flex_none()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(t().p.text_2))
                .child("分叉点"),
        )
        .child(div().flex_none().child(format!("#{at} · 从这条之后是新分支")))
        .child(div().flex_1().h(gpui::px(1.)).bg(rgb(t().p.line)))
        .into_any_element()
}

fn tool_tone_color(tone: crate::tool_ui::Tone) -> u32 {
    use crate::tool_ui::Tone;
    match tone {
        Tone::Run => t().p.accent,
        Tone::Park => t().p.warn,
        Tone::Done => t().p.ok,
        Tone::Bad => t().p.danger,
        Tone::Other => t().p.faint,
    }
}

/// 时间轴方点的颜色（demo 11：运行中的方点是**正文色**，不是主色 ——
/// 主色在这个位置会跟「可点的东西」混淆；等待是空心圈，这里用警告色填小一号）。
fn tool_dot_color(tone: crate::tool_ui::Tone) -> u32 {
    use crate::tool_ui::Tone;
    match tone {
        Tone::Run => t().p.text,
        Tone::Park => t().p.warn,
        Tone::Done => t().p.ok,
        Tone::Bad => t().p.danger,
        Tone::Other => t().p.faint,
    }
}

/// 竖排状态钢印的底色（demo 10/11 的 `.strip`）：运行 = 正文色块（白字），
/// 完成 / 等待 / 失败各一色，认不出的状态用中性灰。
fn tool_strip_bg(tone: crate::tool_ui::Tone) -> u32 {
    use crate::tool_ui::Tone;
    match tone {
        Tone::Run => t().p.text,
        Tone::Park => t().p.warn,
        Tone::Done => t().p.ok,
        Tone::Bad => t().p.danger,
        Tone::Other => t().p.muted,
    }
}

/// 列表右上角那格时间。`updatedAt` 为 null 就返回 `None` —— **不编时间**
/// （引擎没记过就是没记过，拿文件 mtime 冒充是错的）。
///
/// 相对时间的规矩：今天给钟点、昨天给「昨天」、一周内给几天前、今年给月日、再往前给年月日。
pub(crate) fn when_text(updated_at: Option<i64>) -> Option<String> {
    use chrono::{Datelike as _, Local, TimeZone as _};
    let t = Local.timestamp_millis_opt(updated_at?).single()?;
    let now = Local::now();
    let days = (now.date_naive() - t.date_naive()).num_days();
    Some(match days {
        0 => t.format("%H:%M").to_string(),
        1 => "昨天".to_string(),
        d if (2..7).contains(&d) => format!("{} 天前", d),
        _ if t.year() == now.year() => format!("{}月{}日", t.month(), t.day()),
        _ => format!("{}/{}/{}", t.year(), t.month(), t.day()),
    })
}

fn sig_of(s: &Session) -> (i64, String, Option<i64>, Option<String>, bool) {
    (
        s.id,
        s.name.clone(),
        s.last.as_ref().and_then(|l| l.id.as_i64()),
        s.last.as_ref().and_then(|l| l.text.clone()),
        s.busy.is_some(),
    )
}

/// 窗口几何变了就落盘（`Desktop` 的方法体搬出来当自由函数：`impl Desktop` 的
/// 块早在上面就结束了，为这一个方法再开一个 `impl` 不划算）。节流 400ms：
/// 拖拽 / 缩放时每帧都在变，没必要每帧写。
///
/// 节流吃掉的那一下（调完窗口立刻关）由 `on_app_quit` 兜底；
/// 真异常退出（kill -9）丢的也只是最后一次调整，不值得为它加事务。
fn save_window_geometry(desk: &Desktop, window: &Window) {
    const THROTTLE: std::time::Duration = std::time::Duration::from_millis(400);
    let state = crate::window_state::WindowState::from_bounds(window.window_bounds());
    if desk.win_geom.get() == Some(state) {
        return;
    }
    let now = std::time::Instant::now();
    if let Some(at) = desk.win_geom_at.get()
        && now.duration_since(at) < THROTTLE
    {
        return;
    }
    desk.win_geom.set(Some(state));
    desk.win_geom_at.set(Some(now));
    if let Err(e) = state.save() {
        // 写不进去不影响用，只记一行 —— 别弹提示打扰人。
        log::warn!("窗口几何没存下：{e}");
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 每帧把当前皮拍进帧内快照 —— 下面 50 多个自由函数（pill / nav_row /
        // theme_thumb…）拿不到 cx，统一 `crate::theme::cur()` 取。
        // GPUI 的 text_style_stack 也是这个套路；快照不是第二个真相，每帧重取。
        crate::theme::begin_frame(cx);
        // Desk#100：帧号 + 把分页/合并时挂上的滚动锚落到像素级（要等布局刷一帧）。
        self.frame = self.frame.wrapping_add(1);
        self.flush_anchor();
        // selection 轮询要知道「人是不是正在打字」；render 是唯一每帧都有 `&Window` 的地方。
        self.input_focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        // 02-C：切会话要填回去的草稿（`set_value` 要 `&mut Window`，而切会话那条路
        // 拿不到）—— 在这里搭上，只停一帧。`set_value` 不发 `Change`，所以基线
        // （`draft_seen`）在排队时就已经对齐了。
        if let Some(text) = self.draft_fill.take() {
            self.input
                .update(cx, |input, cx| input.set_value(text, window, cx));
            // 填回来的这段也算「已经在那儿的字」：长粘贴的增量兜底从这一行之后重新算。
            self.sync_paste_baseline(cx);
            // Desk#73：上传回包带回来的是**新内容**，02-C 那条「代码改输入框不发 Change」
            // 的坑在这里同样成立 —— 主动记一次草稿，别让这段只活到下一次敲键。
            if std::mem::take(&mut self.draft_fill_is_new) {
                self.draft_on_change(cx);
            }
        }
        // `NOUS_AUTO_PUBLISH`：render 是每帧都拿得到 `&mut Window` 的地方，说明框要它。
        if std::mem::take(&mut self.autopublish_open) {
            self.resource_publish_open(true, window, cx);
        }
        // 窗口几何（大小 / 位置 / 最大化）变了就记一笔，见 `window_state.rs`。
        // 放 render 开头是因为这是唯一每帧都能拿到 `&Window` 的地方。
        save_window_geometry(self, window);
        // md.rs 是样品间共用的模块（example 也 #[path] 引它），不认识 crate::theme；
        // 每帧把当前皮的 md 相关色拆成裸值灌进去。
        {
            let s = crate::theme::cur();
            crate::md::set_md_skin(
                s.p.accent, s.p.muted, s.p.accent_soft, s.p.accent_fg,
                s.p.code_bg, s.p.line, s.p.text, s.p.text_2, s.p.panel,
                s.type_scale, s.dark,
            );
        }

        // `NOUS_DESKTOP_OPEN=triggers-*`：清单一到就把对应那一层拉起来（只为验界面）。
        // 五个钩子共用这一处：`VerifyHook` 的五个值各干一件事，细节在
        // `run_verify_hook`；`take` 掉就只执行一次（之后每帧 render 不再碰它）。
        if self.verify_hook != VerifyHook::None
            && self.triggers.layer == crate::triggers::Layer::Main
            && let Some(first) = self.triggers.data.as_ref().and_then(|d| d.triggers.first())
        {
            let name = first.name.clone();
            let hook = std::mem::take(&mut self.verify_hook);
            self.run_verify_hook(hook, &name, window, cx);
        }

        // `NOUS_DESKTOP_OPEN=graph`：会话一到就进分支视图并开路线图（只为验界面）。
        if self.auto_graph && !self.sessions.is_empty() && !self.graph_view.is_open() {
            self.auto_graph = false;
            let root = self
                .sessions
                .iter()
                .filter(|s| s.parent.is_none())
                .map(|s| s.id)
                .next()
                .unwrap_or(self.sessions[0].id);
            self.enter_branches(root, cx);
            self.open_graph(root, cx);
        }

        // `NOUS_DESKTOP_OPEN=newcat`：数据一到就把两步弹层拉起来（只为验界面）。
        if self.auto_newcat > 0 && self.new_cat.input.is_none() {
            let ready = self.sections[self.section]
                .data
                .as_ref()
                .is_some_and(|d| !d.presets.is_empty() || !d.categories.is_empty());
            if ready {
                let step = self.auto_newcat;
                self.auto_newcat = 0;
                self.open_new_category(window, cx);
                if step == 2 {
                    // 第二步要有父级才看得出面包屑：挑第一个真类别。
                    let first = self.sections[self.section]
                        .data
                        .as_ref()
                        .and_then(|d| d.categories.first().cloned());
                    self.new_cat.parent = first;
                    self.new_cat_set_step(2, window, cx);
                }
            }
        }

        // 面板的过滤快照只在 render 里算一次：键盘 ↵ 和鼠标点都认这一份，
        // 不会「看到的」和「选中的」对不上。
        self.refresh_slash(cx);

        // 对话页头像：一帧补几条缺的图层（限流，见 `ensure_chat_avatars`）。
        // 只在聊天页拉，别的页签不烧请求。
        if self.tab == Tab::Chats {
            self.ensure_chat_avatars(cx);
        }

        // 窄窗：类别树不再常驻，中间列自己在「列表 / 类别 / 某类别」三层里钻（见 `NarrowCol`）。
        let narrow_tree = window.viewport_size().width.as_f32() < TREE_FOLD_W;
        self.narrow = narrow_tree;
        if !narrow_tree {
            // 宽窗三栏常驻：层级没有意义，拉宽就归位。
            self.narrow_col = NarrowCol::List;
        }
        // 设置 / 归档库是**整页**：连 Template 的类别树和列表一起让位。
        // 只顶替最右一格的话，1280 下它们只剩 676，640 下只剩 36 —— 输入框里
        // 连一句完整的话都看不见（坑.md 57 是同一类问题，那条只修了滚动条）。
        let page_open = self.settings_open || self.archive_open || self.editor.open;

        let main_col: AnyElement = if page_open {
            div().into_any_element()
        } else {
            match self.tab {
                Tab::Chats => self.render_session_list(cx).into_any_element(),
                // Template 页是**两栏**：类别树 + 预设列表。跟聊天页那一栏不是一个东西。
                Tab::Templates => {
                    // 窄窗只有一列：类别那一层占住中间列，列表这一层让位（详情列始终在）。
                    let tree_layer = !narrow_tree || self.narrow_col == NarrowCol::Tree;
                    div()
                        .flex()
                        .flex_row()
                        .flex_1()
                        .h_full()
                        .min_w(t().d(0.))
                        .children(tree_layer.then(|| self.render_preset_tree(narrow_tree, cx)))
                        .children((!tree_layer).then(|| self.render_templates(narrow_tree, cx)))
                        .child(if self.new_preset.is_some() {
                            self.render_new_preset(window, cx)
                        } else {
                            self.render_detail(window, cx)
                        })
                        .into_any_element()
                }
                Tab::Triggers => self.render_triggers(cx).into_any_element(),
                // 资源页自带三栏（树 / 列表 / 详情），自己画完全宽。
                Tab::Resources => crate::resources::render(self, cx, narrow_tree).into_any_element(),
                // 元素库自带两栏（清单 / 详情），自己画完全宽。
                Tab::Elements => crate::elements::render(self, cx).into_any_element(),
                // 数据监控室是三列整页（拉片 / 六屏 / 时间线），自己画完全宽。
                Tab::Data => self.render_data_console(cx).into_any_element(),
            }
        };

        // New Manual **顶替**右侧聊天区，不再盖住整窗：左导航和会话列表永远在。
        // 尺寸基准也因此从整窗 vmin 换成右格 cqmin（见 `board_art::M`）。
        // 设置页也顶替右栏，但它优先级更高：正在改连接时别把盘面盖在上面。
        let right: AnyElement = if self.settings_open {
            self.render_settings(window, cx)
        } else if self.archive_open {
            self.render_archive(cx)
        } else if self.tab != Tab::Chats {
            // Template / 触发器页自带完整栏，聊天区这一格不画 ——
            // 留着它会和页面的第三栏叠在一起（`flex_1` 撑开之后真的叠过）。
            div().into_any_element()
        } else if self.newchat.open {
            self.render_board(window, cx)
        } else {
            self.render_chat(window, cx).into_any_element()
        };

        let skin = crate::theme::cur();
        let shell_root = div()
            .flex()
            .flex_row()
            .size_full()
            // 字体族 / 行高只在皮显式指定时才注入。默认皮两项都留空 ——
            // 强行套 `.SystemUIFont` 会让整片文本加载不到字体而消失（踩过）。
            // 字号走各处的 `t().fs(..)`，默认倍率 1.0 不动观感。
            .when(!skin.font.is_empty(), |el| el.font_family(skin.font))
            .when(skin.line_height > 0., |el| el.line_height(px(skin.lh().as_f32())))
            .bg(rgb(skin.p.chat_bg))
            .child(self.render_icon_bar(cx))
            .child(main_col)
            // 会话内跳转目录（J）：只在聊天页、选中了会话、且**盘面没开**时出现。
            // New Manual 顶替右栏时那一列会把它挤窄，所以一并让开。
            .children(
                (self.tab == Tab::Chats
                    && self.selected.is_some()
                    && !self.newchat.open
                    && !self.settings_open
                    && !self.archive_open
                    // 画不画只认 `nav_column_shown`：手动折叠（「不想看」）与
                    // 窄窗让位（「没地方放」，坑.md 58）串联，别在这里另写条件。
                    && nav_column_shown(
                        window.viewport_size().width.as_f32(),
                        self.nav_folded,
                    ))
                    .then(|| {
                        let groups = self.nav_groups();
                        if groups.is_empty() {
                            return div().into_any_element();
                        }
                        let from = self.nav.from_of(self.entries.len());
                        // Desk-A6R3（#95）：目录列带上勾选模式 / 能力门 / 忙提示 / 灰带。
                        // 全部现算现传 —— 目录不自己另算一份灰态。
                        let ctx_map = self.context_map();
                        let gate = self
                            .disabled_reason(crate::capability::Feature::ContextExclusions);
                        let busy_pill = self.context_busy_pill();
                        let stats = self.context_stats();
                        // 组头小头像在这里算（render 现场 `self` 在手），
                        // 目录列里不碰实体 —— 那边实体正被渲染租占用着。
                        let nav_avatar = self
                            .selected
                            .and_then(|id| self.avatar_render(id, crate::avatar::Consumer::Nav));
                        crate::nav_ui::nav_column(
                            &self.entries,
                            &groups,
                            nav_avatar,
                            &self.nav,
                            from,
                            self.bar(Bar::Nav),
                            &self.ctxedit,
                            &ctx_map,
                            stats,
                            gate,
                            busy_pill,
                            cx,
                        )
                    }),
            )
            // 别人的 New Manual 盘面顶替右栏；没开时才是聊天区。
            //
            // 这层容器是**窄窗的总闸**：右栏里任何一页只要内容比窗口宽，页面自己的
            // `min-content` 就会把这一栏撑出去 —— 于是滚动视口的右边缘跑到窗口外面，
            // 滚动条跟着一起消失（见 坑.md 57）。`min_w(0)` 让它肯收缩，
            // `overflow_hidden` 把溢出裁在窗口边上，滚动条就还在窗口里。
            // Template 页的「右栏」在 `main_col` 里面（第三栏），这一格是空的。
            // **空的也别占位**：它带着 `flex_1`，会把主栏挤到一半宽 —— 640 宽时
            // 模板列表 240 之后只剩 52px，右栏的图/空状态全被压成一条（见 坑.md 64）。
            .children(
                // **资源页 / 元素库也有自己的栏目**，跟模板页同理：这一格必须空着不挂，
                // 否则那个空 `flex_1` 会把主栏挤成一半宽（坑.md 64；资源页漏过一次，
                // 元素库第一次也漏了 —— 症状是右半屏一片灰，页面只剩 614px）。
                (!matches!(self.tab, Tab::Templates | Tab::Resources | Tab::Elements) || page_open).then(|| {
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .overflow_hidden()
                        // 点右栏（聊天区 / 输入框 / 盘面）就把「键盘停在列表上」放下，
                        // 否则在聊天区按 ↓ 会偷偷把左边选中项挪走。
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _: &MouseDownEvent, _, cx| {
                                if this.list_keys {
                                    this.list_keys = false;
                                    cx.notify();
                                }
                            }),
                        )
                        .child(if self.editor.open {
                            self.render_editor(cx)
                        } else {
                            right
                        })
                }),
            );

        // 配置面板挂在**整窗**这一层，不塞进输入区：塞进去它是 absolute 浮层，
        // 超出输入区那 130px 的部分 hitbox 会被裁掉 —— 画得出来、hover 也变色，
        // 但 on_click 一次都进不来（踩过）。
        let body = div()
            .relative()
            .size_full()
            .child(shell_root)
            // 合同主版本不匹配：明确报，不猜、不降级。只是一条横幅，不动别的布局。
            //
            // 形态（demo/desk8/preview.html 方案 B，已挑定）：淡红底 + 3px 左边条 + 深红字，
            // 右侧「详情」展开第二行（两个版本号 + 一句该怎么办）。
            // 为什么不用整条红底白字：那是「正在出事」的响度，而版本不匹配是**持续状态**，
            // 整条红挂一天会让人要么习惯它、要么把整个窗口关掉 —— 两种都糟。
            // 红色只留一条 3px 的线：眼睛扫到就停，不抢内容的体积。
            .children(self.contract_mismatch().then(|| {
                let open = self.contract_banner_open;
                let engine = self.engine_contract();
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .flex()
                    .flex_col()
                    .bg(rgb(t().p.danger_soft))
                    .border_l(t().d(3.))
                    .border_color(rgb(t().p.danger))
                    .text_size(t().fs(11.5))
                    .text_color(rgb(t().p.danger_fg))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(t().d(10.))
                            .px(t().d(12.))
                            .py(t().d(3.))
                            .child(match engine {
                                Some(engine) => format!(
                                    "! 客户端与引擎版本不匹配（客户端 contract {} · 引擎 {engine}）",
                                    crate::capability::CLIENT_CONTRACT
                                ),
                                None => "! 客户端与引擎版本不匹配".to_string(),
                            })
                            .child(div().flex_1())
                            .child(
                                Button::new("contract-banner-detail")
                                    .ghost()
                                    .small()
                                    .compact()
                                    .label(if open { "收起" } else { "详情" })
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.contract_banner_open = !this.contract_banner_open;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(open, |el| {
                        el.child(
                            div()
                                .px(t().d(12.))
                                .pb(t().d(4.))
                                .text_size(t().fs(11.))
                                .child(format!(
                                    "本客户端只认 contract {}；引擎报的是 {}。                                     主版本不同意味着字段形状可能已变 —— 这里不猜、不降级：                                     要么换客户端，要么把引擎换回同一代。",
                                    crate::capability::CLIENT_CONTRACT,
                                    engine.map_or_else(|| "（没连上）".to_string(), |n| n.to_string()),
                                )),
                        )
                    })
            }))
            .children(self.cfg_overlay(window, cx))
            // 02-C：草稿历史浮层。跟配置面板同一层、同一个理由（hitbox 裁剪）。
            .children(self.drafts_overlay(window, cx))
            // Desk-A7（#86）：自动压缩设置浮层（锚在压缩卡上）。
            .children(self.compaction_overlay(window, cx))
            // 「≡ 更多」菜单压在最上面（它自带一层点空白收起的罩子）。
            .children(self.menu_open.then(|| self.render_menu_overlay(cx)))
            // 触发器：保存冲突（挂在整窗，坐标才是窗口坐标）。
            // 行右键菜单走 gpui-kit 的 `ContextMenuExt`，不再往这一层挂浮层。
            .children(
                (self.tab == Tab::Triggers && self.triggers.conflict.is_some())
                    .then(|| self.trigger_conflict_overlay(cx)),
            )
            // 类别树：右键菜单 / 新建·改名表单 / 删除确认（#13 返工恢复）
            .children(
                (self.tab == Tab::Triggers && self.triggers.cat_menu.is_some())
                    .then(|| self.cat_menu_overlay(cx)),
            )
            // 资源页的类别行右键菜单：同样挂在整窗（坐标才是窗口坐标）。
            .children(
                (self.tab == Tab::Resources && self.resources.cat_menu.is_some())
                    .then(|| crate::resources::cat_menu_overlay(self, cx)),
            )
            .children(
                (self.tab == Tab::Triggers && self.triggers.cat_form.is_some())
                    .then(|| self.cat_form_overlay(cx)),
            )
            .children(
                (self.tab == Tab::Triggers && self.triggers.cat_del.is_some())
                    .then(|| self.cat_del_overlay(cx)),
            )
            .children(
                (self.tab == Tab::Triggers && self.triggers.cat_pick.is_some())
                    .then(|| self.cat_pick_overlay(cx)),
            )
            // 「重命名会话」（居中对话框）：压在菜单之上、撕原件之下
            .children(self.rename_overlay(window, cx))
            // 「撕原件」确认（盖在菜单之上）
            .children(self.purge_overlay(window, cx))
            // 「新建类别」弹层
            .children(self.new_cat_overlay(cx))
            .children(self.copy_overlay(cx))
            .children(self.cat_dialog_overlay(cx))
            .children(self.import_overlay(cx))
            .children(self.preset_rename_overlay(cx))
            // Template 页：改类别 / 归档·彻底删的确认（最上面两层）
            .children(self.cat_edit_overlay(cx))
            .children(self.preset_confirm_overlay(cx))
            // 编辑器：文本字段输入 / 发布
            .children(self.palette_overlay(cx))
            .children(self.picker_overlay(cx))
            .children(self.text_edit_overlay(cx))
            .children(self.publish_overlay(cx))
            // 路线图弹窗（Obsidian Graph View 风格）：遮罩 + 弹窗本体，按窗口几何
            // 定位 —— 必须挂在整窗这一层（跟配置面板同一个理由）。
            .child(self.graph_layer(window, cx))
            // 轻提示：最后一层，永远看得见。
            .children(self.render_notice());

        // Linux：内容区上面压一条自绘标题栏（GNOME 不给 SSD，见 `chrome.rs`）。
        // 其它平台仍然是系统标题栏，这里原样返回。
        #[cfg(target_os = "linux")]
        let body = div()
            .flex()
            .flex_col()
            .size_full()
            .child(crate::chrome::title_bar(window, self.demo_mode()))
            .child(div().flex_1().min_h(t().d(0.)).child(body));

        body
    }
}

/// 聊天里画成「居中人话」的条目：context 边界（reset / compaction）与系统提示。
///
/// **唯一的摘要口径是 `history::entry_preview`** —— 这几种 kind 全走它，
/// 不各自拼字符串（reset 以前落 `_` 兜底，空正文就只剩一行空白）。
/// 不是这几种就返回 `None`，交给普通气泡 / 工具卡。
fn boundary_notice(kind: &str, text: &str) -> Option<String> {
    matches!(kind, "pi.compaction" | "pi.system" | "pi.reset")
        .then(|| crate::history::entry_preview(kind, text))
}

/// 空正文的气泡不画 —— 引擎对「有 entry 没内容」会给空串/null，
/// 画出来就是一个白方块（坑.md 第 7 条）。
/// `nav_spy` 和 `render_chat` 共用这一条，保证「滚动容器里的第几个孩子」算得对。
fn entry_visible(e: &Entry) -> bool {
    // Desk-A10（#89）：空正文不画（坑.md 7），内部文档 / 任务 record 也不画。
    crate::history::chat_visible(e)
}

/// 目标 entry 在滚动容器里不可见时，向后（索引增大 = 同一轮更晚的条目）找最近
/// 一个可见 entry。
///
/// 为什么是向后：目录的一轮起点可能是「（空消息）」用户 entry（空正文不画，
/// 坑.md 7）或内部 record；用户点这一轮想看的是**接下来的回答**，往前跳会跳到
/// 上一轮去（坑.md 41）。找不到就放弃 —— 宁可不动，不要跳错。
fn nearest_visible(entries: &[Entry], entry_index: usize) -> Option<usize> {
    entries
        .iter()
        .enumerate()
        .skip(entry_index)
        .find(|(_, entry)| entry_visible(entry))
        .map(|(index, _)| index)
}

/// 第 `entry_index` 条历史在滚动容器里是第几个孩子。
///
/// 空正文被跳过，主视图前面有「更早」+ 说明两行。
/// 纯函数（只吃 entries 和几个开关）—— 「目录点一下跳歪」这条最容易错，
/// 所以拿数字直接钉住单测，不靠肉眼对齐。
fn nav_child_index(
    entries: &[Entry],
    entry_index: usize,
    from: usize,
    loading: bool,
) -> Option<usize> {
    if entry_index < from || entry_index >= entries.len() || !entry_visible(&entries[entry_index]) {
        return None;
    }
    let mut n = 0;
    if from > 0 && !loading && !entries.is_empty() {
        n += 2; // 「更早」条 + 说明
    }
    if loading || entries.is_empty() {
        n += 1; // 状态行
    }
    for e in &entries[from..entry_index] {
        if entry_visible(e) {
            n += 1;
        }
    }
    Some(n)
}

/// [`nav_child_index`] 的反函数：滚动容器里第 `child` 个孩子是哪一条 entry。
///
/// Desk#100 的滚动锚要它：GPUI 只告诉「视口顶上是第几个孩子」
/// （`ScrollHandle::logical_scroll_top`），前插之后得知道那孩子原来是哪条消息。
/// 两处必须是同一张表（装饰行 + 空气泡跳过），所以并排放、一起测。
fn entry_at_child(entries: &[Entry], child: usize, from: usize, loading: bool) -> Option<usize> {
    let head = if from > 0 && !loading && !entries.is_empty() {
        2 // 「更早」条 + 说明
    } else if loading || entries.is_empty() {
        1 // 状态行
    } else {
        0
    };
    if child < head {
        // 顶上那行是装饰（「更早 N 条」/ 「拉历史中…」），不是一条 entry。
        return None;
    }
    let mut n = head;
    for (i, entry) in entries.iter().enumerate().skip(from) {
        if !entry_visible(entry) {
            continue;
        }
        if n == child {
            return Some(i);
        }
        n += 1;
    }
    None
}

// 排序写错一次能烦一星期，所以拿数字直接钉住。
#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::{
        Bar, ForkPoint, ListIndex, NAV_COLUMN_MIN_W, NoticeKind, NoticeState, Recent, VerifyHook,
        active_sessions, apply_default_receipt, boundary_notice, brief_of, bumped_sessions,
        busy_is_fresh, busy_now, delivery_opens,
        entry_at_child, error_notice, nav_child_index, nav_column_shown, nav_expand_shown,
        nearest_visible, next_selection_after_archive, order_ids, short_cwd, short_model,
        sort_sessions, when_text,
    };
    use nous_engine::EngineError;
    use nous_engine::types::{ArchiveTombstone, Entry, Session, Unread, UnreadState};
    use serde_json::json;
    use std::collections::HashMap;

    /// 五个 `NOUS_DESKTOP_OPEN=triggers-*` 值 → 五个钩子；别的值（含不设）→ `None`。
    /// 收敛成枚举后这一处解析就是唯一的分发入口（以前是五个 `==` 各写一遍）。
    #[test]
    fn verify_hooks_parse_from_the_open_variable() {
        assert_eq!(VerifyHook::of_open("triggers-history"), VerifyHook::Detail);
        assert_eq!(VerifyHook::of_open("triggers-validate"), VerifyHook::Code);
        assert_eq!(VerifyHook::of_open("triggers-fires"), VerifyHook::Fires);
        assert_eq!(VerifyHook::of_open("triggers-test"), VerifyHook::Test);
        assert_eq!(VerifyHook::of_open("triggers-refs"), VerifyHook::Refs);
        assert_eq!(VerifyHook::of_open(""), VerifyHook::None);
        assert_eq!(VerifyHook::of_open("triggers-"), VerifyHook::None);
        assert_eq!(VerifyHook::of_open("menu"), VerifyHook::None);
    }

    /// 负向哨兵：删掉 apply_default_receipt 里的赋值就红。
    #[test]
    fn default_receipt_is_copied_into_local_models() {
        use nous_engine::types::ModelRef;
        let mut models: nous_engine::types::Models = serde_json::from_value(serde_json::json!({
            "default": {"provider":"p","modelId":"one"},
            "items": [{"provider":"p","modelId":"one","name":"一","thinkingLevels":[]},
                      {"provider":"p","modelId":"two","name":"二","thinkingLevels":[]}],
        })).unwrap();
        assert_eq!(models.default_key().as_deref(), Some("p/one"));
        apply_default_receipt(&mut models, ModelRef {
            provider: "p".into(), model_id: "two".into(), extra: Default::default(),
        });
        assert_eq!(models.default_key().as_deref(), Some("p/two"));
    }

    /// 目录列折叠（demo `demo/nav-collapse` 方案 1）的两道闸。
    ///
    /// 守住三件事：
    /// - 手动折叠**优先**：宽窗下 folded 就是一定不画（用户说了不想看）；
    /// - 窄窗那道闸不能被折叠绕过（`nav_column_shown(959, false)` 也得是 false）；
    /// - 「再打开」只在**放得下**的时候出现 —— 窄窗里冒出颗点了没用的按钮 = 骗人点。
    #[test]
    fn nav_column_fold_gates() {
        let wide = 1280.;
        let narrow = NAV_COLUMN_MIN_W - 1.;

        assert!(nav_column_shown(wide, false), "宽窗默认要画目录列");
        assert!(!nav_column_shown(wide, true), "手动折叠优先：宽窗也不画");
        assert!(!nav_column_shown(narrow, false), "窄窗让位：960 以下不画");
        assert!(!nav_column_shown(narrow, true), "两个闸串联，折叠不会把窄窗打开");
        assert!(nav_column_shown(NAV_COLUMN_MIN_W, false), "960 整是放得下的下界");

        assert!(!nav_expand_shown(wide, false), "展开着的时候不要再给一颗「展开」");
        assert!(nav_expand_shown(wide, true), "收起后宽窗给一颗再打开");
        assert!(
            !nav_expand_shown(narrow, true),
            "窄窗里这一列本来放不下，别给一颗点了撞闸的按钮"
        );
        assert!(!nav_expand_shown(narrow, false));

        // 任何宽度下两者不能同时为真：一列要么在、要么给一颗「展开」。
        for w in [0., narrow, NAV_COLUMN_MIN_W, wide] {
            assert!(
                !(nav_column_shown(w, true) && nav_expand_shown(w, true)),
                "w={w}: 收起了却还画着列"
            );
        }
    }

    /// Desk#17：selection 轮询/同步的**语义**（不是计时器实现）。
    /// - 聚焦且没在编辑/发送才轮询；失焦停；
    /// - 远端值与本地不同、且本地没在编辑/发送时才抢焦点；
    /// - 本地切会话才 POST（标志位由调用方给）。
    #[test]
    fn selection_sync_decisions() {
        use super::{selection_poll_allowed, should_adopt_remote_selection};
        assert!(selection_poll_allowed(true, false, false, true));
        assert!(!selection_poll_allowed(false, false, false, true), "失焦停轮询");
        assert!(!selection_poll_allowed(true, true, false, true), "发送中不轮询");
        assert!(!selection_poll_allowed(true, false, true, true), "编辑中不轮询");
        assert!(!selection_poll_allowed(true, false, false, false), "没连引擎不轮询");

        // 远端换成别的会话：空闲时跟随；编辑/发送时不抢；同值不动作。
        assert!(should_adopt_remote_selection(Some(1), Some(2), false, false));
        assert!(!should_adopt_remote_selection(Some(1), Some(2), false, true));
        assert!(!should_adopt_remote_selection(Some(1), Some(2), true, false));
        assert!(!should_adopt_remote_selection(Some(1), Some(1), false, false));
        assert!(!should_adopt_remote_selection(Some(1), None, false, false), "远端清空不抢焦点");
    }

    /// #17 判据 2 的**计数型**哨兵：失焦那一轮不许产生 `GET /v1/selection`。
    /// 不启真定时器：把一轮轮询要打的端点做成结构，数一数 selection 是不是 0 次。
    #[test]
    fn unfocused_poll_sends_no_selection_request() {
        use super::poll_targets;
        fn selection_request_count(targets: &super::PollTargets) -> usize {
            [("GET /v1/sessions", targets.sessions),
             ("GET /v1/unread", targets.unread),
             ("GET /v1/selection", targets.selection)]
                .into_iter()
                .filter(|(_, on)| *on)
                .count()
        }

        let focused = poll_targets(true, false, false, true);
        assert!(focused.sessions && focused.unread && focused.selection);
        assert_eq!(selection_request_count(&focused), 3);

        let blurred = poll_targets(false, false, false, true);
        assert!(!blurred.selection, "失焦还去拉 selection = 每 3 秒白打一次 GET /v1/selection");
        assert!(!blurred.sessions && !blurred.unread, "当前实现失焦整轮跳过");
        assert_eq!(selection_request_count(&blurred), 0, "失焦轮一条请求都不发");

        let no_engine = poll_targets(true, false, false, false);
        assert!(!no_engine.selection && !no_engine.sessions && !no_engine.unread);

        // 会话列表**不再**跟着「编辑中 / 发送中」停：引擎的 `busy` 是判忙闲的一手证据，
        // 偏偏在用投递面板的那一刻最容易是旧的（2026-12-07）。
        let editing = poll_targets(true, false, true, true);
        assert!(editing.sessions, "编辑中也要拉会话列表（引擎 busy 要新鲜）");
        assert!(!editing.selection, "编辑中仍然不抢焦点（不 adopt 远端 selection）");
        let streaming = poll_targets(true, true, false, true);
        assert!(streaming.sessions, "发送中也要拉会话列表");
        assert!(!streaming.selection, "发送中不抢焦点");

        // 调用点绑定：`start_poll` 必须拿这个结构决定是否发请求，不能只是摆设。
        let src = include_str!("app.rs");
        let poll = src.split("fn start_poll(").nth(1).expect("start_poll 在")
            .split("\n    /// ").next().expect("函数体闭合");
        assert!(poll.contains("let targets = this"), "start_poll 没消费 poll_targets");
        assert!(
            poll.contains("if targets.selection { Some(engine.selection().await) }"),
            "selection 请求没受 poll_targets 控制"
        );
    }

    /// 造一张未读表：`&[(会话 id, 未读数)]`。
    fn unread(pairs: &[(i64, u64)]) -> Unread {
        Unread(
            pairs
                .iter()
                .map(|(id, n)| {
                    (
                        id.to_string(),
                        UnreadState {
                            unread: *n,
                            read_at: None,
                            extra: HashMap::new(),
                        },
                    )
                })
                .collect(),
        )
    }

    #[test]
    fn 后台心跳_未读变多才算跑完() {
        // 0 → 2：跑完了。
        assert_eq!(bumped_sessions(&unread(&[(7, 0)]), &unread(&[(7, 2)]), None), 1);
        // 没变：只是又拉了一次表。
        assert_eq!(bumped_sessions(&unread(&[(7, 2)]), &unread(&[(7, 2)]), None), 0);
        // 少了（在别的窗口标了已读）：不是跑完。
        assert_eq!(bumped_sessions(&unread(&[(7, 2)]), &unread(&[(7, 1)]), None), 0);
    }

    #[test]
    fn 后台心跳_一次多了两个会话是两件事() {
        let prev = unread(&[(7, 0), (9, 3), (11, 1)]);
        let next = unread(&[(7, 1), (9, 3), (11, 2)]);
        assert_eq!(bumped_sessions(&prev, &next, None), 2);
    }

    #[test]
    fn 后台心跳_正在看的那条不算_别响两声() {
        // 会话 7 既在流、未读也涨了：这一声归 SSE 那条路（`drained.done`）。
        let prev = unread(&[(7, 0), (9, 0)]);
        let next = unread(&[(7, 1), (9, 1)]);
        assert_eq!(bumped_sessions(&prev, &next, Some(7)), 1);
        assert_eq!(bumped_sessions(&prev, &next, Some(9)), 1);
        assert_eq!(bumped_sessions(&prev, &next, Some(-1)), 2);
    }

    #[test]
    fn 后台心跳_新出现的会话当成从零涨上来() {
        // 老表里没这个键（新建的会话），按 0 算 —— 不然启动后新建会话跑完永远不响。
        assert_eq!(bumped_sessions(&unread(&[]), &unread(&[(21, 1)]), None), 1);
    }

    fn e(id: i64, kind: &str, text: Option<&str>) -> Entry {
        Entry {
            id: json!(id),
            kind: kind.into(),
            text: text.map(str::to_string),
            parent: None,
            extra: HashMap::new(),
        }
    }

    /// `Bar` 的下标就是这个面板在 `bars` 数组里的位置 —— 少一个、重一个，
    /// 表现是「另一个面板的滚动条不动了」，而不会有任何编译错误。
    #[test]
    fn 每块面板的下标都在数组范围内且互不重复() {
        let mut seen = vec![false; Bar::COUNT];
        for bar in Bar::ALL {
            let i = bar.idx();
            assert!(i < Bar::COUNT, "{bar:?} 的下标 {i} 越界了");
            assert!(!seen[i], "{bar:?} 和另一块面板撞了同一个下标 {i}");
            seen[i] = true;
        }
        assert!(seen.iter().all(|hit| *hit), "有下标没人认领：{:?}", seen);
    }

    /// 顶栏那行「带什么」：空的段不出现，别留一串悬空的 `·`。
    #[test]
    fn 会话顶栏摘要只写有内容的段() {
        let base = Session {
            id: 1,
            name: "x".into(),
            parent: None,
            owner: None,
            model: None,
            thinking_level: None,
            thinking_levels: vec![],
            skills: vec![],
            template: None,
            read_only: false,
            cwd: None,
            machine: None,
            busy: None,
            updated_at: None,
            last: None,
            archived: None,
            pinned: false,
            extra: HashMap::new(),
        };
        assert_eq!(brief_of(&base), "", "什么都没有就是空串，不是四个点");

        let full = Session {
            model: Some("volc-ark/deepseek-v4-flash-260425".into()),
            template: Some("smart-ass".into()),
            skills: vec!["a".into(), "b".into()],
            read_only: true,
            ..base.clone()
        };
        // 模型摘掉 provider 前缀和日期尾巴，这是 `short_model` 的活儿。
        assert_eq!(brief_of(&full), "deepseek-v4-flash · smart-ass · 2 技能 · 只读");

        // `0 技能` 是噪声：没有就是没有。
        let no_skill = Session {
            skills: vec![],
            ..full.clone()
        };
        assert_eq!(brief_of(&no_skill), "deepseek-v4-flash · smart-ass · 只读");
    }

    /// 滚动条默认不在场：不然一启动每块面板都挂着一根线。
    #[test]
    fn 滚动条默认不在场() {
        let bar = super::scrollbar::BarState::default();
        assert!(!bar.shown && !bar.hover);
    }

    /// 目录点一行，跳的必须是那一行 —— 空正文气泡被跳过 + 前面几行装饰，
    /// 拿 entry 下标直接当孩子下标会跳歪。
    #[test]
    fn 目录跳转的孩子下标要跳过空气泡和装饰行() {
        let es = vec![
            e(1, "pi.user", Some("第一句")),
            e(2, "pi.assistant", None), // 空正文：不画
            e(3, "pi.user", Some("第二句")),
            e(4, "pi.assistant", Some("回答")),
            e(5, "pi.user", Some("第三句")),
        ];
        // from=0 且没有装饰行：第 0 条就是第 0 个孩子，空气泡跳过。
        assert_eq!(nav_child_index(&es, 0, 0, false), Some(0));
        assert_eq!(nav_child_index(&es, 1, 0, false), None, "空气泡没画出来");
        assert_eq!(nav_child_index(&es, 2, 0, false), Some(1));
        assert_eq!(nav_child_index(&es, 4, 0, false), Some(3));
        // 主视图 from=3：前面「更早」+ 说明两行，从 3 开始数。
        assert_eq!(nav_child_index(&es, 4, 3, false), Some(3));
        assert_eq!(nav_child_index(&es, 2, 3, false), None, "不在主视图里");
        // 拉历史中：只有一行状态，没有「更早」。
        assert_eq!(nav_child_index(&es, 4, 0, true), Some(4));
        assert_eq!(nav_child_index(&es, 2, 3, false), None, "不在主视图里");
    }

    /// 目录点一轮旧账：**只有主视图一个落点**（原来的全量历史抽屉已删）。
    ///
    /// 那一轮比窗口起点更早时，窗口先往上扩到它（`main_from` = 那一轮的起点），
    /// 于是 `nav_child_of` 立刻算得出孩子下标 —— 「点一下没反应」这条回归就死在这里。
    /// 窗口一旦扩了不收：`nav_collapse` 才还原成最近 `KEEP` 条。
    #[test]
    fn 点目录里的旧轮_窗口向上扩到它_不再开第二块正文() {
        use crate::session_nav::{KEEP, main_from};

        let es: Vec<Entry> = (1..=40)
            .map(|i| e(i, "pi.assistant", Some("…")))
            .collect();
        // 第 3 条（下标 2）那条旧账：比最近 KEEP 条更早。
        assert!(2 < main_from(es.len()), "夹具要落在窗口外面");
        let mut nav = crate::nav_ui::SessionNav::new();
        let from = nav.from_of(es.len());
        assert_eq!(from, main_from(es.len()));
        // 窗口没扩之前：它不在主视图里，算不出孩子下标（这就是「点了没反应」）。
        assert_eq!(nav_child_index(&es, 2, from, false), None);
        // 点它 = 窗口往上扩到这一轮。
        nav.main_from = Some(2);
        let from = nav.from_of(es.len());
        assert_eq!(from, 2, "窗口起点就是那一轮");
        // 顶上还是「更早 2 条」+ 说明两行（窗口没到 0），这一轮排在它们后面。
        assert_eq!(nav_child_index(&es, 2, from, false), Some(2));
        // 「收起」还原成最近 KEEP 条。
        nav.main_from = None;
        assert_eq!(nav.from_of(es.len()), main_from(es.len()));
        assert_eq!(nav.from_of(es.len()), es.len() - KEEP);
    }

    /// Desk#100：滚动锚的换算必须跟跳转用**同一张表** ——
    /// `nav_child_index` 正向、`entry_at_child` 反着来，两边得对得上，
    /// 顶上那几行装饰（「更早 N 条」/ 状态行）不算 entry。
    #[test]
    fn 孩子下标和_entry_下标互为反函数() {
        let es = vec![
            e(1, "pi.user", Some("第一句")),
            e(2, "pi.assistant", None), // 空正文：不画
            e(3, "pi.user", Some("第二句")),
            e(4, "pi.assistant", Some("回答")),
            e(5, "pi.user", Some("第三句")),
        ];
        for from in [0usize, 3] {
            for loading in [false, true] {
                for i in 0..es.len() {
                    let Some(child) = nav_child_index(&es, i, from, loading) else {
                        continue;
                    };
                    assert_eq!(
                        entry_at_child(&es, child, from, loading),
                        Some(i),
                        "from={from} loading={loading} entry={i} child={child}"
                    );
                }
            }
        }
        // 主视图 from=3：顶上两行是「更早」+ 说明，不是 entry。
        assert_eq!(entry_at_child(&es, 0, 3, false), None);
        assert_eq!(entry_at_child(&es, 1, 3, false), None);
        assert_eq!(entry_at_child(&es, 2, 3, false), Some(3));
        // 拉历史中：只有一行状态。
        assert_eq!(entry_at_child(&es, 0, 0, true), None);
        assert_eq!(entry_at_child(&es, 1, 0, true), Some(0));
        // 越界不 panic。
        assert_eq!(entry_at_child(&es, 99, 0, false), None);
    }

    /// Desk#100 修订：前插 100 条旧账之后，锚定那行在滚动容器里的孩子下标**必须变**。
    ///
    /// 旧实现（`shift_main_from` 把 `main_from` 跟着前插往后挪）孩子下标永远不变，
    /// `arm_anchor` 每次都提前 return —— 滚动锚 / `flush_anchor` 是死代码。
    /// 现在窗口向上扩到 0：锚那行前面多了「原来在窗口上面、已加载」的那些 entry
    /// 和刚前插的一整页，孩子下标自然往后挪，钉回原位才有意义。
    #[test]
    fn 前插之后锚行孩子下标往后挪_不再提前_返回() {
        let all: Vec<Entry> = (1..=200)
            .map(|i| e(i, "pi.assistant", Some("…")))
            .collect();
        // 手上只有最近 100 条（ids 101..=200）。
        let mut entries: Vec<Entry> = all[100..].to_vec();
        let from = crate::session_nav::main_from(entries.len());
        assert_eq!(from, 88, "KEEP=12");
        let anchor_index = 90;
        let old = nav_child_index(&entries, anchor_index, from, false).expect("锚行可见");
        assert_eq!(old, 4, "「更早」+ 说明两行 + 88..90 的两条");
        assert_eq!(entry_at_child(&entries, old, from, false), Some(anchor_index));

        // 前插 100 条更旧的（`history::merge` 的 prepend 语义：更早、排在前面）。
        crate::history::merge(&mut entries, &all[..100]);
        assert_eq!(entries.len(), 200);
        let window = crate::paging::main_from_after_prepend(Some(from), 100);
        assert_eq!(window, Some(0), "拉到的旧页真的进主视图");
        let new_from = window.unwrap_or(from);
        let new_index = anchor_index + 100;
        assert_eq!(entries[new_index].id, json!(191), "还是原来那条 entry");

        let new = nav_child_index(&entries, new_index, new_from, false).expect("还在窗口里");
        // 补偿是诚实的：装饰那两行没了（-2），前面多了旧的 88 条 + 前插的 100 条。
        assert_eq!(new, old - 2 + 88 + 100, "孩子下标往后挪了");
        assert!(
            crate::paging::rearmed_child(old, Some(new)).is_some(),
            "`arm_anchor` 不许在孩子下标没变时提前 return"
        );
        // 钉回去的落点还是同一条 entry —— 「眼睛看到的画面不动」的判据。
        assert_eq!(entry_at_child(&entries, new, new_from, false), Some(new_index));
    }

    /// 时间列的三档：今天给钟点、昨天给「昨天」、今年更早给月日。
    /// 都拿「现在」往前推，不写死日期 —— 写死的话过一天就红。
    #[test]
    fn when_text_三档() {
        let now = chrono::Local::now();
        let today = now.timestamp_millis();
        let hhmm = when_text(Some(today)).unwrap();
        assert_eq!(hhmm.len(), 5, "今天的格式是 HH:MM，拿到 {hhmm:?}");

        let y = (now - chrono::Duration::days(1)).timestamp_millis();
        assert_eq!(when_text(Some(y)).unwrap(), "昨天");

        let five = (now - chrono::Duration::days(5)).timestamp_millis();
        assert_eq!(when_text(Some(five)).unwrap(), "5 天前");
    }

    /// `updatedAt == null` 必须给 `None`：引擎没记过就是没记过，
    /// 这格空着才对，不许拿别的时间填。
    #[test]
    fn when_text_没时间就是空() {
        assert!(when_text(None).is_none());
    }

    #[test]
    fn 工具输出剥掉_harness_壳() {
        use crate::md::strip_harness;
        assert_eq!(
            strip_harness(
                "<harness>
[error] boom
</harness>"
            ),
            "[error] boom"
        );
        assert_eq!(
            strip_harness(
                "j1900
/root"
            ),
            "j1900
/root"
        );
        // 只有一边的壳也剥（引擎写半截的时候别把它当正文）
        assert_eq!(strip_harness("<harness>ok"), "ok");
    }

    #[test]
    fn 体积给人看() {
        use super::size_text;
        assert_eq!(size_text(12), "12 B");
        assert_eq!(size_text(2048), "2.0 KB");
    }

    #[test]
    fn 单换行补成硬换行() {
        use crate::md::hard_breaks;
        assert_eq!(
            hard_breaks(
                "一
二"
            ),
            "一  
二"
        );
        assert_eq!(
            hard_breaks(
                "一

二"
            ),
            "一  

二"
        );
        // 代码块里的换行一个都不能碰（会改成代码内容）
        assert_eq!(
            hard_breaks(
                "```
a
b
```"
            ),
            "```
a
b
```"
        );
        // 空行不补（补了就是三个空格挂在那）
        assert_eq!(hard_breaks(""), "");
    }

    #[test]
    fn 置顶的排前面_且按置顶顺序() {
        // 原顺序 3,2,1；置顶顺序 1,3（新置顶的在最前）
        assert_eq!(order_ids(&[3, 2, 1], &[1, 3]), vec![1, 3, 2]);
    }

    /// 键盘导航的「下一行」：到头停住、不在名单里时从两头进。
    #[test]
    fn 键盘上下走到头就停() {
        let mut index = ListIndex::default();
        for (i, id) in [10, 20, 30].into_iter().enumerate() {
            index.push(id, i + 1); // 故意跟下标错开一位，模拟搜索模式的分组标题
        }
        assert_eq!(index.step(None, 1), Some((10, 1)), "空列表位进 = 第一条");
        assert_eq!(index.step(None, -1), Some((30, 3)), "往上进 = 最后一条");
        assert_eq!(index.step(Some(10), 1), Some((20, 2)));
        assert_eq!(index.step(Some(30), 1), Some((30, 3)), "到底停住，不绕回第一条");
        assert_eq!(index.step(Some(10), -1), Some((10, 1)), "到顶停住");
        assert_eq!(index.step(Some(99), 1), Some((10, 1)), "选中的被过滤掉了 → 从头开始");
        assert_eq!(index.step(Some(20), -1), Some((10, 1)));
    }

    #[test]
    fn 空列表怎么按都选不中东西() {
        let index = ListIndex::default();
        assert_eq!(index.step(None, 1), None);
        assert_eq!(index.step(Some(10), -1), None);
    }

    #[test]
    fn 置顶里已经不存在的会话被忽略() {
        assert_eq!(order_ids(&[5, 4], &[99, 4]), vec![4, 5]);
    }

    /// 2026-11-16 的 bug 回归：`last.id`（几百）和空会话的会话 id（1500+）混在一起比大小，
    /// 结果 15 条真聊过的会话全部掉到 111 名以后，上面 110 行是空壳。
    /// 现在分成两层 —— 空壳的 id 再大也排不到聊过的前面。
    #[test]
    fn 聊过的永远在空壳前面() {
        let mut list = vec![s(1539, None), s(2, Some(411)), s(1533, None), s(25, Some(300))];
        sort_sessions(&mut list, &Recent::default());
        let ids: Vec<i64> = list.iter().map(|s| s.id).collect();
        assert_eq!(ids, vec![2, 25, 1539, 1533], "聊过的按 last.id 倒序在前，空壳按 id 倒序在后");
    }

    /// 空壳之间：连引擎也不给时间，只能看本机点开过没有 —— 点过的那批在上，按时间倒序。
    #[test]
    fn 空壳按本机最近打开排_没点过的按_id() {
        let mut recent = Recent::default();
        recent.remember(100, 1_700_000_500);
        recent.remember(900, 1_700_000_900);
        let mut list = vec![s(1500, None), s(100, None), s(900, None), s(700, None)];
        sort_sessions(&mut list, &recent);
        let ids: Vec<i64> = list.iter().map(|s| s.id).collect();
        assert_eq!(ids, vec![900, 100, 1500, 700], "点过的按时间倒序，剩下的按 id 倒序");
    }

    /// 引擎自己给了 `updatedAt` 时以它为准 —— 本机记录只是引擎没话说时的兜底，
    /// 两边不一致不能拿本地的把引擎的按下去（否则「忘了清理 recent.json」就会盖掉真相）。
    #[test]
    fn 引擎给了时间就优先于本机记录() {
        let mut recent = Recent::default();
        recent.remember(20, 1_700_000_900);
        let engine_old = Session {
            updated_at: Some(1_700_000_100_000),
            ..s(10, None)
        };
        let mut list = vec![s(20, None), engine_old];
        sort_sessions(&mut list, &recent);
        assert_eq!(list[0].id, 10, "引擎时间（早）与本地时间（晚）不可直接比数值 —— 引擎那条先");
    }

    /// 本机记录只记「打开」这件事，不该把聊过的会话也抬到引擎上面（那会盖掉「最后说话」的排序）。
    #[test]
    fn 本机记录不会改变聊过那堆的内部顺序() {
        let mut recent = Recent::default();
        recent.remember(2, 1_700_000_900);
        let mut list = vec![s(2, Some(411)), s(25, Some(700))];
        sort_sessions(&mut list, &recent);
        let ids: Vec<i64> = list.iter().map(|s| s.id).collect();
        assert_eq!(ids, vec![25, 2], "最后说话的在上，不看本机打开时间");
    }

    #[test]
    fn 没有置顶就保持原顺序() {
        assert_eq!(order_ids(&[3, 2, 1], &[]), vec![3, 2, 1]);
    }
    #[test]
    fn 重复置顶不会重复出现() {
        assert_eq!(order_ids(&[1, 2], &[2, 2]), vec![2, 1]);
    }

    /// 元信息那行里的模型名：provider 前缀和日期后缀都要摘掉，`undefined` 当没有。
    ///
    /// 这几个值是引擎真给过的（`volc-ark/deepseek-v4-flash-260425` / `undefined/undefined`），
    /// 写死在测试里是为了哪天引擎改了命名能立刻红。
    #[test]
    fn 模型名前缀和日期后缀都摘掉() {
        assert_eq!(
            short_model(Some("volc-ark/deepseek-v4-flash-260425")).as_deref(),
            Some("deepseek-v4-flash")
        );
        assert_eq!(
            short_model(Some("Qoder/Qoder/DeepSeek-Flash")).as_deref(),
            Some("DeepSeek-Flash")
        );
        // 尾部不是 6 位数字就别当日期，名字里自带的 `-flash` 不能给削了
        assert_eq!(
            short_model(Some("ark/glm-5.3-flash")).as_deref(),
            Some("glm-5.3-flash")
        );
        assert_eq!(short_model(Some("undefined/undefined")), None);
        assert_eq!(short_model(Some("")), None);
        assert_eq!(short_model(None), None);
    }

    /// `cwd` 只留末两段：149 条里绝大多数是同一个目录，全写会把整行吃满。
    #[test]
    fn 工作目录只留末两段() {
        assert_eq!(
            short_cwd(Some("/opt/Nous/content/new1/map/qrd3wh")).as_deref(),
            Some("…/map/qrd3wh")
        );
        assert_eq!(short_cwd(Some("/root")).as_deref(), Some("/root"));
        assert_eq!(short_cwd(Some("a/b")).as_deref(), Some("a/b"));
        assert_eq!(short_cwd(Some("   ")), None);
        assert_eq!(short_cwd(None), None);
    }

    // ── 票 #6：归档接线（只测纯函数缝）──────────────────────────────

    /// 一条会话的最小形状。`last` 决定它在列表里的活跃度，跟引擎的真 JSON 同形。
    fn s(id: i64, last: Option<i64>) -> Session {
        serde_json::from_value(json!({
            "id": id,
            "name": format!("对话 {id}"),
            "parent": null,
            "owner": null,
            "model": null,
            "thinkingLevel": null,
            "thinkingLevels": [],
            "skills": [],
            "template": null,
            "readOnly": false,
            "cwd": null,
            "machine": null,
            "busy": null,
            "updatedAt": null,
            "last": last.map(|l| json!({"id": l, "kind": "pi.user", "text": "嗯"})),
        }))
        .expect("会话 JSON 要能解析")
    }

    /// 归档掉的正是当前打开的那条：退到**列表顺序**里的下一条
    /// （= 最近一条能说话的），不是 id 最大 / 最小的那条。
    #[test]
    fn 归档当前会话后退到列表里的下一条() {
        let list = vec![s(3, Some(30)), s(2, Some(20)), s(1, Some(10))];
        assert_eq!(next_selection_after_archive(&list, 3), Some(2));
        assert_eq!(
            next_selection_after_archive(&list, 1),
            Some(3),
            "退让看列表顺序，不是 id 大小"
        );
    }

    /// 一条都不剩：返回 `None`，调用方据此回空态（清 entries + 停 SSE），别留空壳。
    #[test]
    fn 归档最后一条会话后没有可退的() {
        assert_eq!(next_selection_after_archive(&[s(7, None)], 7), None);
        assert_eq!(next_selection_after_archive(&[], 7), None);
    }

    /// 2026-12-07 的 bug 回归：引擎按 #67 口径把已归档会话连同 `archived` 墓碑一起
    /// 放进 `GET /v1/sessions`（`wire.md`：显示/隐藏是客户端的事）。侧栏必须自己滤掉，
    /// 否则归档成功那一行还挂着 —— 看起来就是「点了没反应」。
    #[test]
    fn 归档过的会话不进侧栏() {
        let tombstone = |purged| ArchiveTombstone {
            r#gen: "20261207".to_string(),
            purged,
            ..Default::default()
        };
        let items = vec![
            s(3, Some(30)),
            Session {
                archived: Some(tombstone(false)),
                ..s(2, Some(20))
            },
            Session {
                archived: Some(tombstone(true)),
                ..s(1, Some(10))
            },
        ];
        let ids: Vec<i64> = active_sessions(items).iter().map(|s| s.id).collect();
        assert_eq!(ids, vec![3], "原件在 / 已撕掉都算归档，都不留在侧栏");
    }

    /// 墓碑是 `null`（没归档过，或捞回后抹掉）才该出现在侧栏；老引擎整个字段缺席也收成 `None`。
    #[test]
    fn 没有墓碑的会话照常留在侧栏() {
        let items = vec![s(2, Some(20)), s(1, None)];
        let ids: Vec<i64> = active_sessions(items).iter().map(|s| s.id).collect();
        assert_eq!(ids, vec![2, 1]);
        assert!(active_sessions(Vec::new()).is_empty());
    }

    /// 连弹两条提示时，第一条的定时器回来对不上号 —— 不许把第二条提前收掉。
    #[test]
    fn 旧定时器不会收掉后弹的提示() {
        let mut notice = NoticeState::default();
        let first = notice.show("已归档 · 可在归档库捞回", NoticeKind::Info);
        let second = notice.show("会话还有活分支：304、305", NoticeKind::Error);

        assert!(!notice.expire(first), "第一条的定时器不该收掉第二条");
        assert_eq!(
            notice.current().map(|(text, kind)| (text.as_str(), *kind)),
            Some(("会话还有活分支：304、305", NoticeKind::Error)),
            "第二条要原样在场"
        );

        assert!(notice.expire(second), "第二条自己的定时器才收得掉它");
        assert!(notice.current().is_none(), "收掉之后不留空壳");
    }

    /// 引擎 409 的 `{error}` 原文逐字进提示：不加前缀、不翻译、不截断
    /// （里面那些活分支名字是用户唯一能看到的线索）。
    #[test]
    fn 引擎错误原文逐字进提示() {
        let message = "会话 302 还有活分支：304「改路由」、305「补测试」";
        let err = EngineError::Engine {
            status: 409,
            message: message.to_string(),
            body: None,
        };

        assert_eq!(error_notice(&err), message);
    }

    /// 窄窗下钻：Esc / 「‹」一层一层退，到头就停着（不许一步收光，也不许越退越深）。
    #[test]
    fn narrow_column_pops_one_layer_at_a_time() {
        use super::{pop_narrow, NarrowCol};
        assert_eq!(pop_narrow(NarrowCol::Items), NarrowCol::Tree, "③ 退回 ②");
        assert_eq!(pop_narrow(NarrowCol::Tree), NarrowCol::List, "② 退回 ①");
        assert_eq!(pop_narrow(NarrowCol::List), NarrowCol::List, "① 到头就停");
    }

    /// Desk-A10（#99）判据 2：reset / compaction / system 都走 `entry_preview`
    /// 那条居中人话；reset **不再**落 `_` 通用兜底（正文照抄）。空正文的 reset
    /// 也有可读边界（坑.md「空正文跳过把 reset 边界一起吞掉」）。
    #[test]
    fn reset_边界走_entry_preview_兜底() {
        assert_eq!(
            boundary_notice("pi.reset", ""),
            Some("上下文已重置".into())
        );
        assert_eq!(
            boundary_notice("pi.reset", "handoff: 继续做 Phase 2"),
            Some("上下文已重置 · handoff: 继续做 Phase 2".into())
        );
        assert_eq!(
            boundary_notice("pi.compaction", "<summary>旧上下文摘要</summary>"),
            Some("上下文已压缩 · 旧上下文摘要".into())
        );
        assert_eq!(
            boundary_notice("pi.system", "你是助手"),
            Some("系统提示已更新".into())
        );
        // 普通正文不在这条路上：它画气泡，不是居中人话。
        assert_eq!(boundary_notice("pi.assistant", "普通回答"), None);
        assert_eq!(boundary_notice("pi.user", "问"), None);
    }

    /// Desk-A10（#99）判据 3：目标 entry 不可见（空消息 / 内部 record）时，
    /// 向后（索引增大 = 同一轮更晚）找最近一个可见 entry；找不到才放弃。
    /// `nav_child_index` 的语义不动，只给它一个「换到哪个 entry」的纯函数。
    #[test]
    fn 空消息轮次向后找最近可见_entry() {
        let es = vec![
            e(1, "pi.user", Some("问")),
            e(2, "pi.user", None),
            e(3, "pi.assistant", Some("答")),
        ];
        // 空正文的用户 entry（目录里显示「（空消息）」）本身不画，往后找到回答。
        assert_eq!(nearest_visible(&es, 1), Some(2));
        // 本来就可见：原样返回，不多跳。
        assert_eq!(nearest_visible(&es, 0), Some(0));
        // 最后一条也不可见（空回复）：没有更晚的可见 entry，放弃（不往前跳）。
        let tail = vec![e(1, "pi.user", Some("问")), e(2, "pi.assistant", None)];
        assert_eq!(nearest_visible(&tail, 1), None);
        // 换到的 entry 照样算孩子下标：from=0 时前面没有「更早」行，
        // 只有第 0 条可见 entry 排在它前面 → 孩子下标 1。
        assert_eq!(nav_child_index(&es, 2, 0, false), Some(1));
    }

    /// Desk-A10（#99）判据 1 的**接线层**：`nav_ui_tests` 用**手搓的** `NavRound`
    /// 钉住「`boundary` 有就画 chip」，但「compaction / reset 那条 entry 真的把
    /// `boundary` 写进了轮次」是 `build_nav` 的事 —— 两半分开测过，接起来没测过。
    /// 这里从历史 entries 一路走到目录第二行的 chip，钉住那条线。
    #[test]
    fn 边界从历史到目录_chip_compaction_与_reset_都画() {
        use crate::history::BoundaryKind;
        use crate::nav_ui::{Mark, row_chips};
        use crate::session_nav::build_nav;

        let es = vec![
            e(1, "pi.user", Some("旧问题")),
            e(2, "pi.assistant", Some("旧回答")),
            e(3, "pi.compaction", Some("<summary>旧的压掉了</summary>")),
            e(4, "pi.user", Some("压缩后的问题")),
            e(5, "pi.assistant", Some("压缩后的回答")),
            e(6, "pi.reset", Some("handoff: 接着做")),
            e(7, "pi.user", Some("reset 后的问题")),
            e(8, "pi.assistant", Some("reset 后的回答")),
        ];
        let days = build_nav(&es, &HashMap::new(), None, false, None);
        let rounds: Vec<_> = days.iter().flat_map(|day| day.rounds.iter()).collect();
        assert_eq!(rounds.len(), 3, "边界条目不占一轮：{rounds:?}");

        // 压缩后的第一问：chip 画的是 compaction 边界（不是 reset）。
        assert_eq!(rounds[1].boundary, Some(BoundaryKind::Compaction));
        assert_eq!(
            row_chips(rounds[1]),
            vec![Mark::Boundary("上下文已压缩")],
            "目录第二行要画出 compaction 边界 chip"
        );
        // reset 后的第一问：同一形态、文案不同。
        assert_eq!(rounds[2].boundary, Some(BoundaryKind::Reset));
        assert_eq!(
            row_chips(rounds[2]),
            vec![Mark::Boundary("新上下文")],
            "reset 与 compaction 同形不同字"
        );
    }

    /// Desk-A10（#99）判据 3 的**接线层**：`build_nav` 给空正文用户消息的轮次
    /// `entry_index` 指向那条**不画**的 entry；`nav_jump` 实际走的是
    /// `nearest_visible` + `nav_child_index` 这两步。分开测过（`build_nav` 的
    /// 「（空消息）」与 `nearest_visible` 的换行），这里把它们接起来 —— 目录里点
    /// 这一轮，落点是**下一段回答**的孩子下标，不是没反应。
    #[test]
    fn 空消息轮次从历史到跳转落点是下一段回答() {
        use crate::session_nav::build_nav;

        let es = vec![
            e(1, "pi.user", Some("第一问")),
            e(2, "pi.assistant", Some("第一答")),
            e(3, "pi.user", None),
            e(4, "pi.assistant", Some("第二答")),
        ];
        let days = build_nav(&es, &HashMap::new(), None, false, None);
        let rounds: Vec<_> = days.iter().flat_map(|day| day.rounds.iter()).collect();
        let empty = rounds.last().expect("空正文的用户消息也要占一轮");
        assert_eq!(empty.text, "（空消息）", "目录里不能凭空消失");
        assert_eq!(empty.entry_index, 2, "起点是那条不画的用户 entry");

        // `nav_jump`（主视图分支）的算法：先换到可见 entry，再算孩子下标。
        let target = nearest_visible(&es, empty.entry_index).expect("往后有回答可跳");
        assert_eq!(target, 3);
        // from=0：第 0 / 1 条可见 entry 排在它前面，空消息那条跳过 → 孩子下标 2。
        assert_eq!(nav_child_index(&es, target, 0, false), Some(2));
    }

    /// 判据 3 的另一半（票面「（空消息）/（续跑）」）：`continue` 起的轮次没有用户
    /// 消息，起点也可能是一条**空正文**的 assistant（中断 / 被过滤的回答）——
    /// 「（续跑）」轮照样要能往后落到第一段可见输出。
    #[test]
    fn 续跑轮起点不可见也能落到下一段输出() {
        use crate::session_nav::build_nav;

        let es = vec![
            e(1, "pi.assistant", None),
            e(2, "pi.assistant", Some("续跑后的输出")),
        ];
        let days = build_nav(&es, &HashMap::new(), None, false, None);
        let rounds: Vec<_> = days.iter().flat_map(|day| day.rounds.iter()).collect();
        assert_eq!(rounds.len(), 1, "续跑的 assistant 不按段切轮：{rounds:?}");
        assert!(rounds[0].synthetic);
        assert_eq!(rounds[0].text, "（续跑）");
        assert_eq!(rounds[0].entry_index, 0, "起点是第一条公开 entry（不可见）");

        let target = nearest_visible(&es, rounds[0].entry_index).expect("下一段输出可跳");
        assert_eq!(target, 1);
        // from=0：排在它前面的只有那条空正文 entry（不画）→ 孩子下标 0。
        assert_eq!(nav_child_index(&es, target, 0, false), Some(0));
    }

    /// Desk-A4（#83）：2026-12-07 真机 —— 引擎的 run 好好跑着，Desk 却因为
    /// 「两秒没有新帧」把 `streaming` 判了收场，Ctrl K 直接不成立。
    /// 判据：三条来路任一成立就算忙，缺一条就会出现「引擎在跑、Desk 说闲」。
    #[test]
    fn 忙_三路任一成立都算在跑() {
        assert!(busy_now(true, false, false), "自己在收流");
        assert!(busy_now(false, true, false), "快照 / 事件里有 run（含 afterRun）");
        assert!(
            busy_now(false, false, true),
            "引擎在 /v1/sessions 里标了 busy：不依赖我们自己的推断"
        );
        assert!(!busy_now(false, false, false), "三路都没有 = 真的闲");
    }

    /// 引擎的 `busy` 只能信 5 秒内的列表快照（3 秒一轮 + 一点网络余量）。
    #[test]
    fn 引擎的_busy_只在五秒内算数() {
        use std::time::Duration;
        assert!(!busy_is_fresh(None), "还没拉过列表 = 不能当忙");
        assert!(busy_is_fresh(Some(Duration::from_secs(3))));
        assert!(!busy_is_fresh(Some(Duration::from_secs(9))));
    }

    /// 面板该不该弹：忙（或上一句被拒）且手上有字；被拒那句正文在 `pending` 里，
    /// 输入框空着也得能开（不然「同锚重试」没入口）。
    #[test]
    fn 投递面板_忙且有字才弹() {
        assert!(delivery_opens(true, false, false), "忙 + 有字");
        assert!(!delivery_opens(true, false, true), "忙 + 空输入：不弹");
        assert!(!delivery_opens(false, false, false), "闲时回车直发");
        assert!(delivery_opens(false, true, true), "被拒那句：输入框空也得开");
    }

    /// 分叉面板默认名（名字可编辑，默认值只是初值）。
    #[test]
    fn fork_default_name() {
        assert_eq!(ForkPoint::default_name("test5", "bash"), "test5 · 从 bash 分叉");
        assert_eq!(ForkPoint::default_name("test5", "  "), "test5 · 分叉");
    }
}

/// 性能探针的假会话标记。实现放在这儿而不是 `perf.rs`：`perf` 不该知道 `Session`
/// 长什么样（它只负责「复制 + 计时」这一件事）。孤儿规则允许 —— trait 是本 crate 的。
impl crate::perf::FakeId for nous_engine::types::Session {
    fn set_fake(&mut self, i: usize) {
        // id 从 100 万起：跟真会话撞不上，误点也只会 404，改不到真数据。
        self.id = 1_000_000 + i as i64;
        self.name = format!("perf-{i:05}");
        // 假行一律当主线。克隆的那条万一是个分支，500 条全会带 `parent`，
        // 列表按主线过滤之后一行不剩 —— 量出来 0 行，看着像「探针没生效」。
        self.parent = None;
    }
}

