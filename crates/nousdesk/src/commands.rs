//! Composer 的 `/` 面板：**内置命令 + 技能**，一个入口、一张清单。
//!
//! Desk-A7（#86）把「手动压缩」做成 `/compact` 命令（没有任何常驻按钮），顺手把
//! `/` 面板升成通用基建：将来 A6 的 reset 类命令往 [`COMMANDS`] 里加一行就行，
//! 不用再开第二块浮层。
//!
//! ## 和 `slash.rs` 的分工
//!
//! - `slash.rs` 管**技能**那一半：文本是不是命令态（[`crate::slash::command`]）、
//!   过滤（`matches`）、挂上/卸下的相对改法（`toggle_change`）。
//! - 这里管**面板本身**：命令表（[`COMMANDS`]）、命中的行序（[`rows`]）、光标
//!   （[`Palette`]）、渲染（[`panel`]）。技能行也由这里一起画 —— 同一个 `↑↓/↵`，
//!   两套光标就是两套 bug。
//!
//! ## 这一层不管什么
//!
//! - 不碰 HTTP、不读输入框、不存技能清单 —— 查询词、技能快照、能力判定
//!   （愿不愿意让 `/compact` 亮）全由调用方递进来。
//! - 不决定命令**做什么**：`/compact` 的执行在 `app.rs`（[`Action`] 只是标签）。
//!
//! ## 命令态怎么算
//!
//! 老规矩（`slash::command`）是「`/` 开头且一个空白都没有」—— 那是给技能名的。
//! `/compact status` 中间有空格，所以这里多认一种：整段文字是某条命令名的
//! **前缀**时，仍在命令态（才会继续过滤、Tab 补全）。一旦既不是纯 token、
//! 也不再是任何命令的前缀，面板就消失，这段按普通消息发出去。

fn t() -> crate::theme::Skin { crate::theme::cur() }

use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use nous_engine::types::Skill;

/// `/` 命令要做的事。**只是标签**：真正干活的在 `app.rs`，这里不碰 HTTP。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Desk-A6R3（#95）：进入目录勾选模式（条目级排除 / 恢复的键盘入口）。
    /// 引擎没声明 `contextExclusions` 就整条灰掉，理由照抄能力表。
    Context,
    /// 重置上下文（`POST /v1/sessions/:id/reset`，内核 Nous#137 的 HTTP 面）。
    ///
    /// **不是**「排除」的批量版：排除是「这几条模型不看了」（可 restore），
    /// reset 是「从这一刻重新开始」（旧对话一条不删、仍可见，但只能 fork 才能接着用）。
    /// 不可逆是它比 `/context` 重的地方，所以只有键盘入口，没有常驻按钮。
    /// 引擎没声明 `reset` 就整条灰掉，理由照抄能力表。
    Reset,
    /// 立即压缩当前上下文（手动触发器）。端点在插件：引擎没声明 `manual`
    /// 就整条灰掉，理由照抄能力表。
    Compact,
    /// 打印用量 / 触发点 / 运行 / 边界 / firstKept 的一行摘要（只读）。
    Status,
    /// 打开「自动压缩设置」浮层（会话级）。
    Config,
    /// 有失败记录时再试一次；成功摘要才清失败。没有失败记录时只提示。
    Retry,
    /// 列出这几条命令。
    Help,
}

/// 一条内置命令。`name` 是**完整命令字面量**（含 `/`），也是补全/比对用的键。
pub struct Spec {
    pub name: &'static str,
    pub desc: &'static str,
    /// 右下角那格灰字：说清它是手动 / 只读 / 会话级，让人按之前知道后果。
    pub args: &'static str,
    pub action: Action,
}

