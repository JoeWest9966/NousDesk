//! 输入区：工具行 / 多行输入 / 发送·停止。
//!
//! 外观照新版微信（4.0）：白圆角卡片浮在聊天区底部、四周一圈浅灰留白；
//! 写字区在上、工具条压在卡片内底部、右下角一颗小「发送」。
//! 鼠标悬停写字区时第一行淡入一行浅灰提示字，移开 250ms 淡出 ——
//! 「在不在场 / 该淡入还是淡出」由 `app::Desktop`（`composer_hover` / `composer_hint`）
//! 算好递进来，这里只照着画，不自己存状态。
//!
//! **demo2 的 1 号是规格书**：颜色、字号、尺寸、间距逐项对齐（见下面的注释），
//! 不凭感觉。对照表：外层 `8/10/10` 留白 + `#f2f2f2`；白卡圆角 12、阴影
//! `0 1px 3px 黑8%`、边框 `1px 黑5%`；写字区 `10/12/4`；文字 13.5px 行高 1.6；
//! 工具条 `2/8/8`、图标 28×28、图标本身 18px `#4d5156`；剪刀那颗 34px 宽带 ⌄；
//! 右侧声纹是**灰色图标**（不是蓝圆）、28×26、距发送键 6px；发送 26 高、圆角 4、
//! 字号 12.5。
//!
//! ```text
//! 忙时 [Enter] 打开投递面板 · [Ctrl Enter] 追问一条就发   ← 只在生成中出现
//! ┌──────────────────────────────────────────┐
//! │  浅灰留白                                 │
//! │  ┌────────────────────────────────────┐  │
//! │  │  文本区（1~8 行自动长高，无边框）    │  │
//! │  │  （悬停淡入：Enter 发送 · Shift+…） │  │
//! │  │  🙂  ⬡  📁  ✂⌄  🎤   ≋ [停止] [追问] │  │
//! │  └────────────────────────────────────┘  │
//! └──────────────────────────────────────────┘
//! ```
//!
//! 忙时那行键位（Desk-A4 · demo 07 的 `.busyline`）在卡片**外面**、紧贴卡片 ——
//! 它替掉了以前写在卡片里的那句「回车暂不发送」；`followUp` 没声明时那颗键帽变灰、
//! 后面接引擎给的原话（理由只从 `capability.rs` 来，这里不自己判）。
//!
//! **这一层不持有状态、不碰 HTTP、不碰 Desktop 的字段**：调它的人把
//! 「能不能发」「在不在生成」「提示字在不在场 / 淡入还是淡出」和几个回调递进来。
//!
//! 工具行的图标分两拨：最左边那颗「对话设置」是真按钮（由调用方递进来）；
//! 其余那几颗引擎还没有功能，画成压灰的禁用态、不挂点击、不装可点光标 ——
//! 理由见 `disabled_reason_line()`，版式（28px 宽 / 34px 剪刀带箭头）原样保留。

// 主题接线：所有硬编码色 / 尺寸都走这里。`t()` 取的是 `Desktop::render`
// 每帧从 `ActiveSkin` 拍下来的帧内快照，不是第二个真相。
fn t() -> crate::theme::Skin { crate::theme::cur() }

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::input::Textarea;
use gpui_kit::prelude::{FluentBuilder as _, StatefulInteractiveElement as _};
use gpui_kit::*;

use crate::app::scrollbar::FADE;

// 跟 demo2 的 1 号一套的颜色。
/// 原 `WELL_BG = 0xf2f2f2`；由 hover 这个语义槽接管。
fn well_bg() -> u32 { t().p.hover } // 卡片四周的浅灰留白
/// 原 `CARD_BG = 0xffffff`；由 panel 这个语义槽接管。
fn card_bg() -> u32 { t().p.panel } // 白卡片
/// 原 `HINT_TEXT = 0xb8bdc4`；由 faint 这个语义槽接管。
fn hint_text() -> u32 { t().p.faint } // 悬停提示的浅灰字
/// 原 `GEN_HINT = 0x8a8a8a`；由 faint 这个语义槽接管。
fn gen_hint() -> u32 { t().p.faint } // 生成中的灰字提示
/// 原 `SEND_BG = 0x07c160`；由 accent 这个语义槽接管。
fn send_bg() -> u32 { t().p.accent } // 发送可用
/// 原 `SEND_BG_IDLE = 0xe9e9e9`；由 disabled 这个语义槽接管。
fn send_bg_idle() -> u32 { t().p.disabled } // 发送不可用
/// 原 `SEND_TEXT_IDLE = 0xb2b2b2`；由 disabled 这个语义槽接管。
fn send_text_idle() -> u32 { t().p.disabled }
/// demo 方案 11 的停止键最小宽度（`key-width>=104` 那条自测）。
pub(crate) const MIN_STOP_W: f32 = 104.;

/// 停止键的五态配色（bg / fg / 描边）——**只在这里**把 `Tone` 翻成主题槽。
///
/// demo 的 `.p11-key`：默认深底浅字、warn 描边、ok 主色、bad 危险色。
fn stop_key_style(tone: crate::stop_state::Tone) -> (u32, u32, Option<u32>) {
    use crate::stop_state::Tone;
    match tone {
        Tone::Neutral => (t().p.text, t().p.panel, Some(t().p.text)),
        Tone::Warn => (t().p.panel, t().p.warn, Some(t().p.warn)),
        Tone::Ok => (t().p.accent, t().p.on_accent, Some(t().p.accent)),
        Tone::Bad => (t().p.danger, t().p.on_accent, Some(t().p.danger)),
        Tone::Gray => (t().p.disabled, t().p.on_accent, Some(t().p.disabled)),
    }
}

