//! 会话内跳转目录 + 历史抽屉的**渲染层**。
//!
//! 规矩（照面板块那条左列）：目录是**目录，不是清单** —— 不产生状态、不存盘、
//! 不写回引擎。数据源只有 `entries`（`GET /v1/entries`）和引擎 SSE 快照里的时间戳。
//!
//! 布局：会话列表 280px 不动 → 目录列 240px → 聊天区。
//! 抽屉只盖聊天区，**不盖目录列**：抽屉开着时目录仍然指向抽屉里的全量正文。

// 主题接线：所有硬编码色 / 尺寸都走这里。`t()` 取的是 `Desktop::render`
// 每帧从 `ActiveSkin` 拍下来的帧内快照，不是第二个真相。
fn t() -> crate::theme::Skin {
    crate::theme::cur()
}

use std::collections::{HashMap, HashSet};

use gpui_kit::component::hover_card::HoverCard;
// 目录列收起 / 再打开的两颗键（`Icon::new` + lucide 的左右箭头）。
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use nous_engine::types::Entry;

use crate::history::BoundaryKind;
use crate::session_nav::{
    GrayCause, NavDay, NavRound, answer_preview, build_nav, main_from, main_from_floor, one_line,
};

pub(crate) const NAV_W: f32 = 240.;
const DRAWER_W: f32 = 0.86;
/// 原 `DAY_MUTED = 0x9a9a9a`；由 muted 这个语义槽接管。
fn day_muted() -> u32 {
    t().p.muted
}
/// 原 `SOFT_GREEN = 0xe8f6ec`；由 accent_soft 这个语义槽接管。
fn soft_green() -> u32 {
    t().p.accent_soft
}

/// 目录 + 抽屉的全部状态。都是**纯内存**的「我眼下看到哪」，不是事实。
#[derive(Default)]
pub struct SessionNav {
    /// 「全部」还是「只显示主视图里有的」。用户拍板：**全部**。
    /// 目录的职责是让你看见「这趟聊了什么」，跟着主视图缩反而失去意义。
    /// 真要改成只显示最近，就是 `groups().filter(r.entry_index >= from)` 一处的事。
    pub scope_all: bool,
    /// 主视图从哪个 entry 开始。默认 `main_from(entries.len())`。
    /// 点抽屉里的「把这一轮加载进主视图」会往前提，顶栏给「收起」。
    pub main_from: Option<usize>,
    /// Desk-A10（#89）判据 5：活跃 run 的起点。KEEP=12 只裁旧轮，
    /// **不许把正在跑的那一轮截掉**（滚动 / 目录跳转仍按真实下标算）。
    pub floor: Option<usize>,
    /// 抽屉开着吗。
    pub drawer_open: bool,
    /// 折叠着的日期组（key 是 `NavDay.label`）。
    pub closed: HashSet<String>,
    /// 正文滚到哪，当前日期组就自动摊开（顶栏「自动展开」开关）。
    /// 关掉后 `reveal()` 不再动 `closed`，手动折的组不会被滚动冲掉。
    pub auto_reveal: bool,
    /// 目录行的悬停浮窗（顶栏「悬停预览」开关）。
    /// 关掉后 `nav_row` 直接画裸行，不挂 `HoverCard`。
    pub hover_preview: bool,
    /// 当前高亮的是第几轮。
    pub current: usize,
    /// 目录列自己的滚动句柄（跟随高亮时让它别跑出视口）。
    pub nav_scroll: ScrollHandle,
    /// 抽屉里全量正文的滚动句柄。
    pub drawer_scroll: ScrollHandle,
    /// 上次关抽屉时滚到哪儿（`offset().y`，往下滚是负数）。
    /// 抽屉卸下再挂回来时句柄里的 item 尺寸全过期，所以要自己记一份：
    /// 「看了一半 -> 出去 -> 再进来」不该回到顶部。
    pub drawer_offset_y: f32,
    /// SSE 首帧带来的 entry 时间戳：id → epoch ms。
    pub times: HashMap<String, i64>,
}

impl SessionNav {
    pub fn new() -> Self {
        Self {
            scope_all: true,
            auto_reveal: true,
            hover_preview: true,
            ..Default::default()
        }
    }

    pub fn toggle_auto_reveal(&mut self) {
        self.auto_reveal = !self.auto_reveal;
    }

    pub fn toggle_hover_preview(&mut self) {
        self.hover_preview = !self.hover_preview;
    }

    /// 换会话：抽屉收起、折叠清空、时间清掉（等新会话的快照）。
    pub fn reset(&mut self) {
        self.main_from = None;
        self.floor = None;
        self.drawer_open = false;
        self.closed.clear();
        self.current = 0;
        self.times.clear();
        self.drawer_scroll = ScrollHandle::new();
        self.drawer_offset_y = 0.;
    }

    pub fn from_of(&self, len: usize) -> usize {
        let base = self.main_from.unwrap_or_else(|| main_from(len));
        main_from_floor(len, self.floor).min(base)
    }

    pub fn is_short(&self, len: usize) -> bool {
        self.from_of(len) == main_from(len)
    }

