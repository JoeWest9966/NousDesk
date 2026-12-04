//! Desk-A4（#83）忙时投递面板 —— demo 2.0 **方案 07「Ctrl K 投递面板」**。
//!
//! 忙时回车弹这张 520px 的模态：四个去向各带键位、第二个 tab 是发件箱，
//! ↑↓ + ⏎ + `esc` 全程不碰鼠标。遮罩只盖聊天区（四栏还在），`esc` 回输入框且正文不丢。
//! 闲时回车仍然直接发 —— 面板只在「这句话该去哪儿」真的有歧义时出现。
//!
//! ```text
//! ┌ 这条话去哪儿 ─────────────────── esc 留在输入框 ┐
//! │ 正文预览                                anchor f0b3c7 │
//! │ [投递去向]  [发件箱 · 2]                            │
//! │  Enter      随后追问 · followUp          queue #1 ⏎ │
//! │  Alt Enter  插话 · steer      features.steer = false│
//! │  Tab        等这一轮结束 · 本机待发         第 3 条 │
//! │  Del        不发，留在输入框                        │
//! │ 发件箱 · 按 created_at 补发                  Ctrl 2 │
//! │  离线  先别动 outbox 的盘格式…  4f2a91 · 14:31 编辑 撤回 │
//! │  409   ConversationBusy …           f0b3c7  同锚重试 │
//! │ ↑↓ 选择  Enter 确认  esc 取消  2 条已存 outbox.json │
//! └────────────────────────────────────────────────────┘
//! ```
//!
//! ## 边界（这一层不做什么）
//!
//! - **不判能力**：四个去向里哪两行是灰的、理由是什么，全由调用方从
//!   `capability.rs::disabled_reason()` 取好递进来（[`Gates`]）；这里只画。
//! - **不持有真相**：发件箱条目、引擎队列、被拒的那条都在 `outbox` / `session_state`
//!   / `pending` 里；本模块只收一份**本帧快照**（[`View`]），连 id 也不自己造。
//! - **不碰 HTTP**：点「同锚重试」只把动作交给调用方（`hooks.retry_reject`）。
//! - **不做「忙时 reset 排队」**：那是 Desk-A6（#85）的输入区上方 pill，
//!   面板里没有 reset 这一行（见票面边界）。

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// 这一帧的皮（和 `composer.rs` / `outbox.rs` 同一个写法）。
fn t() -> crate::theme::Skin {
    crate::theme::cur()
}

/// 面板宽度（demo 07：520px，居中；聊天区保持 731）。
const PALETTE_W: f32 = 520.;
/// 离聊天区顶部多远（demo 的 `padding-top:14px`）。
const PALETTE_TOP: f32 = 14.;
/// 发件箱 tab 里最多画几条本机条目：再多就去右侧发件箱抽屉（那儿能编辑 / 撤回全覆盖）。
/// 面板是「一眼确认」的地方，不是第二个抽屉。
const LOCAL_ROWS: usize = 4;
/// 引擎队列一行正文最多多少字（只读，长输入不把面板撑高）。
const QUEUE_CHARS: usize = 42;

// ── 状态 ─────────────────────────────────────────────────────────────

/// 面板里的两个 tab。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tab {
    /// 四个去向（demo 的 `投递去向`）。
    #[default]
    Dest,
    /// 发件箱（本机待发 + 引擎队列 + 被拒的那条）。
    Outbox,
}

/// 四个去向。顺序与键位照 demo 07（`Enter` / `Alt Enter` / `Tab` / `Del`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dest {
    /// 排在这一轮之后答（引擎 `followUp`，部署引擎的 `queue` 别名）。
    FollowUp,
    /// 插进当前 run 的下一步（引擎 `steer`；未声明时灰在行里）。
    Steer,
    /// 落本机 outbox（离线也走这条）。
    Local,
    /// 什么都不发，正文留在输入框。
    Keep,
}

impl Dest {
    /// 展示顺序（= 键盘上下走的顺序）。
    pub const ALL: [Dest; 4] = [Dest::FollowUp, Dest::Steer, Dest::Local, Dest::Keep];

    /// 行首那颗键帽（demo 的 `.cap7`）。
    pub fn key(self) -> &'static str {
        match self {
            Dest::FollowUp => "Enter",
            Dest::Steer => "Alt Enter",
            Dest::Local => "Tab",
            Dest::Keep => "Del",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Dest::FollowUp => "随后追问 · followUp",
            Dest::Steer => "插话 · steer",
            Dest::Local => "等这一轮结束 · 本机待发",
            Dest::Keep => "不发，留在输入框",
        }
    }

    pub fn desc(self) -> &'static str {
        match self {
            Dest::FollowUp => "排在这一轮之后答，引擎已受理（whenBusy=followUp）",
            Dest::Steer => "插进当前 run 的下一步（postTools 边界）",
            Dest::Local => "不发出去，先落 outbox.json（离线也走这条）",
            Dest::Keep => "正文不变，锚作废；下次发送重新生成",
        }
    }
}

