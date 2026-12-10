//! 「工作空间」页：盒子树 + 资料段（外观稿 `demo/box/preview-v2.html` 的方案 A）。
//!
//! ## 形状
//!
//! 两栏，自己画完整个内容区（跟元素库一样，不是聊天页那种三栏）：
//!
//! - **左栏**：整棵树。一行一个盒子，缩进 = 层级（深度不限），组带 ▸/▾ 和尾斜杠，
//!   右缘是面积值（子树里的资料段数，组 = 子项之和）。点组名 = 进入（面包屑跟着走），
//!   高亮的是「你现在在哪一层」。可以整栏收起。
//! - **右栏**：选中盒子的资料段列表（名字 / 标签 / 正文）+ 「加一段」。
//!
//! ## 不做什么
//!
//! - **不自己算层级**：`parent` 链和路径都由 `nous_engine::boxes` 的纯函数算，
//!   这里只负责画和发请求。
//! - **不猜能力**：入口灰不灰走 `capability.rs` 的 `Feature::Workspace`，这一页不自己
//!   判 `/v1/capabilities`。
//! - **不缓存第二份真相**：状态只有 `BoxState` 一份（引擎回包 + 你正在打的那几个框）。
//!
//! ## 今天做到哪
//!
//! 读 + 建 + 改名 + 删 + 写段 + 删段都有；拖拽搬家、撤销栈还没做（引擎侧 `PATCH parent`
//! 已经在，界面先给菜单里的「搬到…」下一步）。

use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::StatefulInteractiveElement as _;
use gpui_kit::*;
use nous_engine::EngineError;
use nous_engine::boxes::{BoxEdit, BoxItem, BoxSection, BoxTree, NewBox, SectionWrite};

use crate::app::{Desktop, Tab};

fn t() -> crate::theme::Skin {
    crate::theme::cur()
}

fn muted() -> u32 {
    t().p.muted
}
fn line_color() -> u32 {
    t().p.line
}

/// 左栏默认宽；可收起。
const TREE_W: f32 = 300.;
/// 一行的高度（30 太高、24 太挤，跟元素库的行一个节距）。
const ROW_H: f32 = 30.;
/// 每深一级多缩进这么多。
const INDENT: f32 = 14.;

/// 工作空间页的全部状态。
pub(crate) struct BoxState {
    /// `GET /v1/boxes` 的回包。`None` = 还没拉到（或连不上）。
    pub tree: Option<BoxTree>,
    pub loading: bool,
    /// 整页级的错（连不上 / 500）。单条失败在 `notice` 里。
    pub error: Option<String>,
    /// 一次动作的失败或成功（轻提示）。
    pub notice: Option<String>,
    /// 当前选中（右栏看的是它）。
    pub selected: Option<u64>,
    /// 你在哪一层（进入某个组之后，盘面只画它）。空 = 根。
    pub focus: Vec<u64>,
    /// 左栏展开了哪些组。
    pub open: std::collections::BTreeSet<u64>,
    /// 左栏收起没有。
    pub side_open: bool,
    /// 正在改名的那个盒子（行内输入框）。
    pub renaming: Option<u64>,
    /// 正在写的那一段：`(盒子 id, 段名)`；`None` 且 `adding` = 还没起名字。
    pub editing_section: Option<(u64, String)>,
    pub adding: bool,
    /// 一次请求在飞（建 / 改 / 删 / 写段），按钮先灰掉防连点。
    pub busy: bool,

    /// 新建盒子的名字。
    pub new_name: Entity<InputState>,
    /// 行内改名。
    pub rename_input: Entity<InputState>,
    /// 资料段：名字 / 标签 / 正文。
    pub sec_name: Entity<InputState>,
    pub sec_kind: Entity<InputState>,
    pub sec_body: Entity<gpui_kit::component::input::TextareaState>,
}