    /// `context_start` = 引擎 `snapshot.context.startEntryId`（`None` = 没 reset /
    /// compaction 过）。目录用它标「起点之前」的灰段；条目级排除从每条 entry 的
    /// `contextExcluded` 读 —— 两件事分开（#94）。
    pub fn groups(
        &self,
        entries: &[Entry],
        read_at: Option<i64>,
        has_unread: bool,
        context_start: Option<i64>,
    ) -> Vec<NavDay> {
        let all = build_nav(entries, &self.times, read_at, has_unread, context_start);
        if self.scope_all {
            return all;
        }
        let from = self.from_of(entries.len());
        all.into_iter()
            .filter_map(|mut g| {
                g.rounds.retain(|r| r.entry_index >= from);
                (!g.rounds.is_empty()).then_some(g)
            })
            .collect()
    }

    /// 跟随高亮：正文滚到哪，当前那组自动摊开（J 里补掉 H 的那个坑）。
    pub fn reveal(&mut self, group: &str) {
        if !self.auto_reveal {
            return;
        }
        self.closed.remove(group);
    }
}

/// 「折叠旧组」要折哪些组：除最后一组（当前日期）外，**还跳过当前高亮所在的组**。
/// 不跳过的话，正文正停在旧组时一点「折叠旧组」，紧跟着的 `nav_spy` 又把它摊开，
/// 看起来就像按钮没反应。
pub fn fold_targets(groups: &[NavDay], current_label: Option<&str>) -> Vec<String> {
    groups
        .iter()
        .take(groups.len().saturating_sub(1))
        .filter(|g| Some(g.label.as_str()) != current_label)
        .map(|g| g.label.clone())
        .collect()
}

/// 目录整列。`entries` 用来算每行的浮窗摘要（回答首行）。
///
/// Desk-A6R3（#95）：`ctxedit` / `ctx_map` / `gate` / `busy_pill` 是勾选模式那一层 ——
/// 全由调用方现算现传，这里不自己另算灰态（不存第二份排除表）。
#[allow(clippy::too_many_arguments)]
pub fn nav_column(
    entries: &[Entry],
    groups: &[NavDay],
    nav: &SessionNav,
    main_from: usize,
    _drawer_open: bool,
    bar: (bool, bool),
    ctxedit: &crate::context_edit::ContextEdit,
    ctx_map: &crate::context_edit::Map,
    gate: Option<String>,
    busy_pill: Option<AnyElement>,
    cx: &mut Context<crate::app::Desktop>,
) -> AnyElement {
    let total: usize = groups.iter().map(|g| g.rounds.len()).sum();
    let previews: HashMap<usize, String> = groups
        .iter()
        .flat_map(|g| g.rounds.iter())
        .filter_map(|r| preview_text(entries, groups, r.index).map(|p| (r.index, p)))
        .collect();
    let list =
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(t().d(0.))
            .id("nav-scroll")
            .overflow_y_scroll()
            .track_scroll(&nav.nav_scroll)
            .px(t().d(6.))
            .py(t().d(8.))
            .children(groups.iter().enumerate().map(|(gi, g)| {
                day_group(
                    gi,
                    g,
                    groups,
                    &previews,
                    nav,
                    main_from,
                    ctxedit,
                    ctx_map,
                    gate.as_deref(),
                    cx,
                )
            }));

    div()
        .flex()
        .flex_col()
        .w(px(NAV_W))
        .h_full()
        .flex_none()
        .bg(rgb(t().p.panel_alt))
        .border_r_1()
        .border_color(rgb(t().p.line_soft))
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(6.))
                .px(t().d(12.))
                .py(t().d(8.))
                .border_b_1()
                .border_color(rgb(t().p.line_soft))
                .child(
                    div()
                        .text_size(t().fs(11.5))
                        .text_color(rgb(t().p.text_2))
                        .child("你问过的"),
                )
                .child(
                    div()
                        .text_size(t().fs(11.))
                        .text_color(rgb(day_muted()))
                        .child(format!("按天 · {total} 条")),
                )
                // `‹` 推到右端：收起键在它收的那一列头上（demo 方案 1）。
                .child(div().flex_1())
                .child(fold_button(cx)),
        )
        .child(nav_toggles(nav, ctxedit, gate.as_deref(), cx))
        .child(
            div()
                // `on_hover` 挂在 `Stateful` 上：先给 id。
                .id("nav-viewport")
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(t().d(0.))
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    this.bar_hover(crate::app::Bar::Nav, *hovered, cx)
                }))
                .child(list)
                .child(crate::app::scrollbar::overlay(
                    "nav-scrollbar",
                    &nav.nav_scroll,
                    bar.0,
                    bar.1,
                )),
        )
        // Desk-A6R3（#95）：勾选模式底部批量条（方案 01 的那一行）。
        .when(ctxedit.picking.on, |el| {
            el.child(batch_bar(ctxedit, gate.as_deref(), busy_pill, cx))
        })
        .into_any_element()
}