/// 两个**看能力**的去向这一帧亮不亮。`None` = 可用；`Some(理由)` = 灰着，
/// 理由直接来自 `capability.rs::disabled_reason()`（本模块不编话）。
#[derive(Clone, Debug, Default)]
pub struct Gates {
    pub follow_up: Option<String>,
    pub steer: Option<String>,
}

/// 一行去向的这一帧状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Option_ {
    pub dest: Dest,
    /// `false` = 这行灰着、不挂点击（判据 1：能力不支持时明确禁用，不悄悄换行为）。
    pub enabled: bool,
    /// 灰着的理由（右侧那枚虚线 pill；demo 写的是能力名 `features.steer = false`）。
    pub why: Option<String>,
    /// 右侧的账（`queue #1` / `第 3 条`；空串 = 不画）。
    pub right: String,
}

/// 面板状态。`open` + 当前 tab + 光标行；**不含业务事实**。
#[derive(Default)]
pub struct Delivery {
    open: bool,
    tab: Tab,
    cursor: usize,
}

impl Delivery {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn tab(&self) -> Tab {
        self.tab
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// 打开（回到「投递去向」+ 第一颗可用项）。重复打开是幂等的。
    pub fn open_at(&mut self, options: &[Option_]) {
        self.open = true;
        self.tab = Tab::Dest;
        self.cursor = first_enabled(options).unwrap_or(0);
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn set_tab(&mut self, tab: Tab) {
        self.tab = tab;
    }

    /// ↑↓：跳过灰掉的行、两端回绕（demo 的 `↑↓ 选择`）。
    pub fn move_by(&mut self, options: &[Option_], delta: i32) {
        if let Some(next) = step_enabled(options, self.cursor, delta) {
            self.cursor = next;
        }
    }

    /// 当前选中的那一行（`⏎` 要执行的那个）。灰着的行不会被选中。
    pub fn selected(&self, options: &[Option_]) -> Option<Option_> {
        options
            .get(self.cursor)
            .filter(|option| option.enabled)
            .cloned()
    }
}

// ── 本帧快照（调用方造好递进来）────────────────────────────────────────

/// 一条**本机待发**（outbox 里的条目，只画前 [`LOCAL_ROWS`] 条）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalRow {
    pub id: String,
    /// `离线` / `本地` / `发不出去`（4xx 试过的坏条目）。
    pub chip: String,
    pub text: String,
    /// `4f2a91 · 14:31`。
    pub meta: String,
    /// 4xx 试过的坏条目：不再自动重发，只能编辑 / 撤回。
    pub bad: bool,
}

/// 引擎队列里的一项（`pi.inbox` 数组序，只读 —— 远端没有单独撤销端点）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueRow {
    /// `followUp` / `steer` / `write`（引擎给的 mode 原样）。
    pub mode: String,
    pub text: String,
    /// `keep · 等这一轮结束` / `下一轮起跑`。
    pub meta: String,
}

/// 上一次发送被引擎**拒收**的证据（4xx / 这一轮没跑起来）。
///
/// 正文与锚的真相在 `pending`，这里只记「被拒了 + 引擎原话」——
/// 面板里那行「同锚重试」按它出现。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reject {
    /// HTTP 状态码（`Some(409)` → chip 写 `409`；网络错 → 写 `拒收`）。
    pub status: Option<u16>,
    pub message: String,
}

impl Reject {
    /// 从协议层的错误拍下来：状态码 + 引擎原话（`message` 已经是引擎给的 `{error}`）。
    pub fn from_error(err: &nous_engine::EngineError) -> Self {
        let status = match err {
            nous_engine::EngineError::Engine { status, .. } => Some(*status),
            _ => None,
        };
        Self {
            status,
            message: err.to_string(),
        }
    }

    /// 行首那颗徽章：有状态码写状态码，没有就写「拒收」（不编一个 500）。
    pub fn chip(&self) -> String {
        match self.status {
            Some(code) => code.to_string(),
            None => "拒收".to_string(),
        }
    }
}

/// 面板这一帧要画的东西。全是调用方给的事实，本模块不自己取。
pub struct View<'a> {
    /// 输入框正文（`pal-q` 的预览；面板打开时输入框被 blur，但内容还在）。
    pub body: &'a str,
    /// 这条消息的幂等锚（409 回填 / 上一次没送出去时才有）。
    pub anchor: Option<&'a str>,
    pub reject: Option<&'a Reject>,
    /// 面板最大高度（按窗口高度算，别顶出聊天区）。
    pub max_h: f32,
    pub options: &'a [Option_],
    pub local: &'a [LocalRow],
    pub queue: Option<&'a [QueueRow]>,
    /// 发件箱一共几条（`第 N 条` 与脚注都用它）。
    pub outbox_len: usize,
    pub cursor: usize,
    pub tab: Tab,
}

/// 回调。全部由 `app.rs` 用 `cx.listener(...)` 包出来 —— 本模块不认 `Desktop`。
pub type OnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
pub type OnDest = Rc<dyn Fn(&Dest, &mut Window, &mut App)>;
pub type OnTab = Rc<dyn Fn(&Tab, &mut Window, &mut App)>;
pub type OnId = Rc<dyn Fn(&String, &mut Window, &mut App)>;

