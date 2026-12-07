//! 分支视图：左列从「全部会话」切成「这条会话的分支」。
//!
//! 外观定的是**折叠树 + 圆钮**（demo 六选一里的 ③）：
//! - 展开键是 22px 圆钮（`+` / `−`），点击区 34px 宽 × 整行高 —— 不要求精准瞄准；
//! - 缩进 14px/层，**封顶 6 层**：再深就不缩了。280px 的左栏经不起无限缩进，
//!   封顶之后层级靠「从谁分叉」那行字读，不靠缩进读；
//! - 收起的节点右边挂 `+N`，N 是它底下所有后代（含更深层）的条数；
//! - 点圆钮 = 展开/收起，点行 = 打开这条会话。两个动作分开，不互相误触。
//!
//! 展开状态只存在内存里：它不是事实，是"我眼下看到哪"，重启就重置。

// 主题接线：所有硬编码色 / 尺寸都走这里。`t()` 取的是 `Desktop::render`
// 每帧从 `ActiveSkin` 拍下来的帧内快照，不是第二个真相。
fn t() -> crate::theme::Skin { crate::theme::cur() }

use std::collections::HashSet;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use nous_engine::types::Session;

use crate::app::{Desktop, MUTED, activity_of};

/// 来源链：从 `s` 顺着 `parent` 上溯到根，**直接父在最前、根在最后**（名字沿路现取 ——
/// 引擎侧改名不断链，链只认 id）。
///
/// 分支树每行第二行用它：「↳ 分叉自 直接父 ← 祖先 ← … ← 根」。
pub(crate) fn lineage(sessions: &[Session], s: &Session) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = s.parent.clone();
    while let Some(p) = cur {
        out.push(
            sessions
                .iter()
                .find(|x| x.id == p.id)
                .map(|x| x.name.clone())
                .unwrap_or_else(|| format!("会话 {}", p.id)),
        );
        cur = sessions
            .iter()
            .find(|x| x.id == p.id)
            .and_then(|x| x.parent.clone());
    }
    out
}

/// 缩进宽度 / 层。封顶 [`MAX_DEPTH`] 层。
const INDENT: f32 = 14.;
/// 缩进封顶：第 7 层和第 6 层画在同一列。
const MAX_DEPTH: usize = 6;
/// 圆钮直径。
const GLYPH: f32 = 22.;
/// 圆钮的点击区（横向）。竖向是整行高。
const HIT: f32 = 34.;
/// 行高下限。
const ROW_H: f32 = 50.;

impl Desktop {
    /// 进分支视图：根锁在这条会话上。
    ///
    /// 默认展开两层（根 + 直接子）—— 只展开一层看不出树，全展开又看不完。
    pub(crate) fn enter_branches(&mut self, root: i64, cx: &mut Context<Self>) {
        log::info!(
            "进分支视图：根 {}，后代 {} 条",
            root,
            self.descendant_count(root)
        );
        self.branches = true;
        self.branch_of = Some(root);
        let mut expanded = HashSet::new();
        expanded.insert(root);
        for child in self.children_of(root) {
            expanded.insert(child.id);
        }
        self.expanded = expanded;
        cx.notify();
    }

    pub(crate) fn exit_branches(&mut self, cx: &mut Context<Self>) {
        log::info!("回全部视图");
        self.branches = false;
        cx.notify();
    }

    /// 某个会话的直接子，按活跃排（`last.id` 降序，跟主列表一个道理）。
    pub(crate) fn children_of(&self, id: i64) -> Vec<&Session> {
        let mut kids: Vec<&Session> = self
            .sessions
            .iter()
            .filter(|s| s.parent.as_ref().map(|p| p.id) == Some(id))
            .collect();
        kids.sort_by(|a, b| {
            activity_of(b)
                .cmp(&activity_of(a))
                .then_with(|| b.id.cmp(&a.id))
        });
        kids
    }

    /// 底下所有后代（含更深层）的条数。`+N` 角标和标题都用它。
    pub(crate) fn descendant_count(&self, id: i64) -> usize {
        let mut n = 0usize;
        let mut stack = vec![id];
        let mut seen = HashSet::new();
        while let Some(parent) = stack.pop() {
            for kid in self
                .sessions
                .iter()
                .filter(|s| s.parent.as_ref().map(|p| p.id) == Some(parent))
            {
                // 引擎不该给环，但客户端别因为这个死循环。
                if seen.insert(kid.id) {
                    n += 1;
                    stack.push(kid.id);
                }
            }
        }
        n
    }