/// 目录顶上的状态开关。Desk-A6R3（#95）：第四颗「选择」进勾选模式 —— 能力门
/// 关着时不挂点击（`gate` 有理由就是灰的，理由由 `disabled_reason` 出）。
fn nav_toggles(
    nav: &SessionNav,
    ctxedit: &crate::context_edit::ContextEdit,
    gate: Option<&str>,
    cx: &mut Context<crate::app::Desktop>,
) -> AnyElement {
    let fold_on = !nav.closed.is_empty();
    div()
        .flex()
        .flex_wrap()
        .gap(t().d(5.))
        .px(t().d(8.))
        .py(t().d(6.))
        .border_b_1()
        .border_color(rgb(t().p.line_soft))
        .child(toggle(
            "折叠旧组",
            fold_on,
            cx.listener(|this, _: &ClickEvent, _, cx| {
                this.nav_toggle_fold(cx);
            }),
        ))
        .child(toggle(
            "自动展开",
            nav.auto_reveal,
            cx.listener(|this, _: &ClickEvent, _, cx| {
                this.nav.toggle_auto_reveal();
                cx.notify();
            }),
        ))
        .child(toggle(
            "悬停预览",
            nav.hover_preview,
            cx.listener(|this, _: &ClickEvent, _, cx| {
                this.nav.toggle_hover_preview();
                cx.notify();
            }),
        ))
        // 勾选模式：能力门关着时这颗不挂点击（点击也进不了 `context_act`，
        // 但 UI 层先不骗人去点）。
        .child(match gate {
            Some(_) => dim_toggle("选择", ctxedit.picking.on),
            None => toggle(
                "选择",
                ctxedit.picking.on,
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.context_act(crate::context_edit::Act::Picking, cx);
                }),
            ),
        })
        .into_any_element()
}

/// 能力门关着的那颗：不挂点击、灰着；理由不印在这里（点不动的入口没话说，
/// 理由由 `/context` 命令面板与尝试发请求时那句提示出）。
fn dim_toggle(label: &str, on: bool) -> AnyElement {
    div()
        .id(ElementId::Name(format!("nav-toggle-dim-{label}").into()))
        .flex_none()
        .px(t().d(6.))
        .py(t().d(2.))
        .rounded(t().r(10.))
        .border_1()
        .border_color(rgb(t().p.line_soft))
        .bg(rgb(t().p.disabled))
        .text_size(t().fs(10.5))
        .text_color(rgb(t().p.faint))
        .child(if on { format!("{label} · ⏸") } else { label.to_string() })
        .into_any_element()
}

/// Desk-A6R3（#95）：勾选模式底部批量条（方案 01）。
///
/// 忙提示 / 能力门理由都印在这里 —— 点下去之前先说清后果；`inflight` 时
/// 按钮灰着（一次只发一个）。
fn batch_bar(
    ctxedit: &crate::context_edit::ContextEdit,
    gate: Option<&str>,
    busy_pill: Option<AnyElement>,
    cx: &mut Context<crate::app::Desktop>,
) -> AnyElement {
    let n = ctxedit.picking.len();
    let blocked = gate.is_some() || ctxedit.inflight;
    let act_exclude =
        cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.context_act(crate::context_edit::Act::ExcludeSelected, cx)
        });
    let act_restore =
        cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.context_act(crate::context_edit::Act::RestoreSelected, cx)
        });
    let act_clear =
        cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.context_act(crate::context_edit::Act::Clear, cx)
        });
    div()
        .flex()
        .flex_col()
        .gap(t().d(4.))
        .px(t().d(8.))
        .py(t().d(6.))
        .border_t_1()
        .border_color(rgb(t().p.line_soft))
        .bg(rgb(t().p.panel))
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(6.))
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.muted))
                .child(format!("已勾 {n} 条"))
                .children(busy_pill)
                .when_some(gate, |el, reason| {
                    el.child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(rgb(t().p.faint))
                            .child(reason.to_string()),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .gap(t().d(5.))
                .child(batch_btn("⊘ 排除所选", blocked, act_exclude))
                .child(batch_btn("↺ 恢复所选", blocked, act_restore))
                .child(batch_btn("退出", false, act_clear)),
        )
        .into_any_element()
}

fn batch_btn(
    label: &str,
    blocked: bool,
    action: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(ElementId::Name(format!("ctx-batch-{label}").into()))
        .flex_1()
        .flex()
        .justify_center()
        .px(t().d(6.))
        .py(t().d(3.))
        .rounded(t().r(4.))
        .border_1()
        .border_color(rgb(if blocked {
            t().p.line_soft
        } else {
            t().p.accent_soft
        }))
        .bg(rgb(if blocked { t().p.disabled } else { t().p.panel }))
        .text_size(t().fs(10.5))
        .text_color(rgb(if blocked { t().p.faint } else { t().p.accent_fg }))
        .when(!blocked, |el| {
            el.cursor_pointer().hover(|el| el.bg(rgb(t().p.hover)))
        })
        .when(!blocked, |el| el.on_click(action))
        .child(label.to_string())
        .into_any_element()
}

fn toggle(
    label: &str,
    on: bool,
    action: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(ElementId::Name(format!("nav-toggle-{label}").into()))
        .flex_none()
        .px(t().d(6.))
        .py(t().d(2.))
        .rounded(t().r(10.))
        .border_1()
        .border_color(rgb(if on {
            t().p.accent_soft
        } else {
            t().p.line_soft
        }))
        .bg(rgb(if on { soft_green() } else { t().p.panel }))
        .text_size(t().fs(10.5))
        .text_color(rgb(if on { t().p.accent_fg } else { t().p.muted }))
        .cursor_pointer()
        .hover(|el| {
            el.bg(rgb(if on {
                t().p.accent_soft_hover
            } else {
                t().p.hover
            }))
        })
        .on_click(action)
        .child(label.to_string())
        .into_any_element()
}