impl BoxState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Desktop>) -> Self {
        let _ = cx;
        Self {
            tree: None,
            loading: false,
            error: None,
            notice: None,
            selected: None,
            focus: Vec::new(),
            open: std::collections::BTreeSet::new(),
            side_open: true,
            renaming: None,
            editing_section: None,
            adding: false,
            busy: false,
            new_name: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("新盒子的名字")
                    // 回车 = 建（事件订阅在 app.rs 的构造里）
                    .submit_on_enter(true)
            }),
            rename_input: cx.new(|cx| InputState::new(window, cx)),
            sec_name: cx.new(|cx| InputState::new(window, cx).placeholder("段名（盒子内唯一）")),
            sec_kind: cx.new(|cx| InputState::new(window, cx).placeholder("note / rule / list …")),
            sec_body: cx.new(|cx| TextareaState::new(window, cx).auto_grow(3, 12)),
        }
    }

    /// 拉过且没报错 —— 切回来不重拉。
    pub(crate) fn hydrated(&self) -> bool {
        self.tree.is_some()
    }

    /// 你现在所在的那一层（`focus` 的最后一项，或根）。
    pub(crate) fn here_id(&self) -> Option<u64> {
        self.focus.last().copied()
    }
}

impl Desktop {
    // ── 数据 ──────────────────────────────────────────────────