/// 内置命令表。顺序 = 面板里的顺序（`/compact` 在最上：这是本票的主入口）。
pub const COMMANDS: [Spec; 7] = [
    Spec {
        name: "/context",
        desc: "进入目录勾选模式：单删 / 勾选批量排除或恢复",
        args: "键盘 · 排除走引擎",
        action: Action::Context,
    },
    Spec {
        name: "/reset",
        desc: "重置上下文：从现在起模型不看之前的任何内容（旧对话一条不删）",
        args: "不可逆 · 先确认",
        action: Action::Reset,
    },
    Spec {
        name: "/compact",
        desc: "立即压缩当前上下文（手动触发，走引擎）",
        args: "手动 · 不阻塞",
        action: Action::Compact,
    },
    Spec {
        name: "/compact status",
        desc: "打印用量、触发点、运行、边界与 firstKept",
        args: "只读",
        action: Action::Status,
    },
    Spec {
        name: "/compact config",
        desc: "打开自动压缩设置（触发点 / 模式 / 开关）",
        args: "会话级",
        action: Action::Config,
    },
    Spec {
        name: "/compact retry",
        desc: "有失败记录时再试一次；成功摘要才清失败",
        args: "需失败记录",
        action: Action::Retry,
    },
    Spec {
        name: "/compact help",
        desc: "列出这几个命令",
        args: "—",
        action: Action::Help,
    },
];

/// 面板可见的查询词。
///
/// - `/` → `Some("")`；`/compact` → `Some("compact")`；`/compact s` → `Some("compact s")`
///   （是 `/compact status` 的前缀）；
/// - 打了一句正常话（`/你好`、`/compact status 然后再说`）→ `None`：面板收起，这段当消息。
pub fn query(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('/')?;
    // 纯 token（技能名的形状）永远算命令态；带空格的只认「某条命令的前缀」。
    if !rest.chars().any(char::is_whitespace) {
        return Some(rest);
    }
    let trimmed = text.trim_end();
    if COMMANDS.iter().any(|spec| spec.name.starts_with(trimmed)) {
        return Some(trimmed.trim_start_matches('/'));
    }
    None
}

/// 过滤命令：空查询 = 全部；否则按名字前缀（大小写不敏感）。
///
/// 用**前缀**而不是包含：`/compact status` 这种多段命令，性子路径只该在从头打时
/// 才收窄；「包含」会让 `/p` 命中 `/compact`，光标顺序变得没法预期。
pub fn matches(query: &str) -> Vec<&'static Spec> {
    let q = query.trim().to_lowercase();
    COMMANDS
        .iter()
        .filter(|spec| q.is_empty() || spec.name.to_lowercase().starts_with(&format!("/{q}")))
        .collect()
}

/// 技能那一半要不要显示：命令已经能唯一确定（清单里第一条精确命中且查询词不再
/// 是任何东西的前缀）时就不混技能进去了 —— 打了 `/compact` 还在下面列一排技能
/// 是噪音。
pub fn skills_visible(query: &str) -> bool {
    let q = query.trim();
    q.is_empty() || !COMMANDS.iter().any(|spec| spec.name.trim_start_matches('/') == q)
}

/// 面板里的一行：命令或技能。
pub enum Row {
    Command(&'static Spec),
    Skill(Box<Skill>),
}

/// 哪些命令今天真能按（`None` = 能；`Some(理由)` = 灰着，理由照抄能力表）。
///
/// 是**借用**的闭包：判定跟着调用方那一帧的能力表走，不缓存（能力表一变，
/// 面板同一帧就该跟着变）。
pub type Gate<'a> = &'a dyn Fn(Action) -> Option<String>;

/// 一次过滤的结果：行序 + 技能那一半的勾选态一起备好，渲染与 ↵ 认同一份。
pub struct Rows {
    pub rows: Vec<Row>,
    /// 技能行占的行数（渲染时在原位置画分隔标题用）。
    pub skills: usize,
}

/// 组行：命令在前、技能在后。
///
/// `skills` 已经过 `slash::matches`（过滤 + 可加载 + 非 hidden + 排序），别在这里
/// 再过滤一次 —— 两处过滤就会「看到一条、按下去是另一条」。
pub fn rows(query: &str, skills: Vec<Skill>) -> Rows {
    // 「能不能按」不在这里算：渲染与 ↵ 都按同一张能力表现取（`gate`），
    // 行里不带快照，免得两处判定各自演化。
    let mut rows: Vec<Row> = matches(query)
        .into_iter()
        .map(Row::Command)
        .collect();
    let skills = if skills_visible(query) {
        skills
    } else {
        Vec::new()
    };
    let count = skills.len();
    rows.extend(skills.into_iter().map(|skill| Row::Skill(Box::new(skill))));
    Rows { rows, skills: count }
}

/// 面板的光标 / 收起。纯 UI 状态，重启就该没。
#[derive(Default)]
pub struct Palette {
    /// ↑↓ 指到第几行（对 [`Rows::rows`] 的下标）。
    pub cursor: usize,
    /// Esc 收起过：这段文字就别再弹了，直到内容变（订阅输入变化时清）。
    pub dismissed: bool,
}

impl Palette {
    /// 输入框内容变了：高亮回到第一项，Esc 的收起也作废（只对那一次输入有效）。
    pub fn reset(&mut self) {
        self.cursor = 0;
        self.dismissed = false;
    }