/// 一个日期组。
fn day_group(
    gi: usize,
    g: &NavDay,
    groups: &[NavDay],
    previews: &HashMap<usize, String>,
    nav: &SessionNav,
    main_from: usize,
    ctxedit: &crate::context_edit::ContextEdit,
    ctx_map: &crate::context_edit::Map,
    gate: Option<&str>,
    cx: &mut Context<crate::app::Desktop>,
) -> AnyElement {
    let closed = nav.closed.contains(&g.label);
    let label = g.label.clone();
    let count = g.rounds.len();
    div()
        .flex()
        .flex_col()
        .mb(t().d(4.))
        .child(
            div()
                .id(ElementId::Name(format!("nav-group-{gi}").into()))
                .flex()
                .items_center()
                .gap(t().d(6.))
                .w_full()
                .px(t().d(8.))
                .py(t().d(6.))
                .rounded(t().r(4.))
                .cursor_pointer()
                .hover(|el| el.bg(rgb(t().p.hover)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.nav_toggle_group(label.clone(), cx);
                }))
                .child(
                    div()
                        .text_size(t().fs(10.))
                        .text_color(rgb(day_muted()))
                        .child(if closed { "▸" } else { "▾" }),
                )
                .child(
                    div()
                        .text_size(t().fs(11.5))
                        .text_color(rgb(day_muted()))
                        .child(g.label.clone()),
                )
                .child(
                    div()
                        .ml_auto()
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.faint))
                        .child(count.to_string()),
                ),
        )
        .when(!closed, |el| {
            el.children(g.rounds.iter().map(|r| {
                nav_row(
                    r,
                    g,
                    groups,
                    &previews,
                    nav,
                    main_from,
                    ctxedit,
                    ctx_map,
                    gate,
                    cx,
                )
            }))
        })
        .into_any_element()
}