// demo 里 textarea / hint 都是 13.5px。行高是 Textarea 组件写死的 1.25rem = 20px，
// 不随字号变（gpui 的 rem 基准固定 16px），所以这里不能按 1.6 倍字号自己算。
const TEXT_SIZE: f32 = 13.5;
const LINE_HEIGHT: f32 = 20.0;

/// 调用方告诉输入区的事。全是**只读**快照，没有回调之外的交互。
pub struct State {
    /// 正在生成。true 时工具行变淡（右下角那颗由 [`State::stop`] 决定）。
    pub streaming: bool,
    /// 输入框里有非空白文字。false 时「发送」是灰的（视觉上按不动）。
    pub can_send: bool,
    /// 忙时「追问」那颗键能不能按（Desk-A4 / demo 07）：能力门 `followUp` 亮着
    /// **且**输入框里有字。false 时这颗不画 —— 面板里那一行会写清理由。
    pub can_follow_up: bool,
    /// `followUp` 没声明时引擎给的理由（`Desktop::disabled_reason()` 原话）。
    /// `Some` → 忙时那行键位提示里的 `Ctrl Enter` 变灰并写明原因，不给假键位。
    pub follow_up_reason: Option<String>,
    /// 静默重试的第几次（Desk#61，demo 04-B）。`0` = 没在重试，不画脉冲。
    ///
    /// 每加一次就换一个 `ElementId`，动画才会**重播**一次 —— 一次重试一次脉冲，
    /// 不是循环闪。重试期间这块位置上是「停止」那颗（正在生成），脉冲就给它。
    pub pulse: u32,
    /// Desk-A5（#84 · demo 方案 11）：右下角那颗键的五态 + 键下那行小字。
    pub stop: Stop,
}

/// 右下角那颗键的视图（**已由 `stop_state` 派生好**，composer 不再判一次）。
///
/// demo 方案 11 的五态只换这一颗键：■ 停止 / 停止中 / 收尾 0:12 / 发送 /
/// ↻ 重试停止；继续跑（continuing）回到「■ 停止」。键宽 ≥ 104px。
///
/// **不做**「忙时 reset 排队」的提示：那属于会话 reset / 队列列（A6 · #162 接管），
/// 这颗键只表达「停止 / 停止中 / 收尾 / 重试 / 发送」五态与输入锁。
pub struct Stop {
    pub key: crate::stop_state::KeyView,
    /// 停止在飞：输入暂存（Enter 先锁着）。
    pub locks_input: bool,
    /// 键下方那行小字（回执 ≠ 终态 / 已停止 / 502 …）。
    pub hint: String,
    pub hint_tone: crate::stop_state::Tone,
}

/// 粘贴钩子 + 输入区上方那条选择条（Desk#63 · demo 08-B「粘贴前询问」）。
///
/// 两样都由调用方造好递进来：`on_paste` 返回 `true` = **吃掉这次粘贴**（库的
/// `Textarea::on_paste` 语义），`bar` 是选择条本身（`None` = 不渲染、不占高度）。
/// composer 仍然不持状态：阈值判定、文本暂存、“哪条路”全在 `attachments.rs` +
/// `Desktop`（`app.rs`）。
pub struct Paste {
    pub bar: Option<AnyElement>,
    pub on_paste: PasteHook,
}

/// 粘贴回调。`Rc` 是因为它要进 `Textarea` 的 `on_paste`（`Fn`，可重复调用）。
pub type PasteHook = std::rc::Rc<dyn Fn(&gpui::ClipboardItem, &mut Window, &mut App) -> bool>;

/// 工具行里那三样**由调用方注入**的东西（Desk#59 / #63）。
///
/// 打成一个包是因为 `render` 的参数一度到 14 个，而这三样本来就是同一类东西：
/// 「`app.rs` 造好状态与回调递进来，composer 只负责摆位置」。收成一包，调用点读起来
/// 就是一句话（评审 2026-12-05 的 Data Clumps）。
pub struct Tools {
    /// 工具行最左边那颗图标：现在点开「这条对话的设置」（有开关状态、有回调）。
    pub first_tool: AnyElement,
    /// 工具行里第二颗真按钮：「草稿历史」（票 #59 · demo 02-C）。
    pub draft_tool: AnyElement,
    /// 长粘贴的拦截 + 上方那条选择条（Desk#63）。见 [`Paste`]。
    pub paste: Paste,
}