    /// 切进工作空间页 / 刷新。`force = false` 且已经拉过就不动。
    pub(crate) fn load_boxes(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.boxes.loading || (!force && self.boxes.hydrated()) {
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.boxes.error = Some("还没连上引擎 —— 去「≡ 更多」里重新连接".into());
            cx.notify();
            return;
        };
        self.boxes.loading = true;
        self.boxes.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = engine.boxes().await;
            let _ = this.update(cx, |this, cx| {
                this.boxes.loading = false;
                match result {
                    Ok(tree) => {
                        this.boxes.error = None;
                        // 选中 / 层级跨刷新保住：id 还在就留着，没了就清空（不猜）。
                        if this
                            .boxes
                            .selected
                            .is_some_and(|id| tree.find(id).is_none())
                        {
                            this.boxes.selected = None;
                        }
                        this.boxes.focus.retain(|id| tree.find(*id).is_some());
                        this.boxes.tree = Some(tree);
                        if this.boxes.selected.is_none() {
                            this.boxes.selected = this.boxes.here_id().or_else(|| {
                                this.boxes
                                    .tree
                                    .as_ref()
                                    .and_then(|t| t.roots().first().map(|b| b.id))
                            });
                        }
                    }
                    Err(e) => this.boxes.error = Some(format!("工作空间：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 一次写动作的收尾：成功重拉整棵树（面积值 / 深度都是引擎现算的），失败留原文。
    fn box_write_done(&mut self, result: Result<(), EngineError>, cx: &mut Context<Self>) {
        self.boxes.busy = false;
        match result {
            Ok(()) => {
                self.boxes.notice = None;
                self.load_boxes(true, cx);
            }
            Err(e) => {
                self.boxes.notice = Some(format!("{e}"));
                cx.notify();
            }
        }
    }

    /// 建一个盒子：建在你现在所在的那一层里（`focus` 的最后一项）。
    pub(crate) fn box_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.boxes.busy {
            return;
        }
        let name = self.boxes.new_name.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.boxes.notice = Some("名字不能为空".into());
            cx.notify();
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.boxes.notice = Some("还没连上引擎".into());
            cx.notify();
            return;
        };
        let new = NewBox {
            parent: self.boxes.here_id(),
            name,
            description: String::new(),
        };
        self.boxes.busy = true;
        cx.spawn(async move |this, cx| {
            let result = engine.box_create(&new).await.map(|_| ());
            let _ = this.update(cx, |this, cx| this.box_write_done(result, cx));
        })
        .detach();
    }

    /// 改名（行内输入框提交）。
    pub(crate) fn box_rename(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.boxes.busy {
            return;
        }
        let name = self.boxes.rename_input.read(cx).value().trim().to_string();
        self.boxes.renaming = None;
        if name.is_empty() {
            self.boxes.notice = Some("名字不能为空".into());
            cx.notify();
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.boxes.notice = Some("还没连上引擎".into());
            cx.notify();
            return;
        };
        self.boxes.busy = true;
        cx.spawn(async move |this, cx| {
            let edit = BoxEdit {
                name: Some(name),
                ..Default::default()
            };
            let result = engine.box_edit(id, &edit).await.map(|_| ());
            let _ = this.update(cx, |this, cx| this.box_write_done(result, cx));
        })
        .detach();
    }

    /// 删一个盒子：引擎连子树与段一起删（`ON DELETE CASCADE`），界面不自己算。
    pub(crate) fn box_delete(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.boxes.busy {
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.boxes.notice = Some("还没连上引擎".into());
            cx.notify();
            return;
        };
        self.boxes.busy = true;
        cx.spawn(async move |this, cx| {
            let result = engine.box_delete(id).await.map(|_| ());
            let _ = this.update(cx, |this, cx| {
                this.boxes.focus.retain(|f| *f != id);
                if this.boxes.selected == Some(id) {
                    this.boxes.selected = None;
                }
                this.box_write_done(result, cx);
            });
        })
        .detach();
    }

    /// 写一段资料：`editing_section` 有了就是覆盖，`adding` 就是新建。
    pub(crate) fn box_section_save(&mut self, cx: &mut Context<Self>) {
        if self.boxes.busy {
            return;
        }
        let Some(box_id) = self.boxes.selected else {
            self.boxes.notice = Some("先选一个盒子".into());
            cx.notify();
            return;
        };
        let name = self.boxes.sec_name.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.boxes.notice = Some("段名不能为空".into());
            cx.notify();
            return;
        }
        let kind = self.boxes.sec_kind.read(cx).value().to_string();
        let body = self.boxes.sec_body.read(cx).value().to_string();
        let Some(engine) = self.engine.clone() else {
            self.boxes.notice = Some("还没连上引擎".into());
            cx.notify();
            return;
        };
        let write = SectionWrite {
            name: None,
            kind: Some(kind),
            body: Some(body),
        };
        self.boxes.busy = true;
        cx.spawn(async move |this, cx| {
            let result = engine
                .box_section_write(box_id, &name, &write)
                .await
                .map(|_| ());
            let _ = this.update(cx, |this, cx| {
                this.boxes.adding = false;
                this.boxes.editing_section = None;
                this.box_write_done(result, cx);
            });
        })
        .detach();
    }

    /// 删一段。
    pub(crate) fn box_section_delete(&mut self, box_id: u64, name: String, cx: &mut Context<Self>) {
        if self.boxes.busy {
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.boxes.notice = Some("还没连上引擎".into());
            cx.notify();
            return;
        };
        self.boxes.busy = true;
        cx.spawn(async move |this, cx| {
            let result = engine.box_section_delete(box_id, &name).await.map(|_| ());
            let _ = this.update(cx, |this, cx| {
                if this
                    .boxes
                    .editing_section
                    .as_ref()
                    .is_some_and(|(_, n)| *n == name)
                {
                    this.boxes.editing_section = None;
                }
                this.box_write_done(result, cx);
            });
        })
        .detach();
    }

    /// 选中一个盒子（右栏换成它的段）。组顺手展开。
    pub(crate) fn box_select(&mut self, id: u64, cx: &mut Context<Self>) {
        self.boxes.selected = Some(id);
        self.boxes.open.insert(id);
        self.boxes.adding = false;
        self.boxes.editing_section = None;
        cx.notify();
    }

    /// 进入一个组：盘面 / 树上都以它为根，面包屑多一段。
    pub(crate) fn box_enter(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.boxes.focus.last() == Some(&id) {
            return;
        }
        self.boxes.focus.push(id);
        self.boxes.open.insert(id);
        self.boxes.selected = Some(id);
        cx.notify();
    }

    /// 面包屑：回到第 n 段（`None` = 根）。
    pub(crate) fn box_jump(&mut self, depth: Option<usize>, cx: &mut Context<Self>) {
        match depth {
            Some(n) => self.boxes.focus.truncate(n + 1),
            None => self.boxes.focus.clear(),
        }
        cx.notify();
    }

    /// 开始行内改名：把当前名字塞进输入框。
    pub(crate) fn box_begin_rename(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self
            .boxes
            .tree
            .as_ref()
            .and_then(|tree| tree.find(id))
            .map(|node| node.name.clone())
            .unwrap_or_default();
        self.boxes.renaming = Some(id);
        self.boxes
            .rename_input
            .update(cx, |input, cx| input.set_value(name, window, cx));
        cx.notify();
    }

    /// 开始写一段：已有的段先把三个框填好。
    pub(crate) fn box_begin_section(
        &mut self,
        box_id: u64,
        section: Option<&BoxSection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.boxes.adding = section.is_none();
        self.boxes.editing_section = section.map(|s| (box_id, s.name.clone()));
        let (name, kind, body) = section
            .map(|s| (s.name.clone(), s.kind.clone(), s.body.clone()))
            .unwrap_or_default();
        self.boxes
            .sec_name
            .update(cx, |input, cx| input.set_value(name, window, cx));
        self.boxes
            .sec_kind
            .update(cx, |input, cx| input.set_value(kind, window, cx));
        self.boxes
            .sec_body
            .update(cx, |input, cx| input.set_value(body, window, cx));
        cx.notify();
    }

    /// 进这一页：切到 `Tab::Boxes` 并拉起数据。rail 与调试开关共用它。
    pub(crate) fn open_boxes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab(Tab::Boxes, cx);
        self.load_boxes(false, cx);
        let focus = self.boxes.new_name.clone();
        focus.update(cx, |input, cx| input.focus(window, cx));
    }
}

// ── 渲染 ──────────────────────────────────────────────────────

pub(crate) fn render(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let busy = desk.boxes.busy; // 先拷贝：下面 `st` 借住 desk，再借 desk 判忙会冲突
    let st = &desk.boxes;
    let mut root = div()
        .flex()
        .flex_row()
        .flex_1()
        .h_full()
        .min_w(t().d(0.))
        .bg(rgb(t().p.panel));

    if st.side_open {
        root = root.child(render_tree(desk, cx));
    }
    root = root.child(render_detail(desk, cx));

    if let Some(notice) = st.notice.as_deref() {
        root = div().relative().flex().flex_1().h_full().child(root).child(
            div()
                .absolute()
                .bottom(t().d(12.))
                .left(t().d(12.))
                .px(t().d(10.))
                .py(t().d(6.))
                .rounded(t().r(7.))
                .bg(rgb(t().p.danger_soft))
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.danger_fg))
                .child(notice.to_string()),
        );
    }
    root.into_any_element()
}