/// 目录一行：**两行账本**（Desk-A10 / #101「目录账本」）＋ 挑选式上下文管理
/// （Desk-A6R3 / #95）。
///
/// 第一行 = 序号（勾选模式下换勾选框）＋ 问题（截断）＋ 未读红点；
/// 第二行 = 边界 / 续跑 / 段数 / 工具 / 写 计数 chip ＋ 灰因 ＋ ⊘/↺ 行内动作 ＋ 时刻。
/// 点行：勾选模式 = 勾 / 取消这一轮，否则 = 跳转。悬停浮窗照旧挂在整行上。
#[allow(clippy::too_many_arguments)]
fn nav_row(
    r: &NavRound,
    g: &NavDay,
    _groups: &[NavDay],
    previews: &HashMap<usize, String>,
    nav: &SessionNav,
    main_from: usize,
    ctxedit: &crate::context_edit::ContextEdit,
    ctx_map: &crate::context_edit::Map,
    gate: Option<&str>,
    cx: &mut Context<crate::app::Desktop>,
) -> AnyElement {
    let current = nav.current;
    let drawer_open = nav.drawer_open;
    let hover_preview = nav.hover_preview;
    let on = r.index == current;
    let old = r.entry_index < main_from && !drawer_open;
    let idx = r.index;
    let label = g.label.clone();

    let unread = marks(r);
    let chips = chips(r);
    let at = at_hhmm(r.at);

    // 勾选模式：序号位换成勾选框，点行 = 勾 / 取消这一轮（不再跳转）。
    let picking = ctxedit.picking.on;
    let checked = ctx_map
        .rounds
        .get(&idx)
        .map(|ids| ids.all.iter().any(|id| ctxedit.picking.selected.contains(id)))
        .unwrap_or(false);

    // 常态（没勾选）的行内动作：⊘ 单删这一轮；整轮被排除时给 ↺。
    // 能力门关着时不挂点击（`gate` 有理由就是灰点，点不动）。
    let blocked = gate.is_some();
    let ids = ctx_map.rounds.get(&idx);
    let open = ids.map(|i| !i.open.is_empty()).unwrap_or(false);
    let restoreable = ids.map(|i| !i.restoreable.is_empty()).unwrap_or(false);
    let mut acts: Vec<AnyElement> = Vec::new();
    if !picking {
        if open {
            acts.push(row_act(
                "⊘",
                blocked,
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.context_act(crate::context_edit::Act::ExcludeRound(idx), cx);
                }),
            ));
        }
        if restoreable {
            let restore_ids = ids.map(|i| i.restoreable.clone()).unwrap_or_default();
            acts.push(row_act(
                "↺",
                blocked,
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.context_act(crate::context_edit::Act::Restore(restore_ids.clone()), cx);
                }),
            ));
        }
    }

    let has_l2 = !chips.is_empty() || at.is_some() || !acts.is_empty();

    let where_to = if drawer_open {
        "抽屉里定位"
    } else if !old {
        "主视图里直接跳"
    } else {
        "打开抽屉定位"
    };
    let preview = previews.get(&idx).cloned();
    let day = g.label.clone();
    let text = r.text.clone();
    let meta = meta_line(r, &day);

    let trigger = div()
        .id(ElementId::Name(format!("nav-round-{idx}").into()))
        .flex()
        .flex_col()
        .gap(t().d(2.))
        .w_full()
        .px(t().d(8.))
        .py(t().d(5.))
        .rounded(t().r(4.))
        // 透明**必须**用 rgba：`rgb(0x00000000)` 会被当成不透明白->黑
        // （gpui 的 rgb 只吃 24 位），真踩过：目录里半数列变成黑块。
        .when(on, |el| el.bg(rgb(soft_green())))
        .cursor_pointer()
        .hover(|el| {
            el.bg(rgb(if on {
                t().p.accent_soft_hover
            } else {
                t().p.hover
            }))
        })
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            // 勾选模式里点行 = 勾 / 取消这一轮；否则照旧跳转。
            if picking {
                let ids = this
                    .context_map()
                    .rounds
                    .get(&idx)
                    .map(|ids| ids.all.clone())
                    .unwrap_or_default();
                this.context_pick(&ids, cx);
            } else {
                this.nav_jump(idx, label.clone(), cx);
            }
        }))
        // 第一行：序号 / 勾选框 + 问题 + 未读红点。
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(6.))
                .w_full()
                .min_w(t().d(0.))
                .child(if picking {
                    div()
                        .flex_none()
                        .w(t().d(17.))
                        .text_size(t().fs(11.))
                        .text_color(rgb(if checked {
                            t().p.accent
                        } else {
                            t().p.faint
                        }))
                        .child(if checked { "☑" } else { "☐" })
                        .into_any_element()
                } else {
                    div()
                        .flex_none()
                        .w(t().d(17.))
                        .text_size(t().fs(10.5))
                        .text_color(rgb(if on { t().p.accent } else { t().p.faint }))
                        .child(format!("{}", idx + 1))
                        .into_any_element()
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(t().fs(12.))
                        .text_color(rgb(if on || !old {
                            t().p.text_2
                        } else {
                            t().p.faint
                        }))
                        .child(one_line(&r.text)),
                )
                .children(unread),
        )
        // 第二行：计数 chip + 行内动作 + 时刻。都没有就整行不画（不留空档）。
        .when(has_l2, |el| {
            el.child(
                div()
                    .flex()
                    .items_center()
                    .gap(t().d(3.))
                    .w_full()
                    .pl(t().d(23.))
                    .children(chips)
                    .children(acts)
                    .when_some(at, |el, tm| {
                        el.child(
                            div()
                                .ml_auto()
                                .flex_none()
                                .font_family(crate::board_art::mono())
                                .text_size(t().fs(9.))
                                .text_color(rgb(t().p.faint))
                                .child(tm),
                        )
                    }),
            )
        });

    if !hover_preview {
        return trigger.into_any_element();
    }

    HoverCard::new(format!("nav-peek-{idx}"))
        // `Anchor` 指的是**浮窗自己贴着触发器的哪一角**，不是「浮窗去哪边」：
        // `LeftCenter` → Placement::Right，浮窗落在目录右边；写成 RightCenter
        // 会跑到左边盖住会话列表（真踩过）。
        .anchor(Anchor::LeftCenter)
        .open_delay(std::time::Duration::from_millis(300))
        .close_delay(std::time::Duration::from_millis(120))
        .trigger_style(StyleRefinement::default().w_full())
        .trigger(trigger)
        .content(move |_state, _window, _cx| {
            div()
                .w(t().d(310.))
                .p(t().d(11.))
                .bg(rgb(t().p.panel))
                .rounded(t().r(6.))
                .border_1()
                .border_color(rgb(t().p.line))
                .text_size(t().fs(12.))
                .child(
                    div()
                        .mb(t().d(6.))
                        .flex()
                        .gap(t().d(6.))
                        .child(pill("悬停预览"))
                        .child(pill(where_to)),
                )
                .child(
                    div()
                        .mb(t().d(5.))
                        .text_color(rgb(t().p.text))
                        .child(format!("{} · {}", idx + 1, text)),
                )
                .child(
                    div().mb(t().d(7.)).text_color(rgb(t().p.text_2)).child(
                        preview
                            .clone()
                            .unwrap_or_else(|| "（这一轮还没有回答）".into()),
                    ),
                )
                .child(
                    div()
                        .pt(t().d(6.))
                        .border_t_1()
                        .border_color(rgb(t().p.line_soft))
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.faint))
                        .child(meta.clone()),
                )
        })
        .into_any_element()
}

fn pill(text: &str) -> AnyElement {
    div()
        .flex_none()
        .px(t().d(5.))
        .py(t().d(1.))
        .rounded(t().r(3.))
        .bg(rgb(soft_green()))
        .text_size(t().fs(10.))
        .text_color(rgb(t().p.accent_fg))
        .child(text.to_string())
        .into_any_element()
}

fn meta_line(r: &NavRound, day: &str) -> String {
    let mut bits = vec![day.to_string()];
    bits.push(if r.tools > 0 {
        format!("{} 次工具", r.tools)
    } else {
        "纯聊天".into()
    });
    if r.codes > 0 {
        bits.push("含代码块".into());
    }
    if r.after_read {
        bits.push("未读从这里开始".into());
    }
    bits.join(" · ")
}