    fn toggle_expanded(&mut self, id: i64, cx: &mut Context<Self>) {
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
        cx.notify();
    }

    fn expand_all(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.branch_of else { return };
        let mut expanded = HashSet::new();
        expanded.insert(root);
        expanded.extend(self.sessions.iter().map(|s| s.id));
        self.expanded = expanded;
        cx.notify();
    }

    fn collapse_all(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.branch_of else { return };
        // 根留着展开：不然点「全收起」会连第一层都看不见，只剩空白。
        self.expanded = HashSet::from([root]);
        cx.notify();
    }

    /// 分支视图的左栏。
    pub(crate) fn render_branch_list(&self, root: i64, cx: &mut Context<Self>) -> AnyElement {
        let name = self
            .sessions
            .iter()
            .find(|s| s.id == root)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| format!("会话 {root}"));
        let total = self.descendant_count(root);

        let mut rows: Vec<AnyElement> = Vec::new();
        if total == 0 {
            rows.push(
                div()
                    .p(t().d(24.))
                    .text_size(t().fs(12.))
                    .text_color(rgb(MUTED))
                    .child("还没有分支")
                    .into_any_element(),
            );
        } else {
            for kid in self.children_of(root) {
                self.push_subtree(kid, 0, &mut rows, cx);
            }
        }