pub struct Hooks {
    /// 点遮罩 / ✕ / `esc`：收起，正文留在输入框。
    pub close: OnClick,
    /// 点一行（或 `⏎`）：执行那个去向。
    pub pick: OnDest,
    /// 点 tab。
    pub tab: OnTab,
    /// 被拒那行的「同锚重试」。
    pub retry_reject: OnClick,
    /// 本机条目的「编辑」（转去发件箱抽屉的内联编辑）。
    pub edit_local: OnId,
    /// 本机条目的「撤回」。
    pub retract_local: OnId,
}

// ── 纯判定（单测直接钉）──────────────────────────────────────────────

/// 四个去向这一帧的状态。`queue_len` 的 `None` = 引擎没给 `pi.inbox` 文档
/// （部署引擎 faux 就不写）—— 那时候不谎称「queue #1」，写「排到下一轮」。
pub fn options(gates: &Gates, queue_len: Option<usize>, outbox_len: usize) -> Vec<Option_> {
    let follow_up = gates.follow_up.is_none();
    let steer = gates.steer.is_none();
    Dest::ALL
        .iter()
        .map(|dest| {
            let (enabled, why, right) = match dest {
                Dest::FollowUp => (
                    follow_up,
                    gates.follow_up.clone(),
                    match queue_len {
                        // 引擎队列序 = 数组序（`inbox.rs` 硬规矩 1）：新的一条排在末尾。
                        Some(n) => format!("queue #{}", n + 1),
                        None => "排到下一轮".to_string(),
                    },
                ),
                Dest::Steer => (steer, gates.steer.clone(), String::new()),
                Dest::Local => (true, None, format!("第 {} 条", outbox_len + 1)),
                Dest::Keep => (true, None, String::new()),
            };
            Option_ {
                dest: *dest,
                enabled,
                why,
                right,
            }
        })
        .collect()
}

/// 第一颗可用项。
fn first_enabled(options: &[Option_]) -> Option<usize> {
    options.iter().position(|option| option.enabled)
}

/// 从 `from` 走一步（`delta` 条），跳过灰着的行、两端回绕。全是灰的 → `None`。
fn step_enabled(options: &[Option_], from: usize, delta: i32) -> Option<usize> {
    if options.is_empty() || options.iter().all(|option| !option.enabled) {
        return None;
    }
    let len = options.len() as i32;
    let mut at = from as i32;
    for _ in 0..options.len() {
        at = (at + delta.signum()).rem_euclid(len);
        if options[at as usize].enabled {
            return Some(at as usize);
        }
    }
    None
}

/// 引擎队列项的用户输入 → 一行文字。
///
/// `UserInput` 在引擎侧是「字符串或段落数组」（`inbox.rs` 的 `QueuedInput::content`），
/// 两种都认；认不出的形状原样收成 JSON 一行（**不猜**业务含义）。
pub fn queued_text(content: &serde_json::Value) -> String {
    let raw = match content {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(parts) => parts
            .iter()
            .map(|part| match part {
                serde_json::Value::String(text) => text.clone(),
                // 段落对象：`{type:"text", text:"…"}`（引擎的 UserInput 段落）。
                serde_json::Value::Object(map) => map
                    .get("text")
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
                    .to_string(),
                _ => String::new(),
            })
            .collect::<Vec<_>>()
            .join(" "),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    };
    let flat = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = flat.chars().take(QUEUE_CHARS).collect();
    if flat.chars().count() > QUEUE_CHARS {
        out.push('…');
    }
    out
}

/// 本机条目的徽章：坏条目说「发不出去」，其余按连接态说「离线」/「本地」。
pub fn local_chip(bad: bool, online: bool) -> String {
    if bad {
        "发不出去".to_string()
    } else if online {
        "本地".to_string()
    } else {
        "离线".to_string()
    }
}

/// 锚的前 6 位（demo 的 `4f2a91`）——面板是给人对账的，不要甩一整串。
pub fn short_anchor(anchor: &str) -> String {
    anchor.chars().take(6).collect()
}

/// 一条**引擎排队项**的正文：`steer` / `followUp` 取 `content`，`write` 取 entry 原文，
/// 认不出的形状原样收成 JSON 一行（同 [`queued_text`]：**不猜**业务含义）。
pub fn item_text(item: &nous_engine::InboxItem) -> String {
    use nous_engine::InboxItem;
    match item {
        InboxItem::Steer(input) | InboxItem::FollowUp(input) => queued_text(&input.content),
        InboxItem::Write(write) => queued_text(&write.entry),
        InboxItem::Other { raw, .. } => queued_text(raw),
    }
}

/// `created_at`（unix 秒）→ `14:31`（本地时区）。时钟给不出这一秒就给 `—`，不 panic。
pub fn clock(secs: u64) -> String {
    use chrono::{Local, TimeZone as _};
    let millis = (secs as i64).saturating_mul(1000);
    match Local.timestamp_millis_opt(millis).single() {
        Some(time) => time.format("%H:%M").to_string(),
        None => "—".to_string(),
    }
}

// ── 渲染 ─────────────────────────────────────────────────────────────