/// 画输入区。
///
/// `hint_shown` / `hovered` 决定那行悬停提示字：不在场就不渲染（渲染一个透明的会
/// 挡输入框的点击）；在场时按 `hovered` 决定淡入还是淡出。
/// `on_hover` / `on_send` / `on_stop` 由调用方用 `cx.listener(...)` 递进来。
pub fn render(
    input: &Entity<gpui_kit::component::input::TextareaState>,
    state: State,
    hint_shown: bool,
    hovered: bool,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    // 写字区自己那一层滚动：字写多了在卡片里滚，不再把聊天区顶成零。
    // `body_scroll` 归调用方持有（跨帧记住位置），`body_bar` 是滚动条那两位，
    // `on_body_hover` 由调用方用 `cx.listener(...)` 递进来。
    body_scroll: &ScrollHandle,
    body_bar: (bool, bool),
    on_body_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_send: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_stop: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    // 忙时那颗「追问」（Desk-A4 / demo 07：停止旁边并排一颗）。等价于 `Ctrl ⏎`。
    on_follow_up: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    // 输入区**上方**那张 `/` 面板（内置命令 + 技能）。`None` = 不渲染，也不占高度。
    // 由调用方按输入框内容现算好递进来（composer 自己不读输入框、不存状态）。
    slash_panel: Option<AnyElement>,
    // Desk-A7（#86）方案 20：压缩状态卡。与输入卡同宽、同左沿，叠在它上面。
    // `None` = 不画（没选中会话），也不占高度。
    compaction: Option<AnyElement>,
    // 那张卡的几何句柄：设置浮层挂在整窗上时靠它算锚点（跟 `drafts_overlay`
    // 用 `composer_scroll.bounds()` 是同一个道理）。
    compaction_anchor: &ScrollHandle,
    // 工具行的三样注入件 + 长粘贴钩子。见 [`Tools`]。
    //
    // 「草稿历史」为什么不是 demo 里的「右键 composer」：`TextareaState` 自己就把
    // `MouseButton::Right` 接走了（弹它自己的剪切/粘贴菜单，`gpui-base`
    // `input/base/state.rs` 的 `on_mouse_down`），再叠一块我们自己的浮层就是两个菜单
    // 抢同一个右键。所以改工具行一颗图标（见 `decisions.md` 2026-12-04）。
    tools: Tools,
) -> impl IntoElement {
    let dimmed = state.streaming;
    let Tools {
        first_tool,
        draft_tool,
        paste,
    } = tools;
    let Paste { bar: paste_bar, on_paste } = paste;
    let compaction_pad = if compaction.is_some() { t().d(7.) } else { px(0.) };

    div()
        .flex()
        .flex_col()
        .w_full()
        .bg(rgb(well_bg()))
        .relative()
        .pt(t().d(8.))
        .px(t().d(10.))
        .pb(t().d(10.))
        // `/` 面板是**跟着输入框走**的：占位、把卡片往上推，跟微信那种一致。
        .children(slash_panel.map(|p| div().px(t().d(0.)).pb(t().d(6.)).child(p).into_any_element()))
        // 长粘贴选择条（Desk#63）：同一个位置、同一个道理 —— 占位、把卡片往上推，
        // 不遮输入框。紧贴卡片（在 `/` 面板下面），因为它是关于「刚贴进来的字」。
        .children(
            paste_bar.map(|p| div().px(t().d(0.)).pb(t().d(6.)).child(p).into_any_element()),
        )
        // 忙时那一行键位（Desk-A4 / demo 07 的 `.busyline`）：在卡片**外面**、紧贴卡片，
        // 占位不遮挡。它替掉了以前写在卡片里的那句「回车暂不发送」。
        .children(state.streaming.then(|| {
            busy_line(state.follow_up_reason.as_deref()).into_any_element()
        }))
        // Desk-A7（#86）方案 20：压缩卡（demo 的 `.p20`，与输入卡同一组、7px 缝）。
        .children(
            compaction.map(|card| {
                div()
                    .pb(compaction_pad)
                    .child(
                        div()
                            .id("compaction-card-anchor")
                            .track_scroll(compaction_anchor)
                            .child(card),
                    )
                    .into_any_element()
            }),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .w_full()
                .bg(rgb(card_bg()))
                .rounded(t().r(12.))
                // demo 的 box-shadow: 0 1px 3px 黑 8%。
                .shadow(vec![
                    BoxShadow::new(t().d(0.), t().d(1.), hsla(0., 0., 0., 0.08)).blur_radius(t().d(3.)),
                ])
                // demo 的 border: 1px 黑 5%。
                .border(t().d(1.))
                .border_color(rgba(t().p.shadow))
                // `on_hover` 在 `Stateful` 上：先给 id。
                .id("composer-card")
                .on_hover(on_hover)
                // ── 写字区 ──
                .child(
                    div()
                        // `on_hover` 挂在 `Stateful` 上：先给 id。
                        .id("composer-viewport")
                        .relative()
                        .on_hover(on_body_hover)
                        .child(
                            div()
                                .relative()
                                .id("composer-scroll")
                                // 上限约八行：再多就在卡片里滚。以前没有上限，
                                // 粘一段长代码会把聊天区挤到零（真踩过）。
                                .max_h(px(MAX_INPUT_H))
                                .overflow_y_scroll()
                                .track_scroll(body_scroll)
                                .px(t().d(12.))
                                .pt(t().d(10.))
                                .pb(t().d(4.))
                                .child(
                                    Textarea::new(input)
                                        .appearance(false)
                                        .bordered(false)
                                        .text_size(px(TEXT_SIZE))
                                        // 长粘贴在这里被拦下来（Desk#63）：返回 `true`
                                        // = 这次粘贴什么都不插，交给上面的选择条。
                                        .on_paste(move |item, window, cx| {
                                            on_paste(item, window, cx)
                                        }),
                                )
                                .child(hint_layer(hint_shown, hovered, state.can_send)),
                        )
                        .child(crate::app::scrollbar::overlay(
                            "composer-scrollbar",
                            body_scroll,
                            body_bar.0,
                            body_bar.1,
                        )),
                )
                // ── 生成中 / 停止在飞的提示：回车这时不该发出去，得让人知道为什么 ──
                .when(state.streaming || state.stop.locks_input, |el| {
                    let note = if state.stop.locks_input {
                        "停止在飞，输入暂存（Enter 先锁着）"
                    } else {
                        "正在生成，回车暂不发送（可以点「停止」，或者等它说完）"
                    };
                    el.child(
                        div()
                            .px(t().d(12.))
                            .pb(t().d(2.))
                            .text_size(t().fs(11.))
                            .text_color(rgb(gen_hint()))
                            .child(note),
                    )
                })
                // ── 工具行 + 右下角发送 / 停止（都压在卡片内底部） ──
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(t().d(2.))
                        .px(t().d(8.))
                        .pt(t().d(2.))
                        .pb(t().d(8.))
                        .child(
                            // 生成中工具图标整组变淡；声纹和发送/停止不跟着这一组。
                            div()
                                .flex()
                                .items_center()
                                .gap(t().d(2.))
                                .when(dimmed, |el| el.opacity(0.4))
                                .child(first_tool)
                                .child(draft_tool)
                                // 这四颗图标由 `ToolIcon` 一处登记，render 不再手写
                                // 第二份图标名 / id / 禁用理由。
                                .children(ToolIcon::TOOLBAR.iter().copied().map(tool_icon_button)),
                        )
                        // 人话理由填在工具行**原有留白**里：不加行、不改高度/栏宽/图标位置，
                        // 只是把这块原本空着的弹性区间写成一句淡灰提示（窄窗时截掉）。
                        .child(
                            div()
                                .flex_1()
                                .min_w(t().d(0.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .px(t().d(4.))
                                .text_size(t().fs(10.))
                                .text_color(rgb(t().p.faint))
                                .child(disabled_reason_line()),
                        )
                        .child(
                            div()
                                .when(dimmed, |el| el.opacity(0.4))
                                .child(tool_icon_button(ToolIcon::Voice)),
                        )
                        .child({
                            // 键是「发送」还是「停止 / 重试」由 `KeyView::send` 决定
                            // （`stop_state` 一处真相，composer 不再自己看 streaming）。
                            // A4 demo 07 的「追问」并排键保留：忙时两条路（停 / 再追一句）都看得见。
                            let key = state.stop.key.clone();
                            if key.send {
                                action_button(
                                    "composer-send",
                                    key.label,
                                    ActionStyle {
                                        bg: if state.can_send {
                                            send_bg()
                                        } else {
                                            send_bg_idle()
                                        },
                                        fg: if state.can_send {
                                            t().p.panel
                                        } else {
                                            send_text_idle()
                                        },
                                        enabled: state.can_send,
                                        pad_x: 14.,
                                        min_w: 0.,
                                        border: None,
                                        spinner: false,
                                        dim_disabled: false,
                                    },
                                    state.pulse,
                                    on_send,
                                )
                            } else {
                                let (bg, fg, border) = stop_key_style(key.tone);
                                div()
                                    .flex()
                                    .items_center()
                                    // demo 07：停止在左，「追问」隔 5px 并排 —— 忙时两条路
                                    // （停 / 再追一句）都看得见，不用先点开面板。
                                    .child(action_button(
                                        "composer-stop",
                                        key.label,
                                        ActionStyle {
                                            bg,
                                            fg,
                                            enabled: key.enabled,
                                            pad_x: 12.,
                                            min_w: MIN_STOP_W,
                                            border,
                                            spinner: key.spinner,
                                            dim_disabled: true,
                                        },
                                        0,
                                        on_stop,
                                    ))
                                    .children(state.can_follow_up.then(|| {
                                        div().ml(t().d(5.)).child(action_button(
                                            "composer-follow-up",
                                            "追问",
                                            ActionStyle {
                                                bg: send_bg(),
                                                fg: t().p.panel,
                                                enabled: true,
                                                pad_x: 12.,
                                            },
                                            state.pulse,
                                            on_follow_up,
                                        ))
                                    }))
                                    .into_any_element()
                            }
                        }),
                                    },
                                    state.pulse,
                                    on_send,
                                )
                            } else {
                                let (bg, fg, border) = stop_key_style(key.tone);
                                action_button(
                                    "composer-stop",
                                    key.label,
                                    ActionStyle {
                                        bg,
                                        fg,
                                        enabled: key.enabled,
                                        pad_x: 12.,
                                        min_w: MIN_STOP_W,
                                        border,
                                        spinner: key.spinner,
                                        dim_disabled: true,
                                    },
                                    0,
                                    on_stop,
                                )
                            }
                        }),
                )
                // 键下那行小字（demo 方案 11）：回执 ≠ 终态 / 已停止 / 502。
                // 有它才不需要 tooltip 解释「为什么按了没反应」。
                .child(
                    div()
                        .px(t().d(12.))
                        .pb(t().d(7.))
                        .text_size(t().fs(10.))
                        .text_color(rgb(crate::theme::tone_color(state.stop.hint_tone)))
                        .child(state.stop.hint.clone()),
                ),
        )
}