/// 目录一行上的小标记。**纯数据**：`marks()` / `chips()` 只按这个顺序画，
/// 标签口径不在这里。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mark {
    /// 上下文边界（reset / compaction 同一形态，文案来自 [`BoundaryKind::label`]）。
    Boundary(&'static str),
    /// 这一轮不是用户发起的（`continue` / 后台续写）。
    Synthetic,
    /// 这一轮里 assistant 段数。**> 1 才画**（一段是常态）。
    Assistants(usize),
    /// 这一轮的工具调用数（按 durable callId 去重）。
    Tools(usize),
    /// 这一轮里写入型 entry（`pi.system`）的条数。
    Writes(usize),
    /// Desk-A6R2（#94）整轮灰的成因（⊘ 已排除 / ◫ 边界前）。
    Gray(GrayCause),
    /// Desk-A6R3（#95）部分排除：这一轮里被条目级排除的正文条数。
    Excluded(usize),
    /// 未读从这里开始。
    Unread,
}

/// `NavRound` → 目录**第一行**的标记序列（纯函数，单测在 `nav_ui_tests.rs`）。
///
/// 票 #101 拍板 B 组圆点形态：未读只有一个 5px 红点，贴在问题后面；
/// 计数一律去第二行（[`row_chips`]），两种形态不混。
/// 未读只认引擎水位（`NavRound::after_read`），不按本地条数数。
pub(crate) fn row_marks(r: &NavRound) -> Vec<Mark> {
    let mut out = Vec::new();
    if r.after_read {
        out.push(Mark::Unread);
    }
    out
}

/// `NavRound` → 目录**第二行**的计数 chip 序列，口径照 demo 01 `roundMarks()`：
/// 边界 → 续跑 → N 段 → N 工具 → 写 N；再补灰因（整轮灰给成因，部分排除报条数）。
///
/// Desk-A10（#99）：reset 与 compaction 都是上下文边界，走**同一个** chip
/// （A6 已落地的小 chip 形态）；A6 那条 `reset` 布尔已删 —— 边界只剩
/// [`NavRound::boundary`] 一个判据，不会两条分支漂。
/// Desk-A6R2/3（#94/#95）：灰因两种分开说，不让人读成「删了」。
pub(crate) fn row_chips(r: &NavRound) -> Vec<Mark> {
    let mut out = Vec::new();
    if let Some(label) = boundary_chip(r) {
        out.push(Mark::Boundary(label));
    }
    if r.synthetic {
        out.push(Mark::Synthetic);
    }
    if r.assistants > 1 {
        out.push(Mark::Assistants(r.assistants));
    }
    if r.tools > 0 {
        out.push(Mark::Tools(r.tools));
    }
    if r.writes > 0 {
        out.push(Mark::Writes(r.writes));
    }
    if let Some(cause) = r.gray {
        out.push(Mark::Gray(cause));
    } else if r.excluded > 0 {
        out.push(Mark::Excluded(r.excluded));
    }
    out
}

/// `NavRound::at`（epoch ms）→ 当地 `%H:%M`。
///
/// **没有就是没有**：引擎没给时刻，目录就不画时刻，别编一个。
pub(crate) fn at_hhmm(at: Option<i64>) -> Option<String> {
    let ts = at?;
    let utc = chrono::DateTime::from_timestamp_millis(ts)?;
    Some(
        utc.with_timezone(&chrono::Local)
            .format("%H:%M")
            .to_string(),
    )
}

/// 这一轮的边界 chip 文案。**口径只有 [`BoundaryKind::label`] 一处**：
/// `pi.reset` → 新上下文，`pi.compaction` → 上下文已压缩。
pub(crate) fn boundary_chip(r: &NavRound) -> Option<&'static str> {
    r.boundary.map(BoundaryKind::label)
}

/// 第一行的未读红点（票 #101 B 组圆点形态，5px `badge` 色）。
fn unread_dot() -> AnyElement {
    div()
        .flex_none()
        .size(t().d(5.))
        .rounded(t().r(3.))
        .bg(rgb(t().p.badge))
        .into_any_element()
}

/// 第一行的标记。
///
/// `row_marks` 只产 `Mark::Unread`（计数一律在第二行，[`row_chips`]），所以这里
/// **只认未读**，不再留一条「其余变体画成普通 chip」的兜底 arm —— 那条永远走不到，
/// 摆在那里只会让人以为第一行还会出别的东西。
fn marks(r: &NavRound) -> Vec<AnyElement> {
    row_marks(r)
        .into_iter()
        .filter(|chip| matches!(chip, Mark::Unread))
        .map(|_| unread_dot())
        .collect()
}

/// 第二行的计数 chip。
fn chips(r: &NavRound) -> Vec<AnyElement> {
    row_chips(r).into_iter().map(chip_element).collect()
}

fn chip_element(chip: Mark) -> AnyElement {
    match chip {
        // Desk-A6（#85）+ Desk-A10（#99）：边界标记沿用同一形态（小 chip），
        // 「旧轮与新一轮怎么分」在目录里也说清楚。
        Mark::Boundary(label) => div()
            .flex_none()
            .px(t().d(3.))
            .py(t().d(1.))
            .rounded(t().r(3.))
            .bg(rgb(t().p.code_bg))
            .text_size(t().fs(9.5))
            .text_color(rgb(t().p.accent))
            .child(label.to_string())
            .into_any_element(),
        Mark::Synthetic => mark("续跑".to_string()),
        Mark::Assistants(n) => mark(format!("{n} 段")),
        Mark::Tools(count) => mark(format!("{count} 工具")),
        Mark::Writes(n) => mark(format!("写 {n}")),
        // Desk-A6R2/3（#94/#95）：灰因两种分开说 —— ⊘ 已排除（可 restore）/
        // ◫ 边界前（reset 之前的旧轮，恢复方式是从旧上下文 fork，不是 restore）。
        Mark::Gray(cause) => {
            let (text, color) = match cause {
                GrayCause::Excluded => ("⊘ 已排除", t().p.warn),
                GrayCause::Reset => ("◫ 边界前", t().p.faint),
            };
            div()
                .flex_none()
                .px(t().d(3.))
                .py(t().d(1.))
                .rounded(t().r(3.))
                .bg(rgb(t().p.code_bg))
                .text_size(t().fs(9.5))
                .text_color(rgb(color))
                .child(text)
                .into_any_element()
        }
        Mark::Excluded(n) => mark(format!("⊘ {n}")),
        Mark::Unread => unread_dot(),
    }
}