    /// 结果条数变了（过滤词变了 / 清单刷新了），cursor 不能越界。
    pub fn clamp(&mut self, len: usize) {
        if len == 0 {
            self.cursor = 0;
        } else if self.cursor >= len {
            self.cursor = len - 1;
        }
    }

    /// ↑↓ 循环走。`delta` 只给 ±1。
    pub fn move_by(&mut self, delta: isize, len: usize) {
        if len == 0 {
            self.cursor = 0;
            return;
        }
        let cur = self.cursor as isize;
        self.cursor = (cur + delta).rem_euclid(len as isize) as usize;
    }

    /// Tab 补全：把光标那行写回输入框。命令补全成完整命令名，技能补全成 `/名字`。
    pub fn complete(&self, rows: &[Row]) -> Option<String> {
        match rows.get(self.cursor)? {
            Row::Command(spec) => Some(spec.name.to_string()),
            Row::Skill(skill) => Some(format!("/{}", skill.name)),
        }
    }
}

/// ↩ 那一行要干什么。灰着的命令返回理由（不执行），技能返回 `None`（走挂载）。
pub fn enter(rows: &[Row], cursor: usize, gate: Gate<'_>) -> Enter {
    match rows.get(cursor) {
        Some(Row::Command(spec)) => match gate(spec.action) {
            Some(reason) => Enter::Blocked(reason),
            None => Enter::Run(spec.action),
        },
        Some(Row::Skill(_)) => Enter::Skill(cursor),
        None => Enter::Nothing,
    }
}

/// [`enter`] 的三种结局。
pub enum Enter {
    Run(Action),
    Skill(usize),
    Blocked(String),
    Nothing,
}

/// 点一行 / ↵ 一行时的回调类型（照 `slash::OnPick` 的写法：`Rc` 让每行复用同一个闭包）。
pub type OnPick = Rc<dyn Fn(&usize, &mut Window, &mut App) + 'static>;

// ── 面板渲染 ────────────────────────────────────────────────────────────
//
// 颜色 / 字号 / 间距全走 `theme.rs`（`fs/r/d`），不写字面量。

fn panel_bg() -> u32 { t().p.overlay }
fn line() -> u32 { t().p.line }
fn text() -> u32 { t().p.text }
fn sub() -> u32 { t().p.muted }
fn faint() -> u32 { t().p.faint }
fn pick() -> u32 { t().p.accent_soft }
fn on() -> u32 { t().p.accent_fg }

/// 画面板。`rows` 是 [`rows`] 的结果（已经过滤好），`gate` 只用来给灰行配理由。
#[allow(clippy::too_many_arguments)]
pub fn panel(
    query: &str,
    rows: &[Row],
    skills: usize,
    cursor: usize,
    gate: Gate<'_>,
    busy: bool,
    error: Option<String>,
    empty_note: Option<String>,
    on_pick: OnPick,
) -> AnyElement {
    let total = rows.len();
    let command_rows = total.saturating_sub(skills);
    let mut children: Vec<AnyElement> = Vec::new();

    for (ix, row) in rows.iter().enumerate() {
        // 技能那一半的上面加一条分隔标题：两拨东西别混成一锅。
        if ix == command_rows && skills > 0 {
            children.push(section_label("技能 · 挂到当前会话"));
        }
        let active = ix == cursor;
        let cb = Rc::clone(&on_pick);
        children.push(match row {
            Row::Command(spec) => {
                let reason = gate(spec.action);
                let grey = reason.is_some() || busy;
                let right = match (&reason, spec.args) {
                    (Some(reason), _) => reason.clone(),
                    (None, args) => args.to_string(),
                };
                div()
                    .id(ElementId::Name(format!("cmd-row-{ix}").into()))
                    .flex()
                    .items_center()
                    .gap(t().d(8.))
                    .h(t().d(30.))
                    .px(t().d(10.))
                    .when(active, |el| el.bg(rgb(pick())))
                    .when(!grey, |el| el.hover(|s| s.bg(rgb(pick()))))
                    .when(grey, |el| el.opacity(0.55))
                    .when(!grey, |el| el.cursor_pointer())
                    .on_click(move |_event: &ClickEvent, window, cx| {
                        if !grey {
                            cb(&ix, window, cx)
                        }
                    })
                    .child(
                        div()
                            .w(t().d(158.))
                            .flex_none()
                            .text_size(t().fs(10.5))
                            .font_family("Consolas")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(if active && !grey { on() } else { text() }))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(spec.name),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .text_size(t().fs(10.5))
                            .text_color(rgb(sub()))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(spec.desc),
                    )
                    .child(
                        div()
                            .flex_none()
                            .max_w(t().d(150.))
                            .text_size(t().fs(8.5))
                            .font_family("Consolas")
                            .text_color(rgb(if reason.is_some() {
                                t().p.warn
                            } else {
                                faint()
                            }))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(right),
                    )
                    .into_any_element()
            }
            Row::Skill(skill) => {
                let desc = skill.description.clone().unwrap_or_default();
                div()
                    .id(ElementId::Name(format!("cmd-skill-{ix}").into()))
                    .flex()
                    .items_center()
                    .gap(t().d(8.))
                    .h(t().d(30.))
                    .px(t().d(10.))
                    .when(active, |el| el.bg(rgb(pick())))
                    .hover(|s| s.bg(rgb(pick())))
                    .cursor_pointer()
                    .on_click(move |_event: &ClickEvent, window, cx| cb(&ix, window, cx))
                    .child(
                        div()
                            .w(t().d(158.))
                            .flex_none()
                            .text_size(t().fs(10.5))
                            .font_family("Consolas")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(if active { on() } else { text() }))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(format!("/{}", skill.name)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .text_size(t().fs(10.5))
                            .text_color(rgb(sub()))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(desc),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(t().fs(8.5))
                            .text_color(rgb(faint()))
                            .child(skill_label(skill)),
                    )
                    .into_any_element()
            }
        });
    }