        div()
            .flex()
            .flex_col()
            .w(t().d(280.))
            .h_full()
            .bg(rgb(crate::theme::cur().p.list_bg))
            .child(
                div()
                    .p(t().d(12.))
                    .child(div().child("NousDesk"))
                    .child(div().text_size(t().fs(13.)).child(format!("{name} 的分支")))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(t().d(6.))
                            .text_size(t().fs(12.))
                            .text_color(rgb(MUTED))
                            .child(format!("{total} 条（含更深层）"))
                            .child(
                                div()
                                    // 全展开/全收起是文字按钮，别用图标让人猜。
                                    .id(ElementId::Name("expand-all".into()))
                                    .cursor_pointer()
                                    .text_color(rgb(t().p.link))
                                    .child("全展开")
                                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                                        this.expand_all(cx)
                                    })),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name("collapse-all".into()))
                                    .cursor_pointer()
                                    .text_color(rgb(t().p.link))
                                    .child("全收起")
                                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                                        this.collapse_all(cx)
                                    })),
                            )
                            .child(
                                // 路线图（Obsidian Graph View 风格弹窗）：画这棵
                                // 家族的力导向图。入口只在这里 —— 分支视图本来
                                // 就是「看这族从哪长出来的」那个地方。
                                div()
                                    .id(ElementId::Name("open-graph".into()))
                                    .cursor_pointer()
                                    .text_color(rgb(t().p.link))
                                    .child("⑂ 路线图")
                                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                                        if let Some(root) = this.branch_of {
                                            this.open_graph(root, cx);
                                        }
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    // `on_hover` 挂在 `Stateful` 上：先给 id。
                    .id(ElementId::Name("branch-viewport".into()))
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(t().d(0.))
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        this.bar_hover(crate::app::Bar::Branch, *hovered, cx)
                    }))
                    .child(
                        div()
                            .id(ElementId::Name("branch-scroll".into()))
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h(t().d(0.))
                            // 以前是 `overflow_hidden`：分支一多直接被切掉，滚轮也救不回来。
                            .overflow_y_scroll()
                            .track_scroll(&self.branch_scroll)
                            .children(rows),
                    )
                    .child(crate::app::scrollbar::overlay(
                        "branch-scrollbar",
                        &self.branch_scroll,
                        self.bar(crate::app::Bar::Branch).0,
                        self.bar(crate::app::Bar::Branch).1,
                    )),
            )
            .into_any_element()
    }

    fn push_subtree(
        &self,
        node: &Session,
        depth: usize,
        out: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        out.push(self.tree_row(node, depth, cx));
        if self.expanded.contains(&node.id) {
            for kid in self.children_of(node.id) {
                self.push_subtree(kid, depth + 1, out, cx);
            }
        }
    }

    fn tree_row(&self, s: &Session, depth: usize, cx: &mut Context<Self>) -> AnyElement {
        let id = s.id;
        let kids = self.descendant_count(id);
        let open = self.expanded.contains(&id);
        let selected = self.selected == Some(id);
        let indent = INDENT * (depth.min(MAX_DEPTH) as f32);

        // 圆钮：`+` / `−`。没有子会话时留空位（不出按钮），行的对齐才不会跳。
        let glyph = div()
            .size(px(GLYPH))
            .rounded(px(GLYPH / 2.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(t().fs(15.))
            .font_weight(FontWeight::BOLD)
            .text_color(rgb(t().p.text_2))
            .when(kids > 0, |el| {
                el.bg(rgb(t().p.panel)).border_1().border_color(rgb(t().p.line_strong))
            })
            .child(if kids == 0 {
                String::new()
            } else if open {
                "−".to_string()
            } else {
                "+".to_string()
            });

        // 点击区永远占着这一列（34px 宽 × 整行高），有没有子会话都在，行才对得齐。
        let mut caret = div()
            .flex_none()
            .w(px(HIT))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .id(ElementId::Name(format!("caret-{id}").into()))
            .children(if kids > 0 { Some(glyph) } else { None });
        if kids > 0 {
            caret = caret
                .cursor_pointer()
                .hover(|el| el.bg(rgb(t().p.line_strong)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                    // 圆钮只管展开；点行才是打开会话。别让事件冒到行上去。
                    cx.stop_propagation();
                    this.toggle_expanded(id, cx);
                }));
        }

        // 来源链：直接父在最前、根在最后（名字现取 —— 改名不断链）。
        let chain = lineage(&self.sessions, s);
        let direct = chain.first().cloned().unwrap_or_else(|| "?".to_string());
        let ancestors: String = chain.iter().skip(1).cloned().collect::<Vec<_>>().join(" ← ");
        let time = crate::app::when_text(s.updated_at);
        let sub = div()
            .truncate()
            .text_size(t().fs(12.))
            .text_color(rgb(MUTED))
            .child("↳ 分叉自 ".to_string())
            .when(!ancestors.is_empty(), |el| {
                el.child(format!("{ancestors} ← "))
            })
            .child(
                div()
                    .text_color(rgb(t().p.accent_fg))
                    .child(direct),
            )
            .when(time.is_some(), |el| {
                el.child(format!(" · {}", time.expect("刚查过"))))
            });
        div()
            .flex()
            .items_center()
            .min_h(px(ROW_H))
            .py(t().d(4.))
            .pr(t().d(10.))
            .border_b(t().d(1.))
            .border_color(rgb(t().p.line_strong))
            .when(selected, |el| el.bg(rgb(t().p.selected)))
            .child(div().flex_none().w(px(indent)))
            .child(caret)
            .child(
                div()
                    .flex_1()
                    .min_w(t().d(0.))
                    .flex()
                    .flex_col()
                    .gap(t().d(2.))
                    .child(div().truncate().child(s.name.clone()))
                    .child(sub),
            )
            .when(kids > 0 && !open, |el| {
                el.child(
                    div()
                        .flex_none()
                        .ml(t().d(6.))
                        .px(t().d(6.))
                        .rounded(t().r(8.))
                        .bg(rgb(t().p.warn_soft))
                        .text_size(t().fs(11.))
                        .text_color(rgb(t().p.warn))
                        .child(format!("+{kids}")),
                )
            })
            .id(ElementId::Name(format!("branch-{id}").into()))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                this.choose_session(id, cx);
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::lineage;
    use nous_engine::types::{Session, SessionParent};

    fn s(id: i64, name: &str, parent: Option<i64>) -> Session {
        Session {
            id,
            name: name.to_string(),
            parent: parent.map(|p| SessionParent { id: p, at: None }),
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
            extra: Default::default(),
        }
    }

    /// 来源链：直接父在最后、一路上溯到根（改名不断链 —— 名字只是显示值）。
    #[test]
    fn 来源链_直接父在最后_上溯到根() {
        let sessions = vec![
            s(1, "test5", None),
            s(2, "test5 · 从 bash 分叉", Some(1)),
            s(3, "性能调优", Some(2)),
            s(4, "缓存方案", Some(3)),
        ];
        assert_eq!(lineage(&sessions, &sessions[3]), vec!["性能调优", "test5 · 从 bash 分叉", "test5"]);
        assert_eq!(lineage(&sessions, &sessions[1]), vec!["test5"]);
        assert!(lineage(&sessions, &sessions[0]).is_empty(), "根没有来源");
    }

    /// 父会话不在列表里（分叉刚回来、列表还没刷）：链断在那，不 panic、不编名字。
    #[test]
    fn 来源链_父不在列表_用会话号() {
        let sessions = vec![s(4, "缓存方案", Some(3))];
        let chain = lineage(&sessions, &sessions[0]);
        assert_eq!(chain, vec!["会话 3"]);
    }
}