/// 左栏：整棵树的清单形态。
fn render_tree(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let busy = desk.boxes.busy; // 同 render：先拷贝再借
    let st = &desk.boxes;
    let mut col = div()
        .w(t().d(TREE_W))
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .border_r(t().d(1.))
        .border_color(rgb(line_color()))
        .bg(rgb(t().p.list_bg));

    // 标题行：名字 + 条数 + 建 / 收
    col =
        col.child(
            div()
                .h(t().d(48.))
                .flex()
                .items_center()
                .gap(t().d(6.))
                .px(t().d(12.))
                .border_b(t().d(1.))
                .border_color(rgb(line_color()))
                .child(div().text_size(t().fs(13.)).child("工作空间"))
                .child(div().text_size(t().fs(11.)).text_color(rgb(muted())).child(
                    match &st.tree {
                        Some(tree) => format!("{} 个", tree.count),
                        None => "—".to_string(),
                    },
                ))
                .child(div().flex_1())
                .child(
                    div()
                        .id("box-side-close")
                        .size(t().d(24.))
                        .rounded(t().r(5.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(t().fs(12.))
                        .text_color(rgb(muted()))
                        .hover(|el| el.bg(rgb(t().p.hover)))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.boxes.side_open = false;
                            cx.notify();
                        }))
                        .child("‹"),
                ),
        );

    // 整页级的错
    if let Some(err) = st.error.as_deref().or(desk.error.as_deref()) {
        col = col.child(
            div()
                .mx(t().d(12.))
                .my(t().d(8.))
                .p(t().d(10.))
                .rounded(t().r(7.))
                .bg(rgb(t().p.danger_soft))
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.danger_fg))
                .child(err.to_string()),
        );
    }

    // 行：按树展开（open 集合）
    let mut rows: Vec<AnyElement> = Vec::new();
    if let Some(tree) = &st.tree {
        let here = st.here_id();
        for root in tree.roots() {
            push_rows(tree, root, 0, here, st, cx, &mut rows);
        }
    } else if !st.loading {
        rows.push(
            div()
                .px(t().d(12.))
                .py(t().d(10.))
                .text_size(t().fs(12.))
                .text_color(rgb(muted()))
                .child("还没有盒子。下面建第一个。")
                .into_any_element(),
        );
    }
    col = col.child(
        div()
            .id("box-tree-scroll")
            .flex_1()
            .overflow_y_scroll()
            .py(t().d(4.))
            .px(t().d(8.))
            .children(rows),
    );

    // 底部：新建盒子
    col = col.child(
        div()
            .border_t(t().d(1.))
            .border_color(rgb(line_color()))
            .p(t().d(8.))
            .flex()
            .gap(t().d(6.))
            .child(div().flex_1().child(Input::new(&st.new_name).small()))
            .child(
                div()
                    .id("box-create")
                    .px(t().d(8.))
                    .rounded(t().r(6.))
                    .border(t().d(1.))
                    .border_color(rgb(line_color()))
                    .text_size(t().fs(12.))
                    .flex()
                    .items_center()
                    // `when` 只是条件渲染：`on_click` 要无条件挂在最外层，
                    // 否则 `Div` 的类型会因分支不同而变（E0599 就是这么来的）。
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        if !this.boxes.busy {
                            this.box_create(window, cx)
                        }
                    }))
                    .when(busy, |el| el.opacity(0.5))
                    .child("＋"),
            ),
    );
    col.into_any_element()
}