fn mark(text: String) -> AnyElement {
    div()
        .flex_none()
        .px(t().d(3.))
        .py(t().d(1.))
        .rounded(t().r(3.))
        .bg(rgb(t().p.code_bg))
        .text_size(t().fs(9.5))
        .text_color(rgb(t().p.muted))
        .child(text)
        .into_any_element()
}

/// 行内小动作钮（⊘ / ↺）。能力门关着（`blocked`）不挂点击、灰着。
fn row_act(
    glyph: &str,
    blocked: bool,
    action: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(ElementId::Name(format!("ctx-row-{glyph}").into()))
        .flex_none()
        .px(t().d(3.))
        .py(t().d(1.))
        .rounded(t().r(3.))
        .text_size(t().fs(10.))
        .text_color(rgb(if blocked { t().p.faint } else { t().p.muted }))
        .when(!blocked, |el| {
            el.cursor_pointer()
                .hover(|el| el.bg(rgb(t().p.hover)).text_color(rgb(t().p.accent)))
                .on_click(action)
        })
        .child(glyph.to_string())
        .into_any_element()
}

/// 9 号方案的「更早 N 条」入口。画在主视图顶部。
pub fn more_bar(older: usize, cx: &mut Context<crate::app::Desktop>) -> AnyElement {
    div()
        .id("nav-more")
        .flex()
        .items_center()
        .gap(t().d(9.))
        .w_full()
        .px(t().d(11.))
        .py(t().d(7.))
        .mb(t().d(10.))
        .rounded(t().r(5.))
        .border_1()
        .border_color(rgb(t().p.accent_soft))
        .bg(rgb(t().p.accent_soft))
        .cursor_pointer()
        .hover(|el| el.bg(rgb(soft_green())))
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.nav_open_drawer(None, cx)))
        .child(
            div()
                .text_size(t().fs(12.))
                .text_color(rgb(t().p.accent_fg))
                .child(format!("更早的 {older} 条 · 打开历史")),
        )
        .child(
            div()
                .ml_auto()
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.ok_fg))
                .child("主视图只留最近几轮 →"),
        )
        .into_any_element()
}

/// 抽屉：右侧 86% 宽，只盖聊天区。
pub fn drawer(
    open: bool,
    children: Vec<AnyElement>,
    scroll: &ScrollHandle,
    bar: (bool, bool),
    cx: &mut Context<crate::app::Desktop>,
) -> AnyElement {
    if !open {
        return div().into_any_element();
    }
    div()
        .absolute()
        .inset_0()
        .bg(rgba(t().p.scrim))
        // 点遮罩 = 收起。这是抽屉**主要的**关闭手势（顶部那颗「关闭 ✕」已删）：
        // 它是全项目唯一一颗裸文字按钮 —— 没内边距、没 hover，命中区只有字形框，
        // 点偏两像素就死。能被点到的地方该是整个背景，不是四个字。
        .id("nav-drawer-scrim")
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.nav_close_drawer(cx)))
        .child(
            div()
                .absolute()
                .right_0()
                .top_0()
                .bottom_0()
                .w(relative(DRAWER_W))
                // 面板里的空白（底、说明那行、气泡之间的缝）**没有 hitbox**，
                // 不挡的话点上去会落到罩子上 = 读历史时手一抖就关。
                // 用 `block_mouse_except_scroll` 而不是 `occlude`：滚轮还得穿过去。
                .block_mouse_except_scroll()
                .bg(rgb(t().p.panel))
                .shadow_md()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_none()
                        .h(t().d(40.))
                        .flex()
                        .items_center()
                        .gap(t().d(10.))
                        .px(t().d(14.))
                        .border_b_1()
                        .border_color(rgb(t().p.line_soft))
                        .child(div().text_size(t().fs(12.5)).child("全量历史"))
                        .child(
                            div()
                                .text_size(t().fs(11.))
                                .text_color(rgb(day_muted()))
                                .child("按时间"),
                        )
                        .child(
                            div()
                                .id("nav-to-main")
                                .ml_auto()
                                .px(t().d(9.))
                                .py(t().d(3.))
                                .rounded(t().r(12.))
                                .border_1()
                                .border_color(rgb(t().p.line_strong))
                                .bg(rgb(t().p.accent_soft))
                                .text_size(t().fs(11.5))
                                .text_color(rgb(t().p.accent_fg))
                                .cursor_pointer()
                                .hover(|el| el.bg(rgb(soft_green())))
                                .on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| this.nav_to_main(cx)),
                                )
                                .child("把这一轮加载进主视图"),
                        ),
                )
                .child(
                    div()
                        // `on_hover` 挂在 `Stateful` 上：先给 id。
                        .id("nav-drawer-viewport")
                        .relative()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(t().d(0.))
                        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                            this.bar_hover(crate::app::Bar::Drawer, *hovered, cx)
                        }))
                        .child(
                            div()
                                .id("nav-drawer-body")
                                .on_scroll(
                                    cx.listener(|this, _e: &ScrollEvent, _, cx| this.nav_spy(cx)),
                                )
                                .flex_1()
                                .min_h(t().d(0.))
                                .overflow_y_scroll()
                                .track_scroll(scroll)
                                .px(t().d(16.))
                                .py(t().d(10.))
                                .child(
                                    div()
                                        .mb(t().d(12.))
                                        .px(t().d(9.))
                                        .py(t().d(5.))
                                        .rounded(t().r(4.))
                                        .bg(rgb(t().p.panel_alt))
                                        .border_1()
                                        .border_color(rgb(t().p.line_soft))
                                        .text_size(t().fs(11.))
                                        .text_color(rgb(t().p.faint))
                                        .child(
                                            "左边那列目录现在指向这里 —— 点任一轮，我滚到它；点外面或 Esc 收起。",
                                        ),
                                )
                                .children(children),
                        )
                        .child(crate::app::scrollbar::overlay(
                            "drawer-scrollbar",
                            scroll,
                            bar.0,
                            bar.1,
                        )),
                ),
        )
        .into_any_element()
}