/// 写字区的高度上限（逻辑像素）：约八行 20px 正文 + 上下内边距。
/// 超过就在卡片里滚 —— 不再让输入内容决定整块聊天区的高度。
const MAX_INPUT_H: f32 = 172.;

/// 忙时那一行键位提示（demo 07 的 `.busyline`）。
///
/// `reason = Some(…)` = **followUp 没声明**：`Ctrl Enter` 那颗键帽变灰、后面接引擎原话
/// （理由只从 `capability.rs` 来）。这时回车仍然开面板 —— 面板里那两行灰着写原因，
/// 本机两条照旧能走（判据 1：明确禁用，不悄悄换行为）。
fn busy_line(reason: Option<&str>) -> AnyElement {
    let enabled = reason.is_none();
    div()
        .id("composer-busyline")
        .flex()
        .items_center()
        .gap(t().d(4.))
        .px(t().d(1.))
        .pb(t().d(3.))
        .overflow_hidden()
        .text_size(t().fs(9.5))
        .text_color(rgb(gen_hint()))
        .child("忙时")
        .child(kbd_cap("Enter", true))
        .child("打开投递面板")
        .child(div().text_color(rgb(kbd_text())).child("·"))
        .child(kbd_cap("Ctrl Enter", enabled))
        .child(
            div()
                .min_w(t().d(0.))
                .overflow_hidden()
                .text_ellipsis()
                .child(match reason {
                    Some(reason) => reason.to_string(),
                    None => "追问一条就发".to_string(),
                }),
        )
        .into_any_element()
}