/// 递归摊平树（只摊开着的组）。深度不限：递归跟着 `parent` 走。
fn push_rows(
    tree: &BoxTree,
    node: &BoxItem,
    depth: usize,
    here: Option<u64>,
    st: &BoxState,
    cx: &mut Context<Desktop>,
    rows: &mut Vec<AnyElement>,
) {
    let kids = node.children_ids(&tree.boxes);
    let has_kids = !kids.is_empty();
    let node_id = node.id;
    let open = st.open.contains(&node.id);
    let selected = st.selected == Some(node.id);
    let is_here = here == Some(node.id);
    let weight = node.weight(&tree.boxes);
    let renaming = st.renaming == Some(node.id);

    let mut row = div()
        .id(ElementId::Name(format!("box-row-{}", node.id).into()))
        .h(t().d(ROW_H))
        .rounded(t().r(6.))
        .flex()
        .items_center()
        .gap(t().d(4.))
        .pl(t().d(6. + depth as f32 * INDENT))
        .pr(t().d(6.))
        .text_size(t().fs(12.5))
        .when(is_here, |el| el.bg(rgb(t().p.accent_soft)))
        .when(!is_here, |el| el.hover(|el| el.bg(rgb(t().p.hover))))
        .when(selected && !is_here, |el| el.bg(rgb(t().p.selected)))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            // 组：点名字 = 进入（与 demo / Treemap 同一条肌肉记忆）；右栏跟着选中它。
            this.box_select(node.id, cx);
            if !kids.is_empty() {
                this.box_enter(node.id, cx);
            }
        }));

    // ▸/▾
    row = row.child(
        div()
            // `on_click` 只在 `Stateful`（点过 `.id()` 的）上才有：先给身份，再挂点击。
            .id(ElementId::Name(format!("box-tw-{node_id}").into()))
            .w(t().d(14.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(t().fs(10.))
            .text_color(rgb(muted()))
            // 同上面的规矩：`on_click` 无条件挂，条件放进回调里（when 分支会换掉 Div 的类型）。
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if !has_kids {
                    return;
                }
                if !this.boxes.open.remove(&node_id) {
                    this.boxes.open.insert(node_id);
                }
                cx.notify();
            }))
            .child(if kids.is_empty() {
                ""
            } else if open {
                "▾"
            } else {
                "▸"
            }),
    );
    // 颜色点：按同级序号取 8 个序列色之一（与 Treemap 的分支分色同一个意思）。
    row = row.child(
        div()
            .size(t().d(8.))
            .rounded(t().r(2.))
            .bg(rgb(branch_color(tree, node.id))),
    );

    if renaming {
        let input = st.rename_input.clone();
        row = row.child(
            div()
                .flex_1()
                .child(Input::new(&input).small().cleanable(false)),
        );
    } else {
        let label = if kids.is_empty() {
            node.name.clone()
        } else {
            format!("{}/", node.name)
        };
        row = row.child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .overflow_hidden()
                .text_ellipsis()
                .when(kids.is_empty(), |el| el.text_color(rgb(t().p.text_2)))
                .child(label),
        );
    }
    row = row.child(
        div()
            .flex_none()
            .text_size(t().fs(11.))
            .text_color(rgb(muted()))
            .child(weight.to_string()),
    );
    rows.push(row.into_any_element());

    if open {
        for kid in kids.iter().filter_map(|id| tree.find(*id)) {
            push_rows(tree, kid, depth + 1, here, st, cx, rows);
        }
    }
}