/// 画面板。`View` 装的是本帧事实，`Hooks` 是回调；不 open 就不画（调用方也只在 open 时画）。
pub fn render(view: View<'_>, hooks: &Hooks) -> AnyElement {
    let View {
        body,
        anchor,
        reject,
        options,
        local,
        queue,
        outbox_len,
        cursor,
        tab,
        max_h,
    } = view;

    let scrim = {
        let close = hooks.close.clone();
        div()
            .id(ElementId::Name("delivery-scrim".into()))
            .absolute()
            .inset_0()
            .bg(rgba(t().p.scrim))
            .on_click(move |ev, window, cx| close(ev, window, cx))
    };

    let body_row = div()
        .flex()
        .items_start()
        .gap(t().d(8.))
        .mx(t().d(12.))
        .mt(t().d(7.))
        .mb(t().d(4.))
        .px(t().d(9.))
        .py(t().d(6.))
        .rounded(t().r(8.))
        .bg(rgb(t().p.surface))
        .child(
            Icon::new(IconName::MessageCirclePlus)
                .text_color(rgb(t().p.muted))
                .size(t().d(14.)),
        )
        // 正文预览：面板打开时输入框被 blur，但这段字还在（esc 回去不改一个字）。
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .overflow_hidden()
                .text_ellipsis()
                .text_size(t().fs(12.))
                .line_height(t().lh())
                .text_color(rgb(t().p.text))
                .child(body.to_string()),
        )
        .child(
            div()
                .flex_none()
                .text_size(t().fs(9.))
                .text_color(rgb(t().p.faint))
                .text_right()
                .when(!t().mono.is_empty(), |el| el.font_family(t().mono))
                .child(match anchor {
                    Some(anchor) => format!("anchor {}\n409 回填", short_anchor(anchor)),
                    None => "锚在发送时生成".to_string(),
                }),
        )
        .into_any_element();

    let tabs = div()
        .flex()
        .items_center()
        .gap(t().d(2.))
        .px(t().d(12.))
        .pt(t().d(2.))
        .child(tab_button(Tab::Dest, "投递去向", tab, hooks))
        .child(tab_button(
            Tab::Outbox,
            &format!("发件箱 · {outbox_len}"),
            tab,
            hooks,
        ))
        .into_any_element();

    let tab_body = match tab {
        Tab::Dest => option_list(options, cursor, hooks),
        Tab::Outbox => outbox_tab(local, queue, outbox_len, reject, hooks),
    };

    let foot = div()
        .flex()
        .items_center()
        .gap(t().d(8.))
        .px(t().d(12.))
        .py(t().d(5.))
        .bg(rgb(t().p.panel_alt))
        .border_t_1()
        .border_color(rgb(t().p.line))
        .child(cap("↑↓"))
        .child(foot_text("选择"))
        .child(cap("Enter"))
        .child(foot_text("确认"))
        .child(cap("esc"))
        .child(foot_text("取消"))
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .overflow_hidden()
                .text_ellipsis()
                .text_size(t().fs(9.5))
                .text_color(rgb(t().p.muted))
                .text_right()
                .child(format!(
                    "{outbox_len} 条已存 outbox.json · 重启后同锚同序补发"
                )),
        )
        .into_any_element();

    div()
        .absolute()
        .inset_0()
        .child(scrim)
        .child(
            div()
                .id(ElementId::Name("delivery-palette".into()))
                .absolute()
                .top(t().d(PALETTE_TOP))
                .left(t().d(0.))
                .right(t().d(0.))
                .flex()
                .justify_center()
                .when(!t().font.is_empty(), |el| el.font_family(t().font))
                .child(
                    div()
                        // 面板本体自己也要一颗 id：`on_click` 只在 stateful 元素上才有
                        // （普通 `Div` 没有这个方法，第一版就是这么红的）。
                        .id(ElementId::Name("delivery-card".into()))
                        .w(t().d(PALETTE_W))
                        .max_w(relative(1.0))
                        .flex()
                        .flex_col()
                        .max_h(px(max_h))
                        .overflow_hidden()
                        .rounded(t().r(12.))
                        .border_1()
                        .border_color(rgb(t().p.line))
                        .bg(rgb(t().p.overlay))
                        .shadow_lg()
                        // 面板本体吃掉点击：只「吃掉」不够，同一个点击还会传到下面那层
                        // 遮罩上（`坑.md` 61），表现成「点面板自己关了」。
                        .on_click(|_: &ClickEvent, _: &mut Window, cx: &mut App| {
                            cx.stop_propagation()
                        })
                        // ── 头 ──
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(t().d(8.))
                                .px(t().d(12.))
                                .py(t().d(8.))
                                .border_b_1()
                                .border_color(rgb(t().p.line_soft))
                                .child(
                                    Icon::new(IconName::RotateCcw)
                                        .text_color(rgb(t().p.muted))
                                        .size(t().d(14.)),
                                )
                                .child(
                                    div()
                                        .text_size(t().fs(12.5))
                                        .text_color(rgb(t().p.text))
                                        .child("这条话去哪儿"),
                                )
                                .child(
                                    div()
                                        .id(ElementId::Name("delivery-esc".into()))
                                        .ml_auto()
                                        .flex()
                                        .items_center()
                                        .gap(t().d(4.))
                                        .cursor_pointer()
                                        .on_click({
                                            let close = hooks.close.clone();
                                            move |ev, window, cx| close(ev, window, cx)
                                        })
                                        .child(foot_text("esc 留在输入框"))
                                        .child(
                                            Icon::new(IconName::X)
                                                .text_color(rgb(t().p.muted))
                                                .size(t().d(11.)),
                                        ),
                                ),
                        )
                        .child(body_row)
                        .child(tabs)
                        .child(
                            div()
                                .id(ElementId::Name("delivery-body".into()))
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_h(t().d(0.))
                                .overflow_y_scroll()
                                .child(tab_body),
                        )
                        .child(foot),
                ),
        )
        .into_any_element()
}