/// 键帽（demo 的 `.kbd`）：细边 + 加粗的下边框、等宽、小一号。
fn kbd_cap(label: &str, enabled: bool) -> AnyElement {
    div()
        .flex_none()
        .px(t().d(3.))
        .rounded(t().r(4.))
        .border_1()
        .border_b(t().d(2.))
        .border_color(rgb(if enabled {
            t().p.line_strong
        } else {
            t().p.disabled
        }))
        .bg(rgb(t().p.panel))
        .text_size(t().fs(10.))
        .text_color(if enabled {
            rgb(t().p.text_2)
        } else {
            rgb(t().p.disabled)
        })
        .when(!t().mono.is_empty(), |el| el.font_family(t().mono))
        .child(label.to_string())
        .into_any_element()
}

/// 键帽之间那个分隔点（demo 的 `--faint`）。
fn kbd_text() -> u32 {
    t().p.faint
}

/// 那行悬停提示字。
///
/// `shown` = 元素在不在场（含淡出那 250ms）；`hovered` 决定淡入还是淡出；
/// 输入框里有字就不该再叠一行提示（`can_send` 一旦 true 直接撤，不用等淡出 ——
/// 文字已经盖住那个位置了）。
fn hint_layer(shown: bool, hovered: bool, can_send: bool) -> AnyElement {
    if !shown || can_send {
        return div().into_any_element();
    }
    div()
        .absolute()
        // 写字区容器 pt(10)/px(12)，而 Textarea 组件自带内边距（Size=Medium：上下 8px、
        // 左右 10px），输入文字实际在 (12+10, 10+8)。hint 要跟输入文字**精确重叠**，
        // 就把这层内边距补上；行高用组件的 20px。
        .top(t().d(18.))
        .left(t().d(22.))
        .right(t().d(12.))
        .text_size(px(TEXT_SIZE))
        .line_height(px(LINE_HEIGHT))
        .text_color(rgb(hint_text()))
        // id 里带 in/out：动画只在 id 变化时重播，带方向才会「进来淡入、出去淡出」。
        .with_animation(
            ElementId::Name(format!("composer-hint-{}", if hovered { "in" } else { "out" }).into()),
            Animation::new(FADE),
            move |el, t| el.opacity(if hovered { t } else { 1. - t }),
        )
        .child("Enter 发送 · Shift+Enter 换行")
        .into_any_element()
}

/// 工具行的图标登记表（**生产代码**：render 从这里派生，测试也遍历它）。
/// 最左边那颗「对话设置」是调用方递进来的真按钮，不在这里。
/// 引擎还没有这些功能：五颗图标（四颗在工具组 + 右侧声纹）一律灰、不挂 `on_click`、
/// 不画可点光标；「永远不可用 + 理由」由 `icon_disabled_reason()` 一处表达。
/// 有 handler 的入口只有发送 / 停止 / 设置，分别是 `action_button` / 调用方。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolIcon {
    /// 工具组第一颗（沿用 demo 的六边形）。
    More,
    File,
    Screenshot,
    /// 工具组最后一颗（麦克风）。
    Mic,
    /// 右侧声纹（28×26，不是蓝圆）。
    Voice,
}