/// 一个盒子的分支色：同级里的第几个 → 8 个序列色（深一层的继承父色，与 Treemap 一致）。
fn branch_color(tree: &BoxTree, id: u64) -> u32 {
    const SERIES: [u32; 8] = [
        0xd14d41, 0xda702c, 0xd0a215, 0x879a39, 0x3aa99f, 0x4385be, 0x8b7ec8, 0xce5d97,
    ];
    let Some(node) = tree.find(id) else {
        return SERIES[0];
    };
    let siblings: Vec<u64> = match node.parent {
        Some(parent) => tree
            .find(parent)
            .map(|p| p.children_ids(&tree.boxes))
            .unwrap_or_default(),
        None => tree.roots().iter().map(|r| r.id).collect(),
    };
    let index = siblings.iter().position(|s| *s == id).unwrap_or(0);
    SERIES[index % SERIES.len()]
}

/// 右栏：选中盒子的资料段 + 编辑区。
fn render_detail(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let busy = desk.boxes.busy; // 同 render：先拷贝再借
    let st = &desk.boxes;
    // 整份拷贝而不是借 `st`：下面渲染出来的 AnyElement 不带生命周期，
    // 闭包里再借用 `st` 就会报「lifetime may not live long enough」。
    let node = st.tree.as_ref().and_then(|tree| {
        st.selected
            .and_then(|id| tree.find(id).map(|n| (tree, n.clone())))
    });

    let mut col = div()
        .flex_1()
        .min_w(t().d(0.))
        .h_full()
        .flex()
        .flex_col()
        .bg(rgb(t().p.panel));

    let Some((tree, node)) = node else {
        return col
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(t().d(40.))
                    .text_size(t().fs(12.5))
                    .text_color(rgb(muted()))
                    .child("左边选一个盒子，这里看它的资料段。盒子可以一层套一层，深度不限。"),
            )
            .into_any_element();
    };

    let path = tree.path_of(node.id).join(" / ");
    // 顶栏：路径 + 改名 / 删除 / 打开左栏
    col =
        col.child(
            div()
                .h(t().d(48.))
                .flex()
                .items_center()
                .gap(t().d(8.))
                .px(t().d(14.))
                .border_b(t().d(1.))
                .border_color(rgb(line_color()))
                .when(!st.side_open, |el| {
                    el.child(
                        div()
                            .id("box-side-open")
                            .px(t().d(6.))
                            .rounded(t().r(5.))
                            .text_size(t().fs(12.))
                            .text_color(rgb(muted()))
                            .hover(|el| el.bg(rgb(t().p.hover)))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.boxes.side_open = true;
                                cx.notify();
                            }))
                            .child("☰"),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(path),
                )
                .child(
                    div()
                        .id("box-rename")
                        .px(t().d(8.))
                        .py(t().d(3.))
                        .rounded(t().r(6.))
                        .text_size(t().fs(12.))
                        .border(t().d(1.))
                        .border_color(rgb(line_color()))
                        .hover(|el| el.bg(rgb(t().p.hover)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.box_begin_rename(node.id, window, cx)
                        }))
                        .child("改名"),
                )
                .child(
                    div()
                        .id("box-delete")
                        .px(t().d(8.))
                        .py(t().d(3.))
                        .rounded(t().r(6.))
                        .text_size(t().fs(12.))
                        .text_color(rgb(t().p.danger_fg))
                        .border(t().d(1.))
                        .border_color(rgb(line_color()))
                        .hover(|el| el.bg(rgb(t().p.danger_soft)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.box_delete(node.id, cx)
                        }))
                        .child("删除"),
                ),
        );

    // 段列表
    let mut list = div()
        .id("box-sections")
        .flex_1()
        .overflow_y_scroll()
        .p(t().d(14.))
        .flex()
        .flex_col()
        .gap(t().d(8.));
    if node.sections.is_empty() {
        list = list.child(
            div()
                .p(t().d(10.))
                .text_size(t().fs(12.))
                .text_color(rgb(muted()))
                .child("这个盒子还没有资料段。空盒子在 Treemap 上按 1 算面积，不会消失。"),
        );
    }
    for section in &node.sections {
        let box_id = node.id;
        // 两个闭包各要一份：同一份会在「改」的闭包之后被移走（E0382）。
        let name = section.name.clone();
        let name_for_edit = name.clone();
        list = list.child(
            div()
                .rounded(t().r(8.))
                .border(t().d(1.))
                .border_color(rgb(line_color()))
                .p(t().d(10.))
                .flex()
                .flex_col()
                .gap(t().d(4.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(t().d(6.))
                        .child(
                            div()
                                .text_size(t().fs(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(section.name.clone()),
                        )
                        .when(!section.kind.is_empty(), |el| {
                            el.child(
                                div()
                                    .px(t().d(6.))
                                    .rounded(t().r(8.))
                                    .bg(rgb(t().p.accent_soft))
                                    .text_size(t().fs(10.))
                                    .text_color(rgb(t().p.accent_fg))
                                    .child(section.kind.clone()),
                            )
                        })
                        .child(div().flex_1())
                        .child(
                            div()
                                .id(ElementId::Name(
                                    format!("box-sec-edit-{}", section.name).into(),
                                ))
                                .px(t().d(4.))
                                .rounded(t().r(4.))
                                .text_size(t().fs(11.))
                                .text_color(rgb(muted()))
                                .hover(|el| el.bg(rgb(t().p.hover)))
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    let section = this
                                        .boxes
                                        .tree
                                        .as_ref()
                                        .and_then(|tree| tree.find(box_id))
                                        .and_then(|b| {
                                            b.sections
                                                .iter()
                                                .find(|s| s.name == name_for_edit)
                                                .cloned()
                                        });
                                    this.box_begin_section(box_id, section.as_ref(), window, cx);
                                }))
                                .child("改"),
                        )
                        .child(
                            div()
                                .id(ElementId::Name(
                                    format!("box-sec-del-{}", section.name).into(),
                                ))
                                .px(t().d(4.))
                                .rounded(t().r(4.))
                                .text_size(t().fs(11.))
                                .text_color(rgb(muted()))
                                .hover(|el| el.bg(rgb(t().p.danger_soft)))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.box_section_delete(box_id, name.clone(), cx)
                                }))
                                .child("×"),
                        ),
                )
                .when(!section.body.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(t().fs(12.))
                            .text_color(rgb(t().p.text_2))
                            .child(section.body.clone()),
                    )
                }),
        );
    }
    col = col.child(list);

    // 编辑器：加 / 改一段
    let editing = st.adding || st.editing_section.is_some();
    let mut editor = div()
        .border_t(t().d(1.))
        .border_color(rgb(line_color()))
        .p(t().d(12.))
        .flex()
        .flex_col()
        .gap(t().d(6.));
    if !editing {
        editor = editor.child(
            div()
                .id("box-sec-new")
                .h(t().d(30.))
                .rounded(t().r(7.))
                .border(t().d(1.))
                .border_color(rgb(line_color()))
                .flex()
                .items_center()
                .justify_center()
                .text_size(t().fs(12.))
                .text_color(rgb(muted()))
                .hover(|el| el.bg(rgb(t().p.hover)))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    let box_id = this.boxes.selected.unwrap_or_default();
                    this.box_begin_section(box_id, None, window, cx);
                }))
                .child("＋ 加一段资料"),
        );
    } else {
        editor = editor
            .child(Input::new(&st.sec_name).small())
            .child(Input::new(&st.sec_kind).small())
            .child(Textarea::new(&st.sec_body))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(t().d(6.))
                    .child(
                        div()
                            .id("box-sec-cancel")
                            .px(t().d(8.))
                            .py(t().d(3.))
                            .rounded(t().r(6.))
                            .text_size(t().fs(12.))
                            .text_color(rgb(muted()))
                            .hover(|el| el.bg(rgb(t().p.hover)))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.boxes.adding = false;
                                this.boxes.editing_section = None;
                                cx.notify();
                            }))
                            .child("取消"),
                    )
                    .child(
                        div()
                            .id("box-sec-save")
                            .px(t().d(10.))
                            .py(t().d(3.))
                            .rounded(t().r(6.))
                            .text_size(t().fs(12.))
                            .bg(rgb(t().p.accent))
                            .text_color(rgb(t().p.on_accent))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                if !this.boxes.busy {
                                    this.box_section_save(cx)
                                }
                            }))
                            .when(busy, |el| el.opacity(0.5))
                            .child("保存"),
                    ),
            );
    }
    col = col.child(editor);
    col.into_any_element()
}