/// 一个 tab 按钮。选中的那颗用主色浅底 + 一道下边（demo 的 `pal-tabs .on`）。
///
/// 图标只给「投递去向」那颗（demo 07 的 `#i-turn`；lucide 里对应 `rotate-ccw`，
/// 和面板头那颗同一套语汇）；发件箱 tab 在 demo 里就是纯字。
fn tab_button(tab: Tab, label: &str, current: Tab, hooks: &Hooks) -> AnyElement {
    let on = tab == current;
    let pick = hooks.tab.clone();
    div()
        .id(ElementId::Name(format!("delivery-tab-{tab:?}").into()))
        .flex()
        .items_center()
        .gap(t().d(5.))
        .px(t().d(9.))
        .py(t().d(4.))
        .text_size(t().fs(11.))
        .cursor_pointer()
        .rounded_tl(t().r(6.))
        .rounded_tr(t().r(6.))
        .when(on, |el| {
            el.bg(rgb(t().p.panel))
                .border_1()
                .border_color(rgb(t().p.line))
                .text_color(rgb(t().p.text))
        })
        .when(!on, |el| el.text_color(rgb(t().p.muted)))
        .on_click(move |_, window, cx| pick(&tab, window, cx))
        .children((tab == Tab::Dest).then(|| {
            Icon::new(IconName::RotateCcw)
                .text_color(rgb(t().p.muted))
                .size(t().d(11.))
        }))
        .child(label.to_string())
        .into_any_element()
}