impl ToolIcon {
    /// 工具组里的四颗；`Voice` 单独摆在右侧，尺寸不同。
    pub(crate) const TOOLBAR: &'static [ToolIcon] = &[
        ToolIcon::More, ToolIcon::File, ToolIcon::Screenshot, ToolIcon::Mic,
    ];
    /// 全表：render 与测试共用这一份，新增变体必须同时给出理由。
    /// 非 test 构建里只由测试消费，故显式标注，免得给 clippy 基线添一条。
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) const ALL: &'static [ToolIcon] = &[
        ToolIcon::More, ToolIcon::File, ToolIcon::Screenshot, ToolIcon::Mic, ToolIcon::Voice,
    ];

    fn glyph(self) -> IconName {
        match self {
            ToolIcon::More => IconName::Hexagon,
            ToolIcon::File => IconName::Folder,
            ToolIcon::Screenshot => IconName::Scissors,
            ToolIcon::Mic => IconName::Mic,
            ToolIcon::Voice => IconName::AudioLines,
        }
    }

    fn with_caret(self) -> bool {
        matches!(self, ToolIcon::Screenshot)
    }

    fn element_id(self) -> ElementId {
        let id = if matches!(self, ToolIcon::Voice) {
            "tool-voice".to_string()
        } else {
            format!("tool-{:?}", self.glyph())
        };
        ElementId::Name(id.into())
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn icon_disabled_reason(icon: ToolIcon) -> &'static str {
    match icon {
        ToolIcon::More => "更多：引擎没有这个功能",
        ToolIcon::File => "文件：引擎没有这个功能",
        ToolIcon::Screenshot => "截图：引擎没有这个功能",
        ToolIcon::Mic | ToolIcon::Voice => "语音输入：引擎没有这个功能",
    }
}

/// 那一行人话理由。禁用图标不骗点击，理由就常驻写在这里，
/// 不需要 tooltip 也不需要新建控件（版式不动）。
pub(crate) fn disabled_reason_line() -> &'static str {
    "表情 / 更多 / 文件 / 截图 / 语音：引擎暂不支持，按钮已禁用"
}

/// 颜色和尺寸必须自己给：直接 `.child(IconName::X)` 时用的是**窗口默认文字样式**
/// （本项目里是白字），压在浅色卡片上就完全看不见 —— 第一次画就是这么踩的。
///
/// 这个函数是**禁用图标唯一的渲染入口**：不接 handler、不画可点光标，
/// 所以永远不可能出现「表里说禁用、render 里却偷偷挂了 on_click」的图标。
fn tool_icon_button(icon: ToolIcon) -> impl IntoElement {
    let glyph = icon.glyph();
    div()
        .flex()
        .items_center()
        .justify_center()
        .when(icon.with_caret(), |el| el.w(t().d(34.)))
        .when(!icon.with_caret(), |el| el.w(t().d(28.)))
        .h(if matches!(icon, ToolIcon::Voice) { t().d(26.) } else { t().d(28.) })
        .when(matches!(icon, ToolIcon::Voice), |el| el.mr(t().d(6.)))
        .id(icon.element_id())
        .opacity(0.55)
        .child(Icon::new(glyph).text_color(rgb(t().p.disabled)).size(t().d(18.)))
        // 剪刀那颗：demo 里它比别的图标宽（34px），剪刀右边跟着一个小 ⌄。
        .when(icon.with_caret(), |el| {
            el.child(
                Icon::new(IconName::ChevronDown)
                    .text_color(rgb(t().p.disabled))
                    .size(t().d(10.)),
            )
        })
}
/// 底行按钮的样式。发送 / 停止两颗只在这四项上不同 —— 打包成一个结构
/// 是为了不把 `action_button` 撑成八个参数（clippy 的 `too_many_arguments`）。
struct ActionStyle {
    bg: u32,
    fg: u32,
    enabled: bool,
    pad_x: f32,
    /// 最小宽度（demo 方案 11：停止键 ≥ 104px，发送键沿用原尺寸 = 0）。
    min_w: f32,
    /// 描边色（停止键的 warn / 默认态要一圈边；`None` = 不画）。
    border: Option<u32>,
    /// 键上那颗细 spinner（只有「停止中」转）。
    spinner: bool,
    /// 灰态降一点不透明度（demo 的 `.p11-key[disabled] { opacity: .85 }`）。
    /// 只在停止键上开：发送键的灰态已有自己的色槽，再叠透明度会发脏。
    dim_disabled: bool,
}

/// 底行按钮。用 `div` 手搓而不是 `Button`：这里的尺寸/圆角/四态色值都是
/// 微信的，套组件反而要一层层覆盖样式。`pad_x` 是左右内边距（发送 14、停止 12，
/// 跟 demo 对齐）。
///
/// `pulse` 是静默重试的第几次（0 = 不脉冲）。脉冲照 demo 04-B：**一次短闪**，
/// 底色沿 `warn` 上下走一遍（0.5s，35% 处最亮），不是循环动画。
fn action_button(
    id: &'static str,
    label: String,
    style: ActionStyle,
    pulse: u32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let ActionStyle {
        bg,
        fg,
        enabled,
        pad_x,
        min_w,
        border,
        spinner,
        dim_disabled,
    } = style;
    let base = div()
        .flex()
        .items_center()
        .justify_center()
        .gap(t().d(5.))
        .h(t().d(26.))
        .px(px(pad_x))
        .when(min_w > 0., |el| el.min_w(px(min_w)))
        .rounded(t().r(4.))
        .bg(rgb(bg))
        .when_some(border, |el, border| {
            el.border(t().d(1.)).border_color(rgb(border))
        })
        .text_size(t().fs(12.5))
        .text_color(rgb(fg))
        .when(!enabled && dim_disabled, |el| el.opacity(0.85))
        .id(ElementId::Name(id.into()))
        // 灰态**不挂** on_click：请求中 / 收尾中再点是噪音，键盘 Action 也走同一道门
        // （`stop_generation` 里 `stop.begin()` 返回 false）。demo 判据 9。
        .when(enabled, |el| el.cursor_pointer().on_click(on_click))
        .when(spinner, |el| el.child(busy_spinner(fg)))
        .child(label);
    if pulse == 0 {
        return base.into_any_element();
    }
    // id 里带第几次：重试一次换一个 id，动画才重播（同 id 的第二帧不会重头开始）。
    let warn = t().p.warn;
    base.with_animation(
        ElementId::Name(format!("composer-pulse-{id}-{pulse}").into()),
        Animation::new(std::time::Duration::from_millis(500)).with_easing(ease_out_quint()),
        move |el, delta| el.bg(rgb(pulse_color(bg, warn, pulse_curve(delta)))),
    )
    .into_any_element()
}