    if rows.is_empty() {
        children.push(
            div()
                .px(t().d(10.))
                .py(t().d(9.))
                .text_size(t().fs(10.5))
                .text_color(rgb(sub()))
                .child(empty_note.unwrap_or_else(|| "没有匹配的命令 · 试 /compact help".into()))
                .into_any_element(),
        );
    }
    if let Some(msg) = error {
        children.insert(
            0,
            div()
                .px(t().d(10.))
                .py(t().d(5.))
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.danger_fg))
                .bg(rgb(t().p.danger_soft))
                .child(msg)
                .into_any_element(),
        );
    }

    div()
        .flex()
        .flex_col()
        .w_full()
        .bg(rgb(panel_bg()))
        .rounded(t().r(10.))
        .border(t().d(1.))
        .border_color(rgb(t().p.line_strong))
        .shadow(vec![
            BoxShadow::new(t().d(0.), px(-2.), hsla(0., 0., 0., 0.10)).blur_radius(t().d(18.)),
        ])
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(7.))
                .px(t().d(10.))
                .py(t().d(5.))
                .border_b(t().d(1.))
                .border_color(rgb(line()))
                .bg(rgb(t().p.panel_alt))
                .child(
                    div()
                        .text_size(t().fs(9.))
                        .text_color(rgb(sub()))
                        .child(if busy { "命令 · 应用中…" } else { "命令" }),
                )
                .child(
                    div()
                        .text_size(t().fs(9.5))
                        .font_family("Consolas")
                        .text_color(rgb(text()))
                        .child(if query.is_empty() {
                            "/".to_string()
                        } else {
                            format!("/{query}")
                        }),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(t().fs(9.))
                        .text_color(rgb(faint()))
                        .child(format!("{total} 条")),
                ),
        )
        .children(children)
        .child(
            div()
                .flex()
                .gap(t().d(10.))
                .px(t().d(10.))
                .py(t().d(4.))
                .border_t(t().d(1.))
                .border_color(rgb(t().p.line_soft))
                .bg(rgb(t().p.panel_alt))
                .text_size(t().fs(9.))
                .text_color(rgb(faint()))
                .child("↑↓ 选择")
                .child("Tab 补全")
                .child("↵ 执行")
                .child("Esc 关闭"),
        )
        .into_any_element()
}