/// 四个去向。灰着的行**不挂点击**、不画可点光标（判据 1：拦点击，理由写在行里）。
fn option_list(options: &[Option_], cursor: usize, hooks: &Hooks) -> AnyElement {
    let rows: Vec<AnyElement> = options
        .iter()
        .enumerate()
        .map(|(ix, option)| {
            let dest = option.dest;
            let selected = ix == cursor && option.enabled;
            let pick = hooks.pick.clone();
            let row = div()
                .id(ElementId::Name(format!("delivery-opt-{dest:?}").into()))
                .flex()
                .items_center()
                .gap(t().d(9.))
                .mx(t().d(12.))
                .px(t().d(8.))
                .py(t().d(4.))
                .rounded(t().r(7.))
                .when(selected, |el| el.bg(rgb(t().p.accent_soft)))
                .when(!option.enabled, |el| el.text_color(rgb(t().p.disabled)))
                .when(option.enabled, |el| {
                    el.cursor_pointer()
                        .on_click(move |_, window, cx| pick(&dest, window, cx))
                })
                .child(div().flex_none().min_w(t().d(44.)).child(cap(dest.key())))
                .child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .child(
                            div()
                                .text_size(t().fs(12.))
                                .text_color(if option.enabled {
                                    rgb(t().p.text_2)
                                } else {
                                    rgb(t().p.disabled)
                                })
                                .child(dest.name()),
                        )
                        .child(
                            div()
                                .text_size(t().fs(10.))
                                .text_color(if option.enabled {
                                    rgb(t().p.muted)
                                } else {
                                    rgb(t().p.disabled)
                                })
                                .child(dest.desc()),
                        ),
                );
            let row = match &option.why {
                Some(why) => row.child(
                    div()
                        .flex_none()
                        .px(t().d(6.))
                        .py(t().d(1.))
                        .rounded_full()
                        .border_1()
                        .border_color(rgb(t().p.disabled))
                        .text_size(t().fs(9.))
                        .text_color(rgb(t().p.disabled))
                        .child(why.clone()),
                ),
                None => row.child(
                    div()
                        .flex_none()
                        .text_size(t().fs(9.5))
                        .text_color(rgb(t().p.faint))
                        .when(!t().mono.is_empty(), |el| el.font_family(t().mono))
                        .child(option.right.clone()),
                ),
            };
            row.into_any_element()
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .mx(t().d(12.))
        .pt(t().d(4.))
        .pb(t().d(4.))
        .border_t_1()
        .border_color(rgb(t().p.line))
        .children(rows)
        .into_any_element()
}

/// 发件箱 tab：本机条目（可编辑 / 撤回）+ 被拒的那条（同锚重试）+ 引擎队列（只读）。
fn outbox_tab(
    local: &[LocalRow],
    queue: Option<&[QueueRow]>,
    outbox_len: usize,
    reject: Option<&Reject>,
    hooks: &Hooks,
) -> AnyElement {
    let mut children: Vec<AnyElement> = Vec::new();

    children.push(
        div()
            .flex()
            .items_center()
            .gap(t().d(7.))
            .px(t().d(12.))
            .py(t().d(5.))
            .border_b_1()
            .border_color(rgb(t().p.line_soft))
            .child(
                Icon::new(IconName::List)
                    .text_color(rgb(t().p.muted))
                    .size(t().d(12.)),
            )
            .child(
                div()
                    .text_size(t().fs(10.))
                    .text_color(rgb(t().p.muted))
                    .child("发件箱 · 按 created_at 补发"),
            )
            .child(
                div()
                    .ml_auto()
                    .text_size(t().fs(9.))
                    .text_color(rgb(t().p.faint))
                    .when(!t().mono.is_empty(), |el| el.font_family(t().mono))
                    .child("Ctrl 2"),
            )
            .into_any_element(),
    );

    if local.is_empty() {
        children.push(
            div()
                .px(t().d(12.))
                .py(t().d(8.))
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.muted))
                .child("本机没有待发的条目")
                .into_any_element(),
        );
    }
    for row in local.iter().take(LOCAL_ROWS) {
        children.push(local_row(row, hooks));
    }
    if outbox_len > LOCAL_ROWS {
        children.push(
            div()
                .px(t().d(12.))
                .py(t().d(4.))
                .text_size(t().fs(9.5))
                .text_color(rgb(t().p.faint))
                .child(format!(
                    "还有 {} 条 · 打开右侧发件箱看全部",
                    outbox_len - LOCAL_ROWS
                ))
                .into_any_element(),
        );
    }

    if let Some(reject) = reject {
        children.push(reject_row(reject, hooks));
    }

    if let Some(queue) = queue.filter(|queue| !queue.is_empty()) {
        children.push(
            div()
                .flex()
                .items_center()
                .gap(t().d(7.))
                .px(t().d(12.))
                .py(t().d(5.))
                .border_t_1()
                .border_b_1()
                .border_color(rgb(t().p.line_soft))
                .text_size(t().fs(10.))
                .text_color(rgb(t().p.muted))
                .child(format!("引擎队列 · {} 项（顺序由引擎定，远端没有单独撤销）", queue.len()))
                .into_any_element(),
        );
        for row in queue {
            children.push(
                div()
                    .flex()
                    .items_center()
                    .gap(t().d(8.))
                    .px(t().d(12.))
                    .py(t().d(4.))
                    .border_b_1()
                    .border_color(rgb(t().p.line_soft))
                    .child(chip(&row.mode, false))
                    .child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.text_2))
                            .child(row.text.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(t().fs(9.))
                            .text_color(rgb(t().p.faint))
                            .child(row.meta.clone()),
                    )
                    .into_any_element(),
            );
        }
    }

    div().flex().flex_col().children(children).into_any_element()
}

/// 一条本机待发。徽章说清「还没被引擎受理」，右侧两颗动作。
fn local_row(row: &LocalRow, hooks: &Hooks) -> AnyElement {
    let edit = hooks.edit_local.clone();
    let retract = hooks.retract_local.clone();
    let id_edit = row.id.clone();
    let id_retract = row.id.clone();
    div()
        .id(ElementId::Name(format!("delivery-local-{}", row.id).into()))
        .flex()
        .items_center()
        .gap(t().d(8.))
        .px(t().d(12.))
        .py(t().d(4.))
        .border_b_1()
        .border_color(rgb(t().p.line_soft))
        .child(chip(&row.chip, row.bad))
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .overflow_hidden()
                .text_ellipsis()
                .text_size(t().fs(11.))
                .text_color(if row.bad {
                    rgb(t().p.danger_fg)
                } else {
                    rgb(t().p.text_2)
                })
                .child(row.text.clone()),
        )
        .child(
            div()
                .flex_none()
                .text_size(t().fs(9.))
                .text_color(rgb(t().p.faint))
                .when(!t().mono.is_empty(), |el| el.font_family(t().mono))
                .child(row.meta.clone()),
        )
        .child(small_button("编辑", false, move |_, window, cx| {
            edit(&id_edit, window, cx)
        }))
        .child(small_button("撤回", true, move |_, window, cx| {
            retract(&id_retract, window, cx)
        }))
        .into_any_element()
}

/// 被拒的那条：引擎原话 +「同锚重试」（幂等，不落第二条）。
fn reject_row(reject: &Reject, hooks: &Hooks) -> AnyElement {
    let retry = hooks.retry_reject.clone();
    div()
        .id("delivery-reject")
        .flex()
        .items_center()
        .gap(t().d(8.))
        .px(t().d(12.))
        .py(t().d(4.))
        .bg(rgb(t().p.danger_soft))
        .border_b_1()
        .border_color(rgb(t().p.line_soft))
        .child(chip(&reject.chip(), true))
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .overflow_hidden()
                .text_ellipsis()
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.danger_fg))
                .child(format!("{} · 正文已回输入框", reject.message)),
        )
        .child(small_button("同锚重试", true, move |ev, window, cx| {
            retry(ev, window, cx)
        }))
        .into_any_element()
}