/// 请求中那颗细 spinner（demo 方案 11 的 `.p11-spin`）。
///
/// GPUI 这一版没有 `transform: rotate`，所以用 900ms 的透明度脉冲表达「在转」；
/// 静态的圆环会被误读成「卡住了」。收尾中（Settling）**不转** —— 那时在等引擎，
/// 不是本机在做事（demo 判据 `spinner-off-in-settling`）。
fn busy_spinner(color: u32) -> AnyElement {
    div()
        .w(t().d(9.))
        .h(t().d(9.))
        .flex_none()
        .rounded_full()
        .border(t().d(1.4))
        .border_color(rgb(color))
        .with_animation(
            ElementId::Name("composer-stop-spinner".into()),
            Animation::new(std::time::Duration::from_millis(900)).repeat(),
            |el, delta| el.opacity(0.35 + 0.65 * pulse_curve(delta)),
        )
        .into_any_element()
}

/// 脉冲的强度曲线：0 → 1（35%）→ 0。照 demo 04-B 那三帧关键帧
/// （`0%{1} 35%{warn/0.92} 100%{1}`），只是这里用颜色强度表达。
pub(crate) fn pulse_curve(delta: f32) -> f32 {
    let peak = 0.35;
    if delta < peak {
        delta / peak
    } else {
        (1. - delta) / (1. - peak)
    }
}

/// 两色线性插值（**纯函数**，单测钉住）：`k = 0` 原色、`k = 1` 目标色。
pub(crate) fn pulse_color(from: u32, to: u32, k: f32) -> u32 {
    let k = k.clamp(0., 1.);
    let mix = |shift: u32| {
        let a = ((from >> shift) & 0xFF) as f32;
        let b = ((to >> shift) & 0xFF) as f32;
        ((a + (b - a) * k).round() as u32 & 0xFF) << shift
    };
    mix(16) | mix(8) | mix(0)
}

#[cfg(test)]
mod tests {
    // 不 `use super::*`：gpui 的重导出宏在测试 mod 里再展开一层会撞递归上限。
    use super::{ToolIcon, icon_disabled_reason, pulse_color, pulse_curve};

    /// Desk#61（demo 04-B）：脉冲是一次**短闪**——0 开始、35% 最亮、1 结束回到原色。
    /// 钉住这三帧：它是「重试了」的唯一视觉信号，闪两下或闪不停都是 bug。
    #[test]
    fn pulse_curve_starts_and_ends_at_rest_and_peaks_at_35_percent() {
        assert_eq!(pulse_curve(0.), 0.);
        assert_eq!(pulse_curve(0.35), 1.);
        assert_eq!(pulse_curve(1.), 0.);
        // 中途单调：前半段只升、后半段只降（不能闪回来）。
        assert!(pulse_curve(0.1) < pulse_curve(0.2));
        assert!(pulse_curve(0.5) > pulse_curve(0.8));
    }

    /// 底色插值：k=0 是原色、k=1 是警告色，中间按通道线性走，不溢出。
    #[test]
    fn pulse_color_walks_from_the_button_colour_to_the_warning_colour() {
        let accent = 0x07c160;
        let warn = 0xf0a020;
        assert_eq!(pulse_color(accent, warn, 0.), accent);
        assert_eq!(pulse_color(accent, warn, 1.), warn);
        // k 落在 0..1 之外也只会夹在原色/警告色之间，不会出现负色值。
        assert_eq!(pulse_color(accent, warn, -1.), accent);
        assert_eq!(pulse_color(accent, warn, 2.), warn);
        let mid = pulse_color(accent, warn, 0.5);
        // 7 与 240 的中点是 123.5：允许四舍五入的一格误差，别把断言写成抄实现。
        assert!((mid >> 16 & 0xFF).abs_diff((0x07 + 0xf0) / 2) <= 1, "{mid:#08x}");
    }