/// 技能行右下角那格字：勾选态 / 可加载性。
fn skill_label(skill: &Skill) -> String {
    if skill.loadable() {
        "启用".into()
    } else {
        "不可用".into()
    }
}

fn section_label(text: &str) -> AnyElement {
    div()
        .px(t().d(10.))
        .pt(t().d(6.))
        .pb(t().d(2.))
        .text_size(t().fs(8.5))
        .text_color(rgb(faint()))
        .child(text.to_string())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Enter, Palette, Row, query, skills_visible};
    use super::{Action, COMMANDS, enter, matches, rows};

    /// 没有门：全亮。
    fn open(_: Action) -> Option<String> {
        None
    }

    /// 手动压缩灰着、别的亮（今天部署引擎的形状：configure 有、manual 没有）。
    fn manual_off(action: Action) -> Option<String> {
        (action == Action::Compact).then(|| "引擎没声明手动压缩".to_string())
    }

    #[test]
    fn 命令态只认_token_和命令前缀() {
        assert_eq!(query("/"), Some(""));
        assert_eq!(query("/compact"), Some("compact"));
        assert_eq!(query("/comp"), Some("comp"));
        assert_eq!(query("/compact status"), Some("compact status"));
        // 打完一条命令再挂别的话：不是命令前缀了，当普通消息。
        assert_eq!(query("/compact status 然后呢"), None);
        // 纯 token（中文技能名也有可能）永远算命令态：面板会显示「没有匹配的命令」。
        assert_eq!(query("/你好"), Some("你好"));
        assert_eq!(query("你好 /compact"), None);
        assert_eq!(query(""), None);
    }

    #[test]
    fn 过滤按前缀_大小写不敏感() {
        let names = |q: &str| -> Vec<&'static str> {
            matches(q).into_iter().map(|s| s.name).collect()
        };
        assert_eq!(names("").len(), 7, "空查询列全部");
        assert_eq!(names("context"), vec!["/context"]);
        assert_eq!(names("compact"), vec![
            "/compact",
            "/compact status",
            "/compact config",
            "/compact retry",
            "/compact help",
        ]);
        assert_eq!(names("compact s"), vec!["/compact status"]);
        assert_eq!(names("COMPACT S"), vec!["/compact status"]);
        assert!(names("nope").is_empty());
    }

    #[test]
    fn 命令定死了就不再混技能() {
        assert!(skills_visible(""));
        assert!(skills_visible("comp"), "打了一半还是可选");
        assert!(!skills_visible("compact"), "`/compact` 精确命中，别再列技能");
        assert!(!skills_visible("compact status"));
    }

    #[test]
    fn 行序_命令在前技能在后() {
        let skills = vec![skill("deep-dive"), skill("weekly")];
        let r = rows("", skills.clone());
        assert_eq!(r.rows.len(), 7 + 2);
        assert_eq!(r.skills, 2);
        assert!(matches!(r.rows[0], Row::Command(_)));
        assert!(matches!(r.rows[7], Row::Skill(_)));
        // `/compact` 精确命中后只剩命令。
        let r = rows("compact", skills);
        assert_eq!(r.rows.len(), 5);
        assert_eq!(r.skills, 0);
    }

    #[test]
    fn 回车_灰的给理由_亮的给动作_技能给挂载() {
        // 注意：`query` 的返回值**不带前导 `/`**（`matches` 自己补），这里照那条口径。
        let r = rows("compact status", vec![]);
        // 只剩 `/compact status` 一条。
        assert!(matches!(
            enter(&r.rows, 0, &open),
            Enter::Run(Action::Status)
        ));
        assert!(matches!(enter(&r.rows, 0, &manual_off), Enter::Run(Action::Status)));
        assert!(matches!(enter(&r.rows, 10, &open), Enter::Nothing));

        let r = rows("compact", vec![]);
        assert!(matches!(
            enter(&r.rows, 0, &manual_off),
            Enter::Blocked(_)
        ));
        assert!(matches!(enter(&r.rows, 0, &open), Enter::Run(Action::Compact)));

        let r = rows("", vec![skill("deep-dive")]);
        assert!(matches!(enter(&r.rows, 7, &open), Enter::Skill(7)));
    }

    #[test]
    fn 光标_循环越界_补全() {
        let mut p = Palette::default();
        p.move_by(-1, 3);
        assert_eq!(p.cursor, 2);
        p.move_by(1, 3);
        assert_eq!(p.cursor, 0);
        p.cursor = 9;
        p.clamp(2);
        assert_eq!(p.cursor, 1);
        p.clamp(0);
        assert_eq!(p.cursor, 0);

        let r = rows("", vec![skill("deep-dive")]);
        p.cursor = 0;
        assert_eq!(p.complete(&r.rows).as_deref(), Some("/context"));
        p.cursor = 7;
        assert_eq!(p.complete(&r.rows).as_deref(), Some("/deep-dive"));
        p.cursor = 99;
        assert!(p.complete(&r.rows).is_none());
    }

    #[test]
    fn 每条命令都有唯一名字和动作() {
        let mut names: Vec<_> = COMMANDS.iter().map(|s| s.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), COMMANDS.len());
        assert_eq!(COMMANDS.len(), 7);
    }

    /// Desk-A6R3（#95）：`/context` 也吃能力门 —— 关了就 Blocked，与 Compact 同一条口径。
    #[test]
    fn context_命令也吃能力门() {
        let gate =
            |action: Action| (action == Action::Context).then(|| "服务端未声明这个功能".to_string());
        let r = rows("context", vec![]);
        assert_eq!(r.rows.len(), 1);
        assert!(matches!(enter(&r.rows, 0, &gate), Enter::Blocked(_)));
        assert!(matches!(enter(&r.rows, 0, &open), Enter::Run(Action::Context)));
    }

    /// Desk-A6（#85）：`/reset` 也吃能力门 —— `features.reset = false` 就 Blocked，
    /// 与 `/context` / `/compact` 同一条口径（键盘与鼠标共用这条判定）。
    #[test]
    fn reset_命令吃能力门且不能是常驻按钮() {
        let gate = |action: Action| {
            (action == Action::Reset).then(|| "引擎未声明重置上下文".to_string())
        };
        let r = rows("reset", vec![]);
        assert_eq!(r.rows.len(), 1, "`/reset` 精确命中只剩自己");
        assert!(matches!(enter(&r.rows, 0, &gate), Enter::Blocked(_)));
        assert!(matches!(enter(&r.rows, 0, &open), Enter::Run(Action::Reset)));
        // 面板里的说明必须把「旧对话不删」说出来：这句话是用户判断代价的唯一依据。
        let spec = matches("reset").into_iter().next().unwrap();
        assert!(spec.desc.contains("不看之前"), "描述说清语义：{}", spec.desc);
        assert!(spec.args.contains("不可逆"), "右下角那格说清代价：{}", spec.args);
    }

    fn skill(name: &str) -> nous_engine::types::Skill {
        serde_json::from_value(serde_json::json!({
            "name": name,
            "description": "说明",
            "hidden": false,
            "dir": "/x",
            "file": "/x/SKILL.md",
            "load": { "state": "ok" },
        }))
        .unwrap()
    }
}