/// 目录列头上的收起键（demo `demo/nav-collapse` 方案 1）：放在它收的那一列头上，
/// 收起之后由聊天区顶栏那颗 [`expand_button`] 在同一侧再打开。
fn fold_button(cx: &mut Context<crate::app::Desktop>) -> AnyElement {
    div()
        .id("nav-fold")
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .w(t().d(20.))
        .h(t().d(20.))
        .rounded(t().r(5.))
        .text_color(rgb(t().p.muted))
        .cursor_pointer()
        .hover(|el| {
            el.bg(rgb(t().p.hover))
                .text_color(rgb(t().p.text))
        })
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.nav_toggle_column(cx)))
        .child(Icon::new(IconName::ChevronLeft).size(t().d(14.)))
        .into_any_element()
}

/// 目录列收起之后，聊天区顶栏最左那颗「再打开」（demo 方案 1 的另一半）。
///
/// 画不画由 `app::nav_expand_shown` 判 —— 窄窗（< 960）时这一列本来就放不下，
/// 这里不画，否则点了只会撞回那道闸。
pub fn expand_button(cx: &mut Context<crate::app::Desktop>) -> AnyElement {
    div()
        .id("nav-expand")
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .w(t().d(29.4))
        .h(t().d(29.4))
        .rounded(t().r(5.))
        .border_1()
        .border_color(rgb(t().p.line))
        .bg(rgb(t().p.panel))
        .text_color(rgb(t().p.text_2))
        .cursor_pointer()
        .hover(|el| {
            el.bg(rgb(t().p.hover))
                .text_color(rgb(t().p.text))
        })
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.nav_toggle_column(cx)))
        .child(Icon::new(IconName::ChevronRight).size(t().d(14.)))
        .into_any_element()
}

/// 顶栏：主视图展开时出现的「收起」按钮。
pub fn collapse_button(cx: &mut Context<crate::app::Desktop>) -> AnyElement {
    div()
        .id("nav-collapse")
        .flex_none()
        .px(t().d(10.))
        .py(t().d(3.))
        .rounded(t().r(12.))
        .border_1()
        .border_color(rgb(t().p.warn_soft))
        .bg(rgb(t().p.warn_soft))
        .text_size(t().fs(11.5))
        .text_color(rgb(t().p.warn))
        .cursor_pointer()
        .hover(|el| el.bg(rgb(t().p.warn_soft)))
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.nav_collapse(cx)))
        .child("收起，回到最近")
        .into_any_element()
}

/// 顶栏：历史与目录。
pub fn history_button(narrow: bool, cx: &mut Context<crate::app::Desktop>) -> AnyElement {
    div()
        .id("nav-history")
        .flex_none()
        .px(t().d(10.))
        .py(t().d(3.))
        .rounded(t().r(12.))
        .bg(rgb(t().p.accent))
        .text_size(t().fs(11.5))
        .text_color(rgb(t().p.on_accent))
        .cursor_pointer()
        .hover(|el| el.bg(rgb(t().p.accent_hover)))
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.nav_toggle_drawer(cx)))
        // 窄窗只写两个字：四个字加内边距要 78px，644 宽的聊天区顶栏放不下。
        .child(if narrow { "目录" } else { "历史与目录" })
        .into_any_element()
}
/// 目录行的浮窗要的那句回答首行。用一个静态钩子从 `Desktop` 拿，
/// 避免把整个 `Context<Desktop>` 塞进 `HoverCard` 的 `'static` content 闭包。
pub fn preview_text(entries: &[Entry], groups: &[NavDay], idx: usize) -> Option<String> {
    let round = groups
        .iter()
        .flat_map(|g| g.rounds.iter())
        .find(|r| r.index == idx)?;
    answer_preview(entries, round, groups)
}