    /// Desk#63（demo 08-B）：长粘贴必须**真**被拦在输入框外，选择条必须**真**画出来。
    ///
    /// GPUI 元素树没有 headless 测试缝，这里钉源码里的接线（和 #15 的工具图标同一个手法）：
    /// - `Textarea` 上少了 `.on_paste` ⇒ 6000 字直接落进输入框，选择条永远不出现；
    /// - 少了 `paste_bar` 那个 `children` ⇒ 粘贴被吃掉、文字却不见了（比不拦更糟）；
    /// - `composer.rs` 自己出现阈值常量 ⇒ 判定被拆成两份，两边会漂。
    #[test]
    fn long_paste_is_intercepted_and_its_bar_is_rendered() {
        let src = include_str!("composer.rs");
        let textarea = src
            .split("Textarea::new(input)")
            .nth(1)
            .expect("输入框在")
            .split(".child(hint_layer")
            .next()
            .expect("输入框那段有界");
        assert!(
            textarea.contains(".on_paste("),
            "Textarea 上没挂 on_paste：长粘贴拦不住"
        );
        assert!(
            src.contains(".children(\n            paste_bar.map("),
            "选择条没画：粘贴被吃掉会变成“字没了”"
        );
        // 阈值 / 估算的判定只在 `attachments.rs` 一份（断言串自己拆开拼，
        // 否则会命中这条测试自己的源码 —— 哨兵自指坑）。
        let threshold_fn = ["should", "_ask"].concat();
        assert!(!src.contains(&threshold_fn), "composer 不该自己判阈值");
        let threshold_num = ["20", "00"].concat();
        assert!(!src.contains(&threshold_num), "阈值常量在 attachments.rs");
    }

    /// #15 判据 1/5：这张表是**生产代码里的表**，render 从它派生。
    /// 每一颗禁用图标都必须有非空理由且没有 handler；可点的只有发送 / 停止 / 设置。
    /// 往表里加一颗却忘了理由 → 红；把 render 改成手写新图标 → 绑定检查红；
    /// 删掉发送 / 停止的 on_click → 绑定检查红。
    #[test]
    fn every_rendered_tool_icon_is_disabled_with_a_reason() {
        assert_eq!(ToolIcon::ALL.len(), 5);
        assert_eq!(ToolIcon::TOOLBAR.len(), 4);
        for icon in ToolIcon::ALL {
            let reason = icon_disabled_reason(*icon);
            assert!(
                reason.contains("引擎没有这个功能"),
                "{icon:?} 没有明确的禁用理由：{reason}"
            );
        }
        assert_eq!(
            icon_disabled_reason(ToolIcon::Voice),
            "语音输入：引擎没有这个功能"
        );
        assert!(icon_disabled_reason(ToolIcon::Screenshot).contains("截图"));

        // 绑定：render 必须遍历这张表，且唯一入口 `tool_icon_button` 不接 handler。
        // GPUI 元素树没有 headless 测试缝，这里钉住源码里的调用关系（和 #12 归档门同法）。
        let src = include_str!("composer.rs");
        assert!(
            src.contains("ToolIcon::TOOLBAR.iter().copied().map(tool_icon_button)"),
            "render 不再从 ToolIcon 派生图标"
        );
        assert!(
            src.contains("tool_icon_button(ToolIcon::Voice)"),
            "右侧声纹不再从 ToolIcon 派生"
        );
        let helper = src
            .split("fn tool_icon_button(icon: ToolIcon)")
            .nth(1)
            .expect("禁用图标有唯一渲染入口")
            .split("\n}")
            .next()
            .expect("函数体闭合");
        assert!(!helper.contains("on_click"), "禁用图标挂了 on_click");
        assert!(!helper.contains("cursor_pointer"), "禁用图标画了可点光标");

        // 可点的只有发送 / 停止（这里）和设置（调用方递进来的 first_tool）。
        // `action_button` 唯一接 handler 的入口就是这个参数；把它换成空闭包 = 删 handler。
        // 断言字符串自己拆开拼，免得和源码里的调用点互相命中（哨兵自指坑）。
        let send_needle = ["on_", "send,"].concat();
        let stop_needle = ["on_", "stop,"].concat();
        assert!(src.contains(&send_needle), "发送按钮没有 handler");
        assert!(src.contains(&stop_needle), "停止按钮没有 handler");
        assert!(src.contains(".child(first_tool)"), "设置按钮没接到调用方 handler");
        assert_eq!(
            super::disabled_reason_line(),
            "表情 / 更多 / 文件 / 截图 / 语音：引擎暂不支持，按钮已禁用"
        );
    }

    /// Desk-A4（demo 07）：忙时那行键位提示 + 「追问」那颗都在，
    /// 且追问确实有 handler；能力理由不在这里编（串从调用方递进来）。
    #[test]
    fn busy_line_and_follow_up_button_are_wired() {
        let src = include_str!("composer.rs");
        // 断言串自己拆开拼，别跟源码里的调用点互相命中（哨兵自指坑）。
        let follow_needle = ["on_", "follow_up,"].concat();
        assert!(src.contains(&follow_needle), "忙时「追问」没有 handler");
        let call_needle = ["busy_", "line(state.follow_up_reason"].concat();
        assert!(src.contains(&call_needle), "忙时键位提示没接入 render");
        let follow_gate = ["can_", "follow_up"].concat();
        assert!(src.contains(&follow_gate), "追问没跟能力门走");
        // 理由只从 `capability.rs` 出：composer 不许自己拼能力名 / 理由。
        let steer_needle = ["features", ".steer"].concat();
        assert!(!src.contains(&steer_needle), "composer 不该自己拼能力名");
        let reason_needle = ["服务端", "未声明"].concat();
        assert!(!src.contains(&reason_needle), "composer 不该自己编理由");
    }
}