/// 行首小徽章（`离线` / `本地` / `409` / `followUp`）。
fn chip(label: &str, danger: bool) -> AnyElement {
    div()
        .flex_none()
        .px(t().d(5.))
        .py(t().d(1.))
        .rounded(t().r(4.))
        .border_1()
        .border_color(rgb(if danger {
            t().p.danger
        } else {
            t().p.line_strong
        }))
        .text_size(t().fs(9.))
        .text_color(rgb(if danger {
            t().p.danger_fg
        } else {
            t().p.text_2
        }))
        .child(label.to_string())
        .into_any_element()
}

/// 行尾小按钮（编辑 / 撤回 / 同锚重试）。
fn small_button(
    label: &'static str,
    danger: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(ElementId::Name(format!("delivery-btn-{label}").into()))
        .flex_none()
        .px(t().d(5.))
        .py(t().d(1.))
        .rounded(t().r(5.))
        .border_1()
        .border_color(rgb(if danger {
            t().p.danger
        } else {
            t().p.line_strong
        }))
        .text_size(t().fs(9.5))
        .text_color(rgb(if danger {
            t().p.danger_fg
        } else {
            t().p.text_2
        }))
        .cursor_pointer()
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

/// 键帽（demo 的 `.cap7`）：细边、等宽、小一号。
fn cap(label: &str) -> AnyElement {
    div()
        .flex_none()
        .px(t().d(4.))
        .rounded(t().r(4.))
        .border_1()
        .border_color(rgb(t().p.line_strong))
        .text_size(t().fs(9.))
        .text_color(rgb(t().p.text_2))
        .bg(rgb(t().p.panel))
        .when(!t().mono.is_empty(), |el| el.font_family(t().mono))
        .child(label.to_string())
        .into_any_element()
}

fn foot_text(label: &str) -> AnyElement {
    div()
        .text_size(t().fs(9.5))
        .text_color(rgb(t().p.muted))
        .child(label.to_string())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    // 不 `use super::*`：gpui 的重导出宏在测试 mod 里再展开一层会撞递归上限。
    use super::{
        Dest, Gates, LocalRow, Option_, Reject, Tab, item_text, local_chip, options, queued_text,
        short_anchor, step_enabled,
    };

    fn dests(options: &[Option_]) -> Vec<Dest> {
        options.iter().map(|option| option.dest).collect()
    }

    /// 判据（demo 07）：四个去向、顺序与键位一一对应；两个本机去向永远可用。
    #[test]
    fn 四个去向按_demo_顺序与键位排() {
        let all = options(&Gates::default(), Some(0), 0);
        assert_eq!(
            dests(&all),
            vec![Dest::FollowUp, Dest::Steer, Dest::Local, Dest::Keep]
        );
        assert_eq!(Dest::FollowUp.key(), "Enter");
        assert_eq!(Dest::Steer.key(), "Alt Enter");
        assert_eq!(Dest::Local.key(), "Tab");
        assert_eq!(Dest::Keep.key(), "Del");
        for option in &all {
            assert!(option.enabled, "{:?} 能力都在就该亮", option.dest);
            assert!(option.why.is_none());
        }
        assert_eq!(Dest::FollowUp.name(), "随后追问 · followUp");
        assert_eq!(Dest::Steer.name(), "插话 · steer");
        assert!(Dest::Local.name().contains("本机待发"));
        assert!(Dest::Keep.name().contains("留在输入框"));
    }

    /// 判据 1：能力没声明 → 那行灰着，理由**原样**来自能力门（不自己编）。
    #[test]
    fn 能力没声明时那两行灰着并带引擎理由() {
        let gates = Gates {
            follow_up: Some("服务端未声明这个功能".to_string()),
            steer: Some("features.steer = false".to_string()),
        };
        let all = options(&gates, Some(2), 1);
        let follow = &all[0];
        let steer = &all[1];
        assert!(!follow.enabled);
        assert!(!steer.enabled);
        assert_eq!(follow.why.as_deref(), Some("服务端未声明这个功能"));
        assert_eq!(steer.why.as_deref(), Some("features.steer = false"));
        // 本机两条不受能力影响：忙时永远有一条能走的路（判据 8 不丢话）。
        assert!(all[2].enabled && all[3].enabled);
    }

    /// 右侧那列账：引擎队列按数组序排在末尾；没有 inbox 文档时不谎称 `#1`。
    #[test]
    fn 队列位置跟着引擎队列长度() {
        assert_eq!(options(&Gates::default(), Some(0), 0)[0].right, "queue #1");
        assert_eq!(options(&Gates::default(), Some(2), 0)[0].right, "queue #3");
        // pi.inbox 缺席（部署引擎 faux）：不猜队列长度。
        assert_eq!(options(&Gates::default(), None, 0)[0].right, "排到下一轮");
        assert_eq!(options(&Gates::default(), Some(1), 2)[2].right, "第 3 条");
    }

    /// ↑↓ 跳过灰行、两端回绕；全灰 → 不动（不会把光标放到点不动的行上）。
    #[test]
    fn 上下移动跳过禁用项并回绕() {
        let all = options(&Gates::default(), Some(0), 0);
        assert_eq!(step_enabled(&all, 0, -1), Some(3));
        assert_eq!(step_enabled(&all, 3, 1), Some(0));
        let gated = options(
            &Gates {
                follow_up: None,
                steer: Some("features.steer = false".to_string()),
            },
            Some(0),
            0,
        );
        // 从 followUp 往下：跳过 steer，落到「等这一轮结束」。
        assert_eq!(step_enabled(&gated, 0, 1), Some(2));
        assert_eq!(step_enabled(&gated, 2, -1), Some(0));
        let none = options(
            &Gates {
                follow_up: Some("x".into()),
                steer: Some("y".into()),
            },
            Some(0),
            0,
        );
        assert_eq!(step_enabled(&none[..2], 0, 1), None);
    }

    /// 引擎队列项的正文：字符串 / 段落数组都认，认不出的原样收着不崩。
    #[test]
    fn 队列正文认字符串与段落数组() {
        use serde_json::json;
        assert_eq!(queued_text(&json!("锚复用了吗？")), "锚复用了吗？");
        assert_eq!(
            queued_text(&json!([{"type": "text", "text": "先看"}, {"type": "text", "text": "A 方案"}])),
            "先看 A 方案"
        );
        assert_eq!(queued_text(&json!(["a\nb", "c"])), "a b c");
        assert_eq!(queued_text(&serde_json::Value::Null), "");
        assert_eq!(queued_text(&json!({"weird": 1})), "{\"weird\":1}");
    }

    /// 徽章与锚：坏条目说「发不出去」，锚只露前 6 位。
    #[test]
    fn 徽章与短锚() {
        assert_eq!(local_chip(true, true), "发不出去");
        assert_eq!(local_chip(false, true), "本地");
        assert_eq!(local_chip(false, false), "离线");
        assert_eq!(short_anchor("f0b3c7d9e1"), "f0b3c7");
        assert_eq!(short_anchor("ab"), "ab");
    }

    /// 被拒那条的徽章：有状态码写状态码，没有就写「拒收」。
    #[test]
    fn 拒收徽章有状态码写状态码() {
        let busy = Reject {
            status: Some(409),
            message: "ConversationBusy".into(),
        };
        assert_eq!(busy.chip(), "409");
        let net = Reject {
            status: None,
            message: "网络：连接被重置".into(),
        };
        assert_eq!(net.chip(), "拒收");
    }

    /// 面板状态机：打开回到「投递去向」+ 第一颗可用项；关掉就什么都不画。
    #[test]
    fn 打开回到去向页并落在第一颗可用项() {
        let mut delivery = super::Delivery::new();
        assert!(!delivery.is_open());
        let all = options(&Gates::default(), Some(0), 0);
        delivery.open_at(&all);
        assert!(delivery.is_open());
        assert_eq!(delivery.tab(), Tab::Dest);
        assert_eq!(delivery.cursor(), 0);
        assert_eq!(delivery.selected(&all).map(|option| option.dest), Some(Dest::FollowUp));
        delivery.set_tab(Tab::Outbox);
        assert_eq!(delivery.tab(), Tab::Outbox);
        delivery.close();
        assert!(!delivery.is_open());
        // 灰着的第一项不会被选中：光标落在第一个可用的行上。
        let gated = options(
            &Gates {
                follow_up: Some("未声明".into()),
                steer: Some("未声明".into()),
            },
            Some(0),
            0,
        );
        delivery.open_at(&gated);
        assert_eq!(delivery.cursor(), 2);
        assert_eq!(delivery.selected(&gated).map(|option| option.dest), Some(Dest::Local));
    }

    /// `LocalRow` 只是本帧快照，不持有队列（防止有人把它当第二个真相用）。
    #[test]
    fn 本机行只带展示字段() {
        let row = LocalRow {
            id: "ob-1-2".into(),
            chip: "离线".into(),
            text: "先别动 outbox 的盘格式".into(),
            meta: "4f2a91 · 14:31".into(),
            bad: false,
        };
        assert_eq!(row.chip, "离线");
        assert!(row.meta.contains('·'));
    }

    /// 引擎队列项的正文：三种已知 mode 都取得出字，认不出的原样收着不崩。
    #[test]
    fn 队列项正文按_mode_取() {
        use serde_json::json;
        let state = nous_engine::InboxState::from_value(&json!({
            "items": [
                {"mode": "followUp", "id": 7, "content": "锚复用了吗？"},
                {"mode": "steer", "id": 8, "content": [{"type": "text", "text": "先看 A 方案"}]},
                {"mode": "weird", "id": 9, "x": 1}
            ]
        }));
        assert_eq!(item_text(&state.items[0]), "锚复用了吗？");
        assert_eq!(item_text(&state.items[1]), "先看 A 方案");
        // 认不出的 mode 不崩，也不编业务含义（原样 JSON 一行）。
        assert!(item_text(&state.items[2]).contains("weird"));
    }
}
