//! 「工作空间」页：盒子树 + Treemap 盘面（外观稿 `demo/box/preview-v2.html`，用户已确认）。
//!
//! ## 形状
//!
//! 两栏，自己画完整个内容区（跟元素库一样，不是聊天页那种三栏）：
//!
//! - **左列**：整棵树，形态照 Treemap 仓的清单：弯角肘线、每层 16px 缩进、32px 行高、
//!   点组名 = 进入、双击原地改名、每行 `•••` 菜单、右缘统一显示面积值。
//! - **主区**：顶栏（面包屑 + 总计 + 撤销）下面**整块是 Treemap**。面积 = 资料段数
//!   （空盒子按 1），层级不限：每一层都在父块的内部矩形里再排一次。
//!
//! ## 不做什么
//!
//! - **不自己算层级**：`parent` 链和路径都由 `nous_engine::boxes` 的纯函数算，
//!   这里只负责画和发请求。
//! - **不猜能力**：入口灰不灰走 `capability.rs` 的 `Feature::Workspace`。
//! - **不缓存第二份真相**：状态只有 `BoxState` 一份（引擎回包 + 你正在打的那几个框）。
//!
//! ## 今天做到哪
//!
//! 读 / 建 / 改名 / 删 / 写段 / 删段 / 进组 / 面包屑 / 菜单（右键与 `•••`）/ 键盘
//! （↑↓ Home End Esc F2 Del Ctrl+K Ctrl+Z）/ 查找 / 原地改名（`isComposing` 时不提交）。
//! 盘面的面积值来自引擎的段数；拖拽搬家与「自定义权重」还没做（引擎侧 `PATCH parent`
//! 已经在）。

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::StatefulInteractiveElement as _;
use gpui_kit::*;
use nous_engine::EngineError;
use nous_engine::boxes::{BoxEdit, BoxItem, BoxSection, BoxTree, NewBox, SectionWrite};

use crate::app::{Desktop, Tab};
use crate::boxes_layout::{Rect, squarify};

fn t() -> crate::theme::Skin {
    crate::theme::cur()
}

fn muted() -> u32 {
    t().p.muted
}
fn line_color() -> u32 {
    t().p.line
}

/// 左列默认宽；可收起。
const TREE_W: f32 = 248.;
/// 一行的高度：与 Treemap 仓的清单一致。
const ROW_H: f32 = 32.;
/// 每深一级多缩进这么多（Treemap 仓：16px × 层）。
const INDENT: f32 = 16.;
/// 盘面外圈留白。
const BOARD_PAD: f32 = 10.;
/// 同级块之间的缝。
const GAP: f32 = 2.;
/// 组块内边距（标题带之下的内容区）。
const SIDE: f32 = 6.;

/// 一个盒子的分支色：同级里的第几个 → 8 个序列色（深一层继承父色，与 Treemap 一致）。
fn series_color(index: usize) -> u32 {
    const SERIES: [u32; 8] = [
        0xd14d41, 0xda702c, 0xd0a215, 0x879a39, 0x3aa99f, 0x4385be, 0x8b7ec8, 0xce5d97,
    ];
    SERIES[index % SERIES.len()]
}

/// 半透明混进底色：`alpha` 0..1。Treemap 的块是「同色浅底 + 深字」，不是实心色块。
fn tint(hex: u32, alpha: f32, bg: u32) -> u32 {
    let (r, g, b) = ((hex >> 16) & 0xff, (hex >> 8) & 0xff, hex & 0xff);
    let (br, bg_, bb) = ((bg >> 16) & 0xff, (bg >> 8) & 0xff, bg & 0xff);
    let mix = |a: u32, b: u32| (a as f32 * alpha + b as f32 * (1. - alpha)).round() as u32;
    (mix(r, br) << 16) | (mix(g, bg_) << 8) | mix(b, bb)
}

/// 盘面上的一格（树里的一行 / 盘面的一块共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoxWhere {
    Tree,
    Board,
}

/// 菜单里的一项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoxMenuEntry {
    Rename,
    CopyName,
    CopyPath,
    Enter,
    NewLeaf,
    NewGroup,
    Delete,
}

/// 菜单全文（顺序就是屏幕上从上到下的顺序）。
fn menu_lines(has_kids: bool, is_root: bool) -> Vec<Option<BoxMenuEntry>> {
    let mut out = vec![
        Some(BoxMenuEntry::Rename),
        Some(BoxMenuEntry::CopyName),
        Some(BoxMenuEntry::CopyPath),
    ];
    if has_kids {
        out.push(Some(BoxMenuEntry::Enter));
    }
    out.push(None);
    out.push(Some(BoxMenuEntry::NewLeaf));
    out.push(Some(BoxMenuEntry::NewGroup));
    out.push(None);
    // 根永远不删（与 Treemap 一致）：菜单里干脆不出现，而不是点了报错。
    if !is_root {
        out.push(Some(BoxMenuEntry::Delete));
    }
    out
}

fn menu_label(entry: BoxMenuEntry) -> &'static str {
    match entry {
        BoxMenuEntry::Rename => "重命名",
        BoxMenuEntry::CopyName => "复制名字",
        BoxMenuEntry::CopyPath => "复制路径",
        BoxMenuEntry::Enter => "进入",
        BoxMenuEntry::NewLeaf => "＋ 块（在里面）",
        BoxMenuEntry::NewGroup => "＋ 组（在里面）",
        BoxMenuEntry::Delete => "删除",
    }
}

/// 行尾的灰色键帽。
fn menu_key(entry: BoxMenuEntry) -> Option<&'static str> {
    match entry {
        BoxMenuEntry::Rename => Some("F2"),
        BoxMenuEntry::Delete => Some("Del"),
        _ => None,
    }
}

fn menu_is_danger(entry: BoxMenuEntry) -> bool {
    entry == BoxMenuEntry::Delete
}

/// 浮层菜单：位置（盘面内坐标）+ 作用对象 + 键盘焦点。
pub(crate) struct BoxMenu {
    pub id: u64,
    pub x: f32,
    pub y: f32,
    /// 键盘焦点在第几项（只数可执行项）。
    pub on: usize,
}

/// 查找框。
pub(crate) struct BoxFind {
    pub query: String,
    /// 命中的盒子 id（按名字 / 路径）。
    pub hits: Vec<u64>,
    /// 键盘焦点在第几条命中。
    pub on: usize,
}

impl BoxFind {
    fn new() -> Self {
        Self {
            query: String::new(),
            hits: Vec::new(),
            on: 0,
        }
    }
}

/// 工作空间页的全部状态。
pub(crate) struct BoxState {
    /// `GET /v1/boxes` 的回包。`None` = 还没拉到（或连不上）。
    pub tree: Option<BoxTree>,
    pub loading: bool,
    /// 整页级的错（连不上 / 500）。单条失败在 `notice` 里。
    pub error: Option<String>,
    /// 一次动作的失败或成功（轻提示）。
    pub notice: Option<String>,
    /// 当前选中（右栏 / 键盘流看的是它）。
    pub selected: Option<u64>,
    /// 你在哪一层（进入某个组之后，盘面只画它）。空 = 根。
    pub focus: Vec<u64>,
    /// 左列展开了哪些组。
    pub open: std::collections::BTreeSet<u64>,
    /// 左列收起没有。
    pub side_open: bool,
    /// 正在改名的那个盒子（行内输入框）+ 在哪一栏改的。
    pub renaming: Option<u64>,
    pub renaming_where: BoxWhere,
    /// 正在写的那一段：`(盒子 id, 段名)`；`None` 且 `adding` = 还没起名字。
    pub editing_section: Option<(u64, String)>,
    pub adding: bool,
    /// 一次请求在飞（建 / 改 / 删 / 写段），按钮先灰掉防连点。
    pub busy: bool,
    /// 盘面悬停在哪一块上（画一圈高亮）。
    pub hover: Option<u64>,
    /// 右键 / `•••` 打开的菜单。
    pub menu: Option<BoxMenu>,
    /// Ctrl+K 的查找框。
    pub find: Option<BoxFind>,
    /// 刚跳过去的那一块闪一下。
    pub flash: Option<u64>,
    /// 盘面尺寸（上一次画时的 bounds）：菜单 / 点击命中都要它。
    ///
    /// 用 `Rc<Cell<_>>` 而不是普通字段：paint 里要写它，但**不能**动 app 状态
    /// （`entity.update` 会触发重绘 → 再写 → 无限重绘）。写 cell 不通知，没有循环。
    pub board: std::rc::Rc<std::cell::Cell<Rect>>,
    /// 撤销栈：每一步之前的整棵树（引擎回包的快照）。
    ///
    /// 只在本次会话里有：没有端点的东西不假装落库（重开就没了，菜单里也不提）。
    pub past: Vec<BoxTree>,

    /// 新建盒子的名字。
    pub new_name: Entity<InputState>,
    /// 行内改名。
    pub rename_input: Entity<InputState>,
    /// Ctrl+K 的查找框（输入在 `BoxFind::query` 之外还留一份实体，才能真打字）。
    pub find_input: Entity<InputState>,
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
            renaming_where: BoxWhere::Tree,
            editing_section: None,
            adding: false,
            busy: false,
            hover: None,
            menu: None,
            find: None,
            flash: None,
            board: std::rc::Rc::new(std::cell::Cell::new(Rect::new(0., 0., 0., 0.))),
            past: Vec::new(),
            new_name: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("新盒子的名字")
                    // 回车 = 建（事件订阅在 app.rs 的构造里）
                    .submit_on_enter(true)
            }),
            rename_input: cx.new(|cx| InputState::new(window, cx)),
            find_input: cx.new(|cx| InputState::new(window, cx).placeholder("按名字或路径找一块…")),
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

    /// 当前这一层里、从左列自上而下展开着的行（键盘 ↑↓ 走的就是这一串）。
    pub(crate) fn visible_rows(&self) -> Vec<u64> {
        let Some(tree) = &self.tree else {
            return Vec::new();
        };
        let mut out = Vec::new();
        fn walk(
            tree: &BoxTree,
            node: &BoxItem,
            open: &std::collections::BTreeSet<u64>,
            out: &mut Vec<u64>,
        ) {
            out.push(node.id);
            if open.contains(&node.id) {
                for kid in node.children_ids(&tree.boxes) {
                    if let Some(kid) = tree.find(kid) {
                        walk(tree, kid, open, out);
                    }
                }
            }
        }
        for root in tree.roots() {
            walk(tree, root, &self.open, &mut out);
        }
        out
    }

    /// 焦点行上下走一格（`delta` = ±1），到头就停在头。
    pub(crate) fn step(&mut self, delta: isize) {
        let rows = self.visible_rows();
        if rows.is_empty() {
            return;
        }
        let at = self
            .selected
            .and_then(|id| rows.iter().position(|r| *r == id));
        let next = match at {
            Some(i) => (i as isize + delta).clamp(0, rows.len() as isize - 1) as usize,
            None => 0,
        };
        self.selected = Some(rows[next]);
    }

    /// 焦点行跳到最上 / 最下。
    pub(crate) fn jump_edge(&mut self, last: bool) {
        let rows = self.visible_rows();
        if let Some(id) = if last { rows.last() } else { rows.first() } {
            self.selected = Some(*id);
        }
    }

    /// 查找：按名字或路径（路径 = `工作台 / 前端 / 组件库`），不区分大小写。
    pub(crate) fn refind(&mut self) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        let Some(tree) = self.tree.as_ref() else {
            find.hits.clear();
            return;
        };
        let q = find.query.trim().to_lowercase();
        find.hits = if q.is_empty() {
            Vec::new()
        } else {
            tree.boxes
                .iter()
                .filter(|node| {
                    let path = tree.path_of(node.id).join(" / ").to_lowercase();
                    node.name.to_lowercase().contains(&q) || path.contains(&q)
                })
                .map(|node| node.id)
                .collect()
        };
        find.on = find.on.min(find.hits.len().saturating_sub(1));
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
                        this.boxes.refind();
                    }
                    Err(e) => this.boxes.error = Some(format!("工作空间：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 一次写动作的收尾：成功重拉整棵树（面积值 / 深度都是引擎现算的），失败留原文。
    ///
    /// `before` 是这一步之前的树：成功才进撤销栈（失败的那一步不该能撤）。
    fn box_write_done(
        &mut self,
        result: Result<(), EngineError>,
        before: Option<BoxTree>,
        cx: &mut Context<Self>,
    ) {
        self.boxes.busy = false;
        match result {
            Ok(()) => {
                self.boxes.notice = None;
                if let Some(before) = before {
                    self.boxes.past.push(before);
                    // 栈不封顶会长到整页内存：100 步足够人反悔。
                    if self.boxes.past.len() > 100 {
                        self.boxes.past.remove(0);
                    }
                }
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
        let before = self.boxes.tree.clone();
        self.boxes.busy = true;
        // 输入框先清掉：`window` 只在方法体里有效，带不进异步闭包（E0521）。
        self.boxes
            .new_name
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.spawn(async move |this, cx| {
            let result = engine.box_create(&new).await.map(|_| ());
            let _ = this.update(cx, |this, cx| this.box_write_done(result, before, cx));
        })
        .detach();
    }

    /// 在当前那一层里直接建一个空的子块（菜单的「＋ 块」）。
    pub(crate) fn box_add_child(&mut self, parent: u64, cx: &mut Context<Self>) {
        if self.boxes.busy {
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.boxes.notice = Some("还没连上引擎".into());
            cx.notify();
            return;
        };
        // 名字照 Treemap 的办法：`父名.1`、`父名.2` …（同级里第一个空号）。
        let parent_name = self
            .boxes
            .tree
            .as_ref()
            .and_then(|tree| tree.find(parent))
            .map(|node| node.name.clone())
            .unwrap_or_default();
        let siblings: Vec<String> = self
            .boxes
            .tree
            .as_ref()
            .map(|tree| {
                tree.boxes
                    .iter()
                    .filter(|node| node.parent == Some(parent))
                    .map(|node| node.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        let mut n = 1;
        while siblings.contains(&format!("{parent_name}.{n}")) {
            n += 1;
        }
        let new = NewBox {
            parent: Some(parent),
            name: format!("{parent_name}.{n}"),
            description: String::new(),
        };
        let before = self.boxes.tree.clone();
        self.boxes.busy = true;
        self.boxes.open.insert(parent);
        cx.spawn(async move |this, cx| {
            let result = engine.box_create(&new).await.map(|_| ());
            let _ = this.update(cx, |this, cx| this.box_write_done(result, before, cx));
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
        let before = self.boxes.tree.clone();
        self.boxes.busy = true;
        cx.spawn(async move |this, cx| {
            let edit = BoxEdit {
                name: Some(name),
                ..Default::default()
            };
            let result = engine.box_edit(id, &edit).await.map(|_| ());
            let _ = this.update(cx, |this, cx| this.box_write_done(result, before, cx));
        })
        .detach();
    }

    /// 删一个盒子：引擎连子树与段一起删（`ON DELETE CASCADE`），界面不自己算。
    pub(crate) fn box_delete(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.boxes.busy {
            return;
        }
        // 根永远不删（与 Treemap 一致）。引擎那边也应当拦，界面这边先不给这条路。
        if self
            .boxes
            .tree
            .as_ref()
            .and_then(|tree| tree.find(id))
            .is_some_and(|node| node.parent.is_none())
        {
            self.boxes.notice = Some("根不能删".into());
            cx.notify();
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.boxes.notice = Some("还没连上引擎".into());
            cx.notify();
            return;
        };
        let before = self.boxes.tree.clone();
        self.boxes.busy = true;
        cx.spawn(async move |this, cx| {
            let result = engine.box_delete(id).await.map(|_| ());
            let _ = this.update(cx, |this, cx| {
                this.boxes.focus.retain(|f| *f != id);
                if this.boxes.selected == Some(id) {
                    this.boxes.selected = None;
                }
                this.box_write_done(result, before, cx);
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
                this.box_write_done(result, None, cx);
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
                this.box_write_done(result, None, cx);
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

    /// 查找里跳到一个盒子：进入它所在的那一层并选中（左列一路展开）。
    pub(crate) fn box_goto(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(tree) = self.boxes.tree.as_ref() else {
            return;
        };
        // 祖先链（不含自己）就是「进入」的那一层。
        let mut chain = Vec::new();
        let mut cur = tree.find(id).and_then(|n| n.parent);
        while let Some(pid) = cur {
            chain.push(pid);
            cur = tree.find(pid).and_then(|n| n.parent);
        }
        chain.reverse();
        for p in &chain {
            self.boxes.open.insert(*p);
        }
        self.boxes.focus = chain;
        self.boxes.selected = Some(id);
        self.boxes.find = None;
        self.boxes.flash = Some(id);
        cx.notify();
    }

    /// 撤销：把上一棵树的快照放回去，再把当前状态写回引擎（一步一个请求）。
    ///
    /// 只撤得动「树变了」的那几步（建 / 删 / 改名 / 搬家），撤不动段的内容：
    /// 引擎没有段的历史，硬造一个就是假装。
    pub(crate) fn box_undo(&mut self, cx: &mut Context<Self>) {
        if self.boxes.busy {
            return;
        }
        let Some(before) = self.boxes.past.pop() else {
            self.boxes.notice = Some("没有可撤销的一步".into());
            cx.notify();
            return;
        };
        let Some(now) = self.boxes.tree.clone() else {
            return;
        };
        let Some(engine) = self.engine.clone() else {
            self.boxes.notice = Some("还没连上引擎".into());
            cx.notify();
            return;
        };
        // 差异清单：先算要做的动作（纯函数），再并发发出去。
        let plan = undo_plan(&now, &before);
        if plan.is_empty() {
            self.boxes.notice = Some("这一步没有可撤销的变化".into());
            cx.notify();
            return;
        }
        self.boxes.busy = true;
        // 恢复之后引擎回包就是 `before` 的样子；这一步自己不该再进撤销栈。
        self.boxes.tree = Some(before);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let mut first_err = None;
            for step in plan {
                let got = match step {
                    UndoStep::Delete(id) => engine.box_delete(id).await.map(|_| ()),
                    UndoStep::Rename { id, name } => {
                        let edit = BoxEdit {
                            name: Some(name),
                            ..Default::default()
                        };
                        engine.box_edit(id, &edit).await.map(|_| ())
                    }
                    UndoStep::Move { id, parent } => {
                        let edit = BoxEdit {
                            parent: Some(parent),
                            ..Default::default()
                        };
                        engine.box_edit(id, &edit).await.map(|_| ())
                    }
                };
                if let Err(e) = got {
                    first_err = Some(e);
                    break;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.boxes.busy = false;
                if let Some(e) = first_err {
                    this.boxes.notice = Some(format!("撤销做到一半：{e}"));
                }
                this.load_boxes(true, cx);
            });
        })
        .detach();
    }

    /// 开始行内改名：把当前名字塞进输入框，并选中全文（与 Treemap 一样，打字就是替换）。
    pub(crate) fn box_begin_rename(
        &mut self,
        id: u64,
        where_: BoxWhere,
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
        self.boxes.renaming_where = where_;
        self.boxes
            .rename_input
            .update(cx, |input, cx| input.set_value(name, window, cx));
        let handle = self.boxes.rename_input.clone();
        handle.update(cx, |input, cx| {
            // 全选：打字就是替换（与 Treemap 的原地改名同一条手感）。
            input.select_all(window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    /// 菜单：在 `id` 上开着（坐标是盘面内坐标；`•••` 时由调用方给出锚点）。
    pub(crate) fn box_menu_open(&mut self, id: u64, x: f32, y: f32, cx: &mut Context<Self>) {
        self.boxes.menu = Some(BoxMenu { id, x, y, on: 0 });
        self.boxes.selected = Some(id);
        cx.notify();
    }

    pub(crate) fn box_menu_close(&mut self, cx: &mut Context<Self>) {
        self.boxes.menu = None;
        cx.notify();
    }

    /// 菜单里的键盘：↑↓ 走、Esc 收、⏎ 执行。
    pub(crate) fn box_menu_key(&mut self, ks: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(menu) = self.boxes.menu.as_ref() else {
            return false;
        };
        let id = menu.id;
        let has_kids = self
            .boxes
            .tree
            .as_ref()
            .and_then(|tree| tree.find(id))
            .is_some_and(|node| !node.children_ids(&[]).is_empty())
            || self
                .boxes
                .tree
                .as_ref()
                .is_some_and(|tree| tree.find(id).is_some_and(|n| !n.children_ids(&tree.boxes).is_empty()));
        let is_root = self
            .boxes
            .tree
            .as_ref()
            .and_then(|tree| tree.find(id))
            .is_some_and(|node| node.parent.is_none());
        let items: Vec<BoxMenuEntry> = menu_lines(has_kids, is_root).into_iter().flatten().collect();
        if items.is_empty() {
            return false;
        }
        let mut on = menu.on.min(items.len() - 1);
        match ks.key.as_str() {
            "up" => on = if on == 0 { items.len() - 1 } else { on - 1 },
            "down" => on = (on + 1) % items.len(),
            "home" => on = 0,
            "end" => on = items.len() - 1,
            "escape" => {
                self.box_menu_close(cx);
                return true;
            }
            "enter" | "return" => {
                self.box_menu_run(id, items[on], window, cx);
                return true;
            }
            _ => return false,
        }
        if let Some(menu) = self.boxes.menu.as_mut() {
            menu.on = on;
        }
        cx.notify();
        true
    }

    /// 执行菜单里的一项。
    pub(crate) fn box_menu_run(
        &mut self,
        id: u64,
        entry: BoxMenuEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.boxes.menu = None;
        match entry {
            BoxMenuEntry::Rename => self.box_begin_rename(id, BoxWhere::Tree, window, cx),
            BoxMenuEntry::CopyName => {
                let name = self
                    .boxes
                    .tree
                    .as_ref()
                    .and_then(|tree| tree.find(id))
                    .map(|node| node.name.clone())
                    .unwrap_or_default();
                cx.write_to_clipboard(ClipboardItem::new_string(name.clone()));
                self.boxes.notice = Some(format!("已复制名字：{name}"));
                cx.notify();
            }
            BoxMenuEntry::CopyPath => {
                let path = self
                    .boxes
                    .tree
                    .as_ref()
                    .map(|tree| tree.path_of(id).join(" / "))
                    .unwrap_or_default();
                cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                self.boxes.notice = Some(format!("已复制路径：{path}"));
                cx.notify();
            }
            BoxMenuEntry::Enter => self.box_enter(id, cx),
            BoxMenuEntry::NewLeaf | BoxMenuEntry::NewGroup => self.box_add_child(id, cx),
            BoxMenuEntry::Delete => self.box_delete(id, cx),
        }
    }

    /// F2 / Del / Ctrl+K / Ctrl+Z 这些「作用在焦点那一行」的键。
    ///
    /// 由 `app.rs` 的 key interceptor 在 `Tab::Boxes` 时转进来；返回 `true` = 已消费。
    pub(crate) fn boxes_key(&mut self, ks: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // 菜单 / 查找开着时，键先归它们（浮层在最上面）。
        if self.boxes.menu.is_some() {
            return self.box_menu_key(ks, window, cx);
        }
        if self.boxes.find.is_some() {
            return self.box_find_key(ks, cx);
        }
        // 改名输入框里打字时不抢键：Esc 之外都归输入框。
        if self.boxes.renaming.is_some() {
            if ks.key == "escape" {
                self.boxes.renaming = None;
                cx.notify();
                return true;
            }
            return false;
        }
        let ctrl = ks.modifiers.control || ks.modifiers.platform;
        match ks.key.as_str() {
            "up" if !ctrl => {
                self.boxes.step(-1);
                cx.notify();
                true
            }
            "down" if !ctrl => {
                self.boxes.step(1);
                cx.notify();
                true
            }
            "home" => {
                self.boxes.jump_edge(false);
                cx.notify();
                true
            }
            "end" => {
                self.boxes.jump_edge(true);
                cx.notify();
                true
            }
            "escape" => {
                // Esc 一层一层往回：先回到根那一层。
                if self.boxes.focus.pop().is_some() {
                    cx.notify();
                    return true;
                }
                false
            }
            "f2" => {
                if let Some(id) = self.boxes.selected {
                    self.box_begin_rename(id, BoxWhere::Tree, window, cx);
                    return true;
                }
                false
            }
            "delete" | "backspace" if !ctrl => {
                if let Some(id) = self.boxes.selected {
                    self.box_delete(id, cx);
                    return true;
                }
                false
            }
            "k" if ctrl => {
                self.boxes.find = Some(BoxFind::new());
                cx.notify();
                true
            }
            "z" if ctrl => {
                self.box_undo(cx);
                true
            }
            "enter" | "return" => {
                if let Some(id) = self.boxes.selected {
                    let has_kids = self
                        .boxes
                        .tree
                        .as_ref()
                        .is_some_and(|tree| tree.find(id).is_some_and(|n| !n.children_ids(&tree.boxes).is_empty()));
                    if has_kids {
                        self.box_enter(id, cx);
                    }
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    /// 查找框里的键：↑↓ 选、⏎ 跳、Esc 关。
    pub(crate) fn box_find_key(&mut self, ks: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(find) = self.boxes.find.as_mut() else {
            return false;
        };
        match ks.key.as_str() {
            "escape" => {
                self.boxes.find = None;
                cx.notify();
                true
            }
            "up" => {
                find.on = find.on.saturating_sub(1);
                cx.notify();
                true
            }
            "down" => {
                if !find.hits.is_empty() {
                    find.on = (find.on + 1).min(find.hits.len() - 1);
                }
                cx.notify();
                true
            }
            "enter" | "return" => {
                if let Some(id) = find.hits.get(find.on).copied() {
                    self.box_goto(id, cx);
                    return true;
                }
                true
            }
            _ => false,
        }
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

/// 撤销的一步：把 `now` 变回 `before` 要发的请求。
#[derive(Debug, Clone, PartialEq, Eq)]
enum UndoStep {
    Delete(u64),
    Rename { id: u64, name: String },
    Move { id: u64, parent: Option<u64> },
}

/// 两棵树求差：只认「树的结构 / 名字」，不认段的内容。
///
/// 顺序有讲究：**先删后改再搬**。先删掉「这一步新建的」，剩下的 id 才都在 `before` 里，
/// 改名与搬家才对得上号。全部动作都只依赖 id，不依赖中途回包。
fn undo_plan(now: &BoxTree, before: &BoxTree) -> Vec<UndoStep> {
    let mut out = Vec::new();
    // 1) 这一步新出现的（含子树）：删掉。父子都在 now 里时只发最上面那个
    //    （引擎删子树是级联的，逐个删会拿到 404）。
    for node in &now.boxes {
        if before.find(node.id).is_some() {
            continue;
        }
        let parent_new = node.parent.is_some_and(|p| before.find(p).is_none());
        if !parent_new {
            out.push(UndoStep::Delete(node.id));
        }
    }
    // 2) 还在的：名字变了就改回去。
    for node in &before.boxes {
        let Some(cur) = now.find(node.id) else {
            continue;
        };
        if cur.name != node.name {
            out.push(UndoStep::Rename {
                id: node.id,
                name: node.name.clone(),
            });
        }
    }
    // 3) 父变了就搬回去。
    for node in &before.boxes {
        let Some(cur) = now.find(node.id) else {
            continue;
        };
        if cur.parent != node.parent {
            out.push(UndoStep::Move {
                id: node.id,
                parent: node.parent,
            });
        }
    }
    out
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
    root = root.child(render_main(desk, cx));

    let mut shell = div().relative().flex().flex_1().h_full().child(root);
    if let Some(notice) = st.notice.as_deref() {
        shell = shell.child(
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
    let _ = busy;
    shell.into_any_element()
}

/// 左列：整棵树的清单形态（Treemap 仓那一套行）。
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

    // 标题行：工作空间 + 条数 + ＋ + 收起（demo 的 side-head）
    col =
        col.child(
            div()
                .h(t().d(52.))
                .flex()
                .items_center()
                .gap(t().d(6.))
                .px(t().d(12.))
                .border_b(t().d(1.))
                .border_color(rgb(line_color()))
                .child(
                    div()
                        .text_size(t().fs(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("工作空间"),
                )
                .child(div().text_size(t().fs(11.)).text_color(rgb(muted())).child(
                    match &st.tree {
                        Some(tree) => format!("{} 个节点", tree.count),
                        None => "—".to_string(),
                    },
                ))
                .child(div().flex_1())
                .child(
                    div()
                        .id("box-side-add")
                        .size(t().d(26.))
                        .rounded(t().r(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(t().fs(14.))
                        .text_color(rgb(t().p.text_2))
                        .hover(|el| el.bg(rgb(t().p.hover)))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            let here = this.boxes.here_id();
                            if let Some(id) = here {
                                this.box_add_child(id, cx);
                            }
                        }))
                        .child("＋"),
                )
                .child(
                    div()
                        .id("box-side-close")
                        .size(t().d(26.))
                        .rounded(t().r(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(t().fs(12.))
                        .text_color(rgb(t().p.text_2))
                        .hover(|el| el.bg(rgb(t().p.hover)))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.boxes.side_open = false;
                            cx.notify();
                        }))
                        .child("◧"),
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
            push_rows(tree, root, 0, &[], here, st, cx, &mut rows);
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
/// `last_flags` 记录每一层是否是最后一个孩子，用来画肘线。
#[allow(clippy::too_many_arguments)]
fn push_rows(
    tree: &BoxTree,
    node: &BoxItem,
    depth: usize,
    last_flags: &[bool],
    here: Option<u64>,
    st: &BoxState,
    cx: &mut Context<Desktop>,
    rows: &mut Vec<AnyElement>,
) {
    let kids = node.children_ids(&tree.boxes);
    let has_kids = !kids.is_empty();
    let node_id = node.id;
    let open = st.open.contains(&node.id);
    let is_here = here == Some(node.id);
    let weight = node.weight(&tree.boxes);
    let renaming = st.renaming == Some(node.id) && st.renaming_where == BoxWhere::Tree;
    let menu_on = st.menu.as_ref().map(|m| m.id) == Some(node_id);
    let elbow_color = if t().p.panel < 0x800000 {
        0x3a3a3a_u32
    } else {
        0xd0d0d0_u32
    };
    let last_flags = last_flags.to_vec();

    let mut row = div()
        .id(ElementId::Name(format!("box-row-{}", node.id).into()))
        .relative()
        .h(t().d(ROW_H))
        .rounded(t().r(6.))
        .flex()
        .items_center()
        .text_size(t().fs(13.))
        .when(is_here, |el| el.bg(rgb(t().p.accent_soft)))
        .when(!is_here, |el| el.hover(|el| el.bg(rgb(t().p.hover))))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                let b = this.boxes.board.get();
                this.box_menu_open(
                    node_id,
                    (f32::from(ev.position.x) - b.x).max(0.),
                    (f32::from(ev.position.y) - b.y).max(0.),
                    cx,
                );
            }),
        )
        .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
            this.box_select(node_id, cx);
            if has_kids && ev.click_count() == 1 {
                this.box_enter(node_id, cx);
            }
        }));

    // ── 肘线（demo 的 elbowSvg）：canvas 画祖先竖线 + 当前行弯角 ──
    if depth > 0 {
        let ef = last_flags.clone();
        row = row.child(
            canvas(
                move |_bounds, _window, _cx| {},
                move |bounds, _, window, _cx| {
                    let ox = f32::from(bounds.origin.x);
                    let oy = f32::from(bounds.origin.y);
                    let h = f32::from(bounds.size.height);
                    let mid = h * 0.5;
                    let color = rgb(elbow_color);
                    // 祖先竖线：depth-1 条，在 i*16+14 的位置
                    for i in 0..ef.len().saturating_sub(1) {
                        let x = ox + (i as f32) * INDENT + 14.;
                        window.paint_quad(fill(
                            Bounds::new(point(px(x), px(oy)), size(px(1.), px(h))),
                            color,
                        ));
                    }
                    // 当前行的连接线
                    let corner = ox + (depth - 1) as f32 * INDENT + 14.;
                    let stub = corner + 6.;
                    let is_last = ef.last().copied().unwrap_or(true);
                    if is_last {
                        // 弯角：竖线到中间 + 横线到右
                        window.paint_quad(fill(
                            Bounds::new(point(px(corner), px(oy)), size(px(1.), px(mid))),
                            color,
                        ));
                        window.paint_quad(fill(
                            Bounds::new(point(px(corner), px(oy + mid)), size(px(stub - corner), px(1.))),
                            color,
                        ));
                    } else {
                        // 竖线到底 + 横线到中间
                        window.paint_quad(fill(
                            Bounds::new(point(px(corner), px(oy)), size(px(1.), px(h))),
                            color,
                        ));
                        window.paint_quad(fill(
                            Bounds::new(point(px(corner), px(oy + mid)), size(px(stub - corner), px(1.))),
                            color,
                        ));
                    }
                },
            )
            .absolute()
            .left(t().d(0.))
            .top(t().d(0.))
            .bottom(t().d(0.))
            .w(t().d(depth as f32 * INDENT + 20.)),
        );
    }

    // ── 内容区：缩进 + 箭头 + 色点 + 名字 + 数值 + ••• ──
    let indent = depth as f32 * INDENT + 4.;
    let mut inner = div()
        .flex()
        .items_center()
        .gap(t().d(4.))
        .flex_1()
        .min_w(t().d(0.))
        .h_full()
        .pl(t().d(indent))
        .pr(t().d(4.));

    // 箭头按钮（demo 的 .tw：20x20，▸/▾）
    inner = inner.child(
        div()
            .id(ElementId::Name(format!("box-tw-{node_id}").into()))
            .w(t().d(20.))
            .h(t().d(20.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(t().r(4.))
            .text_size(t().fs(10.))
            .text_color(rgb(muted()))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if !has_kids { return; }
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

    // 色点（demo 的 .dot：8x8，圆角 2px）
    inner = inner.child(
        div()
            .size(t().d(8.))
            .rounded(t().r(2.))
            .flex_none()
            .bg(rgb(branch_color(tree, node.id))),
    );

    // 名字（demo：组名带 /，叶子 78% 透明度）
    if renaming {
        let input = st.rename_input.clone();
        inner = inner.child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .child(Input::new(&input).small().cleanable(false)),
        );
    } else {
        let label = if has_kids {
            format!("{}/", node.name)
        } else {
            node.name.clone()
        };
        let name_color = if has_kids {
            t().p.text
        } else {
            // 叶子名 78% 透明度（demo 的 .nm.leaf）
            tint(t().p.text, 0.78, t().p.list_bg)
        };
        inner = inner.child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .overflow_hidden()
                .text_ellipsis()
                .pl(t().d(2.))
                .text_color(rgb(name_color))
                .child(label),
        );
    }

    // 右缘数值（demo 的 .val：11px，muted）
    inner = inner.child(
        div()
            .flex_none()
            .pl(t().d(8.))
            .text_size(t().fs(11.))
            .text_color(rgb(muted()))
            .child(weight.to_string()),
    );

    // •••（demo：hover 才显示， renaming 时隐藏）
    if !renaming {
        inner = inner.child(
            div()
                .id(ElementId::Name(format!("box-dots-{}", node.id).into()))
                .w(t().d(20.))
                .h(t().d(20.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(t().r(4.))
                .text_size(t().fs(12.))
                .text_color(rgb(muted()))
                .when(menu_on, |el| el.opacity(1.0))
                .when(!menu_on, |el| el.opacity(0.0))
                .hover(|el| el.bg(rgb(t().p.hover)).opacity(1.0))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let b = this.boxes.board.get();
                    this.box_menu_open(node_id, b.w.min(180.), (b.h * 0.25).max(8.), cx);
                }))
                .child("•••"),
        );
    }

    row = row.child(inner);
    rows.push(row.into_any_element());

    if open {
        for (i, kid_id) in kids.iter().enumerate() {
            if let Some(kid) = tree.find(*kid_id) {
                let mut child_flags = last_flags.clone();
                child_flags.push(i == kids.len() - 1);
                push_rows(tree, kid, depth + 1, &child_flags, here, st, cx, rows);
            }
        }
    }
}
fn branch_color(tree: &BoxTree, id: u64) -> u32 {
    let Some(node) = tree.find(id) else {
        return series_color(0);
    };
    let siblings: Vec<u64> = match node.parent {
        Some(parent) => tree
            .find(parent)
            .map(|p| p.children_ids(&tree.boxes))
            .unwrap_or_default(),
        None => tree.roots().iter().map(|r| r.id).collect(),
    };
    let index = siblings.iter().position(|s| *s == id).unwrap_or(0);
    series_color(index)
}

/// 主区：顶栏（面包屑 / 总计 / 撤销）+ 盘面 + 浮层（菜单、查找）。
fn render_main(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let st = &desk.boxes;
    let mut col = div()
        .flex_1()
        .min_w(t().d(0.))
        .h_full()
        .flex()
        .flex_col()
        .bg(rgb(t().p.panel));

    // ── 顶栏 ──────────────────────────────────────────────
    let mut crumbs = div()
        .flex()
        .items_center()
        .gap(t().d(2.))
        .flex_1()
        .min_w(t().d(0.))
        .overflow_hidden();
    let root_name = st
        .tree
        .as_ref()
        .and_then(|tree| tree.roots().first().map(|r| r.name.clone()))
        .unwrap_or_else(|| "工作台".to_string());
    crumbs = crumbs.child(
        div()
            .id("box-crumb-root")
            .px(t().d(4.))
            .rounded(t().r(4.))
            .text_size(t().fs(12.))
            .text_color(rgb(if st.focus.is_empty() { t().p.text } else { muted() }))
            .hover(|el| el.bg(rgb(t().p.hover)))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.box_jump(None, cx)))
            .child(root_name),
    );
    let trail: Vec<(usize, String)> = st
        .focus
        .iter()
        .enumerate()
        .map(|(i, id)| {
            (
                i,
                st.tree
                    .as_ref()
                    .and_then(|tree| tree.find(*id))
                    .map(|n| n.name.clone())
                    .unwrap_or_else(|| "?".into()),
            )
        })
        .collect();
    for (i, name) in trail {
        let last = i + 1 == st.focus.len();
        crumbs = crumbs.child(div().text_size(t().fs(12.)).text_color(rgb(muted())).child("/"));
        crumbs = crumbs.child(
            div()
                .id(ElementId::Name(format!("box-crumb-{i}").into()))
                .px(t().d(4.))
                .rounded(t().r(4.))
                .text_size(t().fs(12.))
                .text_color(rgb(if last { t().p.text } else { muted() }))
                .hover(|el| el.bg(rgb(t().p.hover)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.box_jump(Some(i), cx)
                }))
                .child(name),
        );
    }

    let total: usize = st
        .tree
        .as_ref()
        .map(|tree| tree.roots().iter().map(|r| r.weight(&tree.boxes)).sum())
        .unwrap_or(0);
    let can_undo = !st.past.is_empty();

    col = col.child(
        div()
            .h(t().d(52.))
            .flex()
            .items_center()
            .gap(t().d(8.))
            .px(t().d(12.))
            .border_b(t().d(1.))
            .border_color(rgb(line_color()))
            .when(!st.side_open, |el| {
                el.child(
                    div()
                        .id("box-side-open")
                        .size(t().d(26.))
                        .rounded(t().r(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(t().fs(12.))
                        .text_color(rgb(t().p.text_2))
                        .hover(|el| el.bg(rgb(t().p.hover)))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.boxes.side_open = true;
                            cx.notify();
                        }))
                        .child("◧"),
                )
            })
            .child(crumbs)
            .child(div().flex_1())
            // 已保存（demo 的 .status，等宽小字）
            .child(
                div()
                    .text_size(t().fs(11.))
                    .text_color(rgb(muted()))
                    .child("已保存"),
            )
            // 总计（demo 的 .score：span"总计" + b"数字"）
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(t().d(6.))
                    .child(
                        div()
                            .text_size(t().fs(11.))
                            .text_color(rgb(muted()))
                            .child("总计"),
                    )
                    .child(
                        div()
                            .text_size(t().fs(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(total.to_string()),
                    ),
            )
            // 查找按钮（demo 的放大镜 icon-btn）
            .child(
                div()
                    .id("box-find")
                    .size(t().d(26.))
                    .rounded(t().r(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(t().fs(13.))
                    .text_color(rgb(t().p.text_2))
                    .hover(|el| el.bg(rgb(t().p.hover)))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.boxes.find = Some(BoxFind::new());
                        cx.notify();
                    }))
                    .child("⌕"),
            )
            // 撤销 pill
            .child(
                div()
                    .id("box-undo")
                    .px(t().d(11.))
                    .py(t().d(3.))
                    .rounded(t().r(9999.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line_strong))
                    .text_size(t().fs(12.))
                    .when(can_undo, |el| el.hover(|h| h.bg(rgb(t().p.hover))))
                    .when(!can_undo, |el| el.opacity(0.45))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.box_undo(cx)))
                    .child("撤销"),
            )
            // ＋ 块 pill
            .child(
                div()
                    .id("box-add-leaf")
                    .px(t().d(11.))
                    .py(t().d(3.))
                    .rounded(t().r(9999.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line_strong))
                    .text_size(t().fs(12.))
                    .hover(|el| el.bg(rgb(t().p.hover)))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(id) = this.boxes.here_id() {
                            this.box_add_child(id, cx);
                        }
                    }))
                    .child("＋ 块"),
            )
            // ＋ 组 pill
            .child(
                div()
                    .id("box-add-section")
                    .px(t().d(11.))
                    .py(t().d(3.))
                    .rounded(t().r(9999.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line_strong))
                    .text_size(t().fs(12.))
                    .hover(|el| el.bg(rgb(t().p.hover)))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        if let Some(id) = this.boxes.here_id() {
                            this.box_begin_section(id, None, window, cx);
                        }
                    }))
                    .child("＋ 组"),
            )
            // 重开 pill（muted）
            .child(
                div()
                    .id("box-reset")
                    .px(t().d(11.))
                    .py(t().d(3.))
                    .rounded(t().r(9999.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line_strong))
                    .text_size(t().fs(12.))
                    .text_color(rgb(muted()))
                    .hover(|el| el.bg(rgb(t().p.hover)))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.boxes.focus.clear();
                        this.boxes.selected = None;
                        cx.notify();
                    }))
                    .child("重开"),
            ),
    );

    // ── 盘面 ──────────────────────────────────────────────
    col = col.child(render_board(desk, cx));

    // ── 浮层：菜单 / 查找 ─────────────────────────────────
    col = col.child(render_overlays(desk, cx));
    col.into_any_element()
}

/// 这一层要画的东西：每个组的孩子 + 每个叶子的权重，摊平成一串块。
struct BoardTile {
    id: u64,
    rect: Rect,
    depth: usize,
    /// 第 1 层的块按同级序号分色，更深一层继承父色（demo 同款）。
    color: u32,
    is_group: bool,
    name: String,
    weight: usize,
    /// 根到这块的路径（demo 的 handle，等宽字体小字）。
    path: String,
}

/// 当前这层要铺哪些盒子（盘面只画「这一层」，不画容器自己）。
///
/// - 进了组：铺它的孩子。
/// - 没进组：只有一个根时，这个根是**容器**（demo 的 root 是虚拟的，
///   盘面画的是它的孩子）；多个根并列时，这些根本身各占一块。
///
/// 「空不空」必须从这里判，不能拿测到的矩形去算 —— 矩形第一帧还是 0，
/// 用 0 去 squarify 永远是空，canvas 就永远不挂载，矩形也就永远测不到（死锁）。
fn layer_kids(tree: &BoxTree, focus: &[u64]) -> Vec<u64> {
    match focus.last() {
        Some(id) => tree
            .find(*id)
            .map(|n| n.children_ids(&tree.boxes))
            .unwrap_or_default(),
        None => {
            let roots = tree.roots();
            if roots.len() == 1 {
                let root = roots[0];
                let kids = root.children_ids(&tree.boxes);
                // 单根但一个孩子都没有：就把这个根自己画出来（不然整片是空的）。
                if kids.is_empty() {
                    vec![root.id]
                } else {
                    kids
                }
            } else {
                roots.iter().map(|n| n.id).collect()
            }
        }
    }
}

/// 从 `focus` 那一层往下铺：每一层的孩子都在父块内部矩形里再 squarify 一次。
fn layout_board(tree: &BoxTree, focus: &[u64], area: Rect) -> Vec<BoardTile> {
    let mut out = Vec::new();
    let kids = layer_kids(tree, focus);
    let area = area.shrink(BOARD_PAD);
    place_kids(tree, &kids, area, 0, 0, &mut out);
    out
}

/// 把 `kids` 铺进 `area`：第 0 层按同级序号分色，更深一层继承 `color`。
fn place_kids(tree: &BoxTree, kids: &[u64], area: Rect, depth: usize, color: u32, out: &mut Vec<BoardTile>) {
    if kids.is_empty() {
        return;
    }
    let values: Vec<f32> = kids
        .iter()
        .filter_map(|id| tree.find(*id))
        .map(|kid| kid.weight(&tree.boxes) as f32)
        .collect();
    let rects = squarify(&values, area);
    for (i, kid_id) in kids.iter().enumerate() {
        let Some(kid) = tree.find(*kid_id) else {
            continue;
        };
        let Some(raw) = rects.get(i) else { continue };
        let kid_color = if depth == 0 {
            series_color(i)
        } else {
            color
        };
        let rect = raw.shrink(GAP);
        let grand = kid.children_ids(&tree.boxes);
        let is_group = !grand.is_empty();
        out.push(BoardTile {
            id: kid.id,
            rect,
            depth: depth + 1,
            color: kid_color,
            is_group,
            name: kid.name.clone(),
            weight: kid.weight(&tree.boxes),
            path: tree.path_of(kid.id).join("/"),
        });
        if is_group {
            let head = title_band(rect, depth + 1);
            let inner = rect.below(head).inset(SIDE);
            place_kids(tree, &grand, inner, depth + 1, kid_color, out);
        }
    }
}

/// 标题带的高：够高才有，不然宁可不显示名字，也不压着子块。
fn title_band(rect: Rect, depth: usize) -> f32 {
    if depth == 1 {
        if rect.h > 76. && rect.w > 96. {
            24.
        } else if rect.h > 40. && rect.w > 60. {
            16.
        } else {
            0.
        }
    } else if rect.h > 60. && rect.w > 84. {
        18.
    } else {
        0.
    }
}

/// 盘面：一块 canvas 画完（背景、块、标题带、名字、面积值、悬停圈）。
///
/// 点击命中由同一份 `layout_board` 在回调里算 —— 画的和点的是同一组矩形，
/// 不存第二份坐标（那样迟早对不上）。
fn render_board(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let st = &desk.boxes;
    let Some(tree) = st.tree.clone() else {
        return div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_size(t().fs(12.5))
            .text_color(rgb(muted()))
            .child(if st.loading {
                "正在读工作空间…"
            } else {
                "还没有盒子。左边建第一个，盘面就有东西了。"
            })
            .into_any_element();
    };
    let focus = st.focus.clone();
    // 这一层一块都没有（demo 的「这一层什么都没有了」）：给个加块按钮而不是空白。
    // 判据来自树本身，不看测到的矩形 —— 第一帧矩形还是 0，拿它算永远是空。
    if !st.loading {
        let empty_here = layer_kids(&tree, &focus).is_empty();
        if empty_here {
            let parent = focus.last().copied();
            return div()
                .id("box-board")
                .flex_1()
                .min_h(t().d(0.))
                .m(t().d(6.))
                .rounded(t().r(8.))
                .overflow_hidden()
                .bg(rgb(t().p.list_bg))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(t().d(8.))
                .text_size(t().fs(12.5))
                .text_color(rgb(muted()))
                .child("这一层什么都没有了")
                .child(
                    Button::new("board-add-leaf")
                        .ghost()
                        .small()
                        .label(if parent.is_some() { "＋ 块" } else { "＋ 第一个盒子" })
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            match parent {
                                Some(id) => this.box_add_child(id, cx),
                                None => this.box_create(window, cx),
                            }
                        })),
                )
                .into_any_element();
        }
    }
    let hover = st.hover;
    let flash = st.flash;
    let selected = st.selected;
    let dark = t().p.panel < 0x800000;
    let cell = st.board.clone();
    let font = t().font;
    let text_color = t().p.text;
    let muted_color = muted();
    let list_bg = t().p.list_bg;
    let radius = t().r(4.);
    let fs = t().fs(11.);

    div()
        .id("box-board")
        .flex_1()
        .min_h(t().d(0.))
        .m(t().d(6.))
        .rounded(t().r(8.))
        .overflow_hidden()
        .bg(rgb(list_bg))
        .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
            // 点一块：选中；点是组就进入（与 Treemap 一样，进组就是点它）。
            let (x, y) = (
                f32::from(ev.position().x) - this.boxes.board.get().x,
                f32::from(ev.position().y) - this.boxes.board.get().y,
            );
            let Some(tree) = this.boxes.tree.clone() else {
                return;
            };
            let tiles = layout_board(&tree, &this.boxes.focus, this.boxes.board.get());
            // 从最深的块往回找：嵌套时里面那块才是你要的。
            if let Some(hit) = tiles
                .iter()
                .filter(|tile| tile.rect.contains(x, y))
                .max_by_key(|tile| tile.depth)
            {
                let (id, is_group) = (hit.id, hit.is_group);
                this.box_select(id, cx);
                if is_group {
                    this.box_enter(id, cx);
                }
            }
        }))
        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
            let (x, y) = (
                f32::from(ev.position.x) - this.boxes.board.get().x,
                f32::from(ev.position.y) - this.boxes.board.get().y,
            );
            let next = this.boxes.tree.as_ref().and_then(|tree| {
                layout_board(tree, &this.boxes.focus, this.boxes.board.get())
                    .into_iter()
                    .filter(|tile| tile.rect.contains(x, y))
                    .max_by_key(|tile| tile.depth)
                    .map(|tile| tile.id)
            });
            if next != this.boxes.hover {
                this.boxes.hover = next;
                cx.notify();
            }
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                let (x, y) = (
                    f32::from(ev.position.x) - this.boxes.board.get().x,
                    f32::from(ev.position.y) - this.boxes.board.get().y,
                );
                let hit = this.boxes.tree.as_ref().and_then(|tree| {
                    layout_board(tree, &this.boxes.focus, this.boxes.board.get())
                        .into_iter()
                        .filter(|tile| tile.rect.contains(x, y))
                        .max_by_key(|tile| tile.depth)
                        .map(|tile| tile.id)
                });
                if let Some(id) = hit {
                    this.box_menu_open(id, x, y, cx);
                }
            }),
        )
        .child(canvas(
            move |bounds, _window, _cx| {
                let area = Rect::new(
                    f32::from(bounds.origin.x),
                    f32::from(bounds.origin.y),
                    f32::from(bounds.size.width),
                    f32::from(bounds.size.height),
                );
                (area, layout_board(&tree, &focus, area))
            },
            move |_bounds, (area, tiles), window, cx| {
                // 盘面尺寸记回状态：菜单 / 点击命中要用同一份坐标系。
                cell.set(area);
                let mono = mono_family();

                for tile in &tiles {
                    // ── 组：浅底（12% 混色）+ 一圈自己的色描边，标题带在顶上；
                    //    叶子：整块实心序列色 + 白字（demo 的 .piece.sec / .piece.leaf）。
                    let is_on = hover == Some(tile.id)
                        || selected == Some(tile.id)
                        || flash == Some(tile.id);
                    let bounds = Bounds::new(
                        point(px(tile.rect.x), px(tile.rect.y)),
                        size(px(tile.rect.w), px(tile.rect.h)),
                    );
                    let mut q = if tile.is_group {
                        fill(
                            bounds,
                            rgb(tint(tile.color, if dark { 0.22 } else { 0.12 }, list_bg)),
                        )
                    } else {
                        fill(bounds, rgb(tile.color))
                    }
                    .corner_radii(radius);
                    let bw = if tile.is_group { 1. } else { 0. };
                    q = q
                        .border_color(rgb(if is_on {
                            if dark { 0xffffff } else { 0x1a1a1a }
                        } else {
                            tile.color
                        }))
                        .border_widths(Edges {
                            top: px(if is_on { 2. } else { bw }),
                            right: px(if is_on { 2. } else { bw }),
                            bottom: px(if is_on { 2. } else { bw }),
                            left: px(if is_on { 2. } else { bw }),
                        });
                    window.paint_quad(q);

                    if tile.is_group {
                        // 标题带：名字（正文色）+ 块数（弱化），带够高才画。
                        let head = title_band(tile.rect, tile.depth);
                        if head >= 16. && tile.rect.w > 60. {
                            let cy = tile.rect.y + (head - f32::from(fs)) * 0.5;
                            paint_label(
                                window,
                                &tile.name,
                                tile.rect.x + 8.,
                                cy,
                                tile.rect.w * 0.45,
                                fs,
                                font,
                                text_color,
                                TextAlign::Left,
                                cx,
                            );
                            if head >= 18. {
                                paint_label(
                                    window,
                                    &format!("{} 块", tile.weight),
                                    tile.rect.x + 8.,
                                    cy,
                                    tile.rect.w - 16.,
                                    fs,
                                    font,
                                    muted_color,
                                    TextAlign::Right,
                                    cx,
                                );
                            }
                        }
                        continue;
                    }

                    // ── 叶子：名字（小、70% 白）、面积值（大、加粗）、路径（等宽小字）。
                    let big = tile.rect.w.min(tile.rect.h);
                    if big < 12. || tile.rect.w < 40. {
                        continue;
                    }
                    let vs = (big / 3.).round().clamp(12., 40.);
                    let vs_px = px(vs);
                    let show_name = tile.rect.w > 56. && tile.rect.h > 30.;
                    let show_val = big > 24.;
                    let show_path = tile.rect.w > 62. && tile.rect.h > 48.;
                    let w70 = white_on(0.7, tile.color);
                    let w55 = white_on(0.55, tile.color);
                    
                    // 以块中心竖排：名字 → 值 → 路径。
                    let cy = tile.rect.y + tile.rect.h * 0.5 - vs * 0.5;
                    if show_name {
                        paint_label(
                            window,
                            &tile.name,
                            tile.rect.x + 4.,
                            cy - f32::from(fs) * 1.2,
                            tile.rect.w - 8.,
                            fs,
                            font,
                            w70,
                            TextAlign::Center,
                            cx,
                        );
                    }
                    if show_val {
                        paint_label(
                            window,
                            &tile.weight.to_string(),
                            tile.rect.x + 4.,
                            cy,
                            tile.rect.w - 8.,
                            vs_px,
                            font,
                            0xffffff,
                            TextAlign::Center,
                            cx,
                        );
                    }
                    if show_path {
                        paint_label(
                            window,
                            &tile.path,
                            tile.rect.x + 6.,
                            cy + vs * 1.25,
                            tile.rect.w - 12.,
                            px(10.),
                            mono,
                            w55,
                            TextAlign::Center,
                            cx,
                        );
                    }
                }
            },
        ))
        .into_any_element()
}

/// 在 canvas 上画一行字（截断到 `max_w`，放不下就少画几个字 + `…`）。
#[allow(clippy::too_many_arguments)]
fn paint_label(
    window: &mut Window,
    text: &str,
    x: f32,
    y: f32,
    max_w: f32,
    size: Pixels,
    family: &'static str,
    color: u32,
    align: TextAlign,
    cx: &mut App,
) {
    if max_w <= 4. {
        return;
    }
    let font = font(family);
    let font_id = window.text_system().resolve_font(&font);
    let mut chars: Vec<char> = text.chars().collect();
    // 先量一遍：宽度是 `Pixels`，判据要的是 f32，所以先 `.into()` 成 f32 再比。
    let width_of = |cs: &[char], window: &Window| -> f32 {
        let w: Pixels = cs
            .iter()
            .map(|c| window.text_system().layout_width(font_id, size, *c))
            .fold(px(0.), |a, b| a + b);
        w.into()
    };
    if width_of(&chars, window) > max_w {
        while !chars.is_empty() && width_of(&chars, window) > max_w {
            chars.pop();
        }
        if chars.len() < text.chars().count() {
            chars.push('…');
        }
    }
    let shown: String = chars.into_iter().collect();
    if shown.is_empty() {
        return;
    }
    let run = TextRun {
        len: shown.len(),
        font,
        color: rgb(color).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(shown.into(), size, &[run], None);
    // `paint` 要 `&mut App`，而 canvas 的 paint 闭包给的是 `&mut App` 之外的 `cx`：
    // 传进去的是同一个 app 的上下文，不是新造的。
    let _ = line.paint(
        point(px(x), px(y)),
        size * 1.4,
        align,
        Some(px(max_w)),
        window,
        cx,
    );
}

/// 等宽字体族名：皮没给就退回正文字体（GPUI 没有 fallback 链）。
fn mono_family() -> &'static str {
    let m = t().mono;
    if m.is_empty() {
        t().font
    } else {
        m
    }
}

/// 白字按透明度落在彩色块上（demo 叶子名字 70%、路径 55% 的白）。
fn white_on(alpha: f32, on: u32) -> u32 {
    tint(0xffffff, alpha, on)
}

/// 浮层：菜单 / 查找。绝对定位覆盖在页面上（不吃别处的点击：底下垫一层全屏接收）。
fn render_overlays(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let st = &desk.boxes;
    let menu = st.menu.as_ref().map(|m| (m.id, m.x, m.y, m.on));
    let find = st.find.as_ref().map(|f| (f.query.clone(), f.hits.clone(), f.on));
    if menu.is_none() && find.is_none() {
        return div().into_any_element();
    }

    let mut layer = div()
        .absolute()
        .inset_0()
        .child(
            div()
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _, cx| {
                        this.boxes.menu = None;
                        this.boxes.find = None;
                        cx.notify();
                    }),
                ),
        );

    if let Some((query, hits, on)) = find {
        let chooser = desk.boxes.find_input.clone();
        layer = layer.child(
            div()
                .absolute()
                .top(t().d(56.))
                .left(t().d(16.))
                .w(t().d(420.))
                .flex()
                .flex_col()
                .p(t().d(6.))
                .rounded(t().r(8.))
                .bg(rgb(t().p.overlay))
                .border(t().d(1.))
                .border_color(rgb(line_color()))
                .child(Input::new(&chooser).small())
                .children(hits.iter().enumerate().take(8).map(|(i, id)| {
                    let id = *id;
                    let name = desk
                        .boxes
                        .tree
                        .as_ref()
                        .and_then(|tree| tree.find(id))
                        .map(|node| node.name.clone())
                        .unwrap_or_default();
                    let path = desk
                        .boxes
                        .tree
                        .as_ref()
                        .map(|tree| tree.path_of(id).join(" / "))
                        .unwrap_or_default();
                    div()
                        .id(ElementId::Name(format!("box-find-hit-{id}").into()))
                        .flex()
                        .items_center()
                        .gap(t().d(6.))
                        .px(t().d(8.))
                        .h(t().d(28.))
                        .rounded(t().r(5.))
                        .text_size(t().fs(12.))
                        .when(i == on, |el| el.bg(rgb(t().p.selected)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.box_goto(id, cx)
                        }))
                        .child(div().flex_none().child(name))
                        .child(
                            div()
                                .flex_1()
                                .min_w(t().d(0.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(t().fs(10.5))
                                .text_color(rgb(muted()))
                                .child(path),
                        )
                }))
                .when(hits.is_empty() && !query.is_empty(), |el| {
                    el.child(
                        div()
                            .px(t().d(8.))
                            .py(t().d(6.))
                            .text_size(t().fs(11.))
                            .text_color(rgb(muted()))
                            .child("没有命中的块"),
                    )
                }),
        );
    }

    if let Some((id, x, y, on)) = menu {
        let has_kids = desk
            .boxes
            .tree
            .as_ref()
            .and_then(|tree| tree.find(id))
            .is_some_and(|node| !node.children_ids(&[]).is_empty())
            || desk.boxes.tree.as_ref().is_some_and(|tree| {
                tree.find(id)
                    .is_some_and(|node| !node.children_ids(&tree.boxes).is_empty())
            });
        let is_root = desk
            .boxes
            .tree
            .as_ref()
            .and_then(|tree| tree.find(id))
            .is_some_and(|node| node.parent.is_none());
        let lines = menu_lines(has_kids, is_root);
        let mut items = 0usize;
        let mut list = div().flex().flex_col().gap(t().d(1.)).p(t().d(4.));
        for line in lines {
            let Some(entry) = line else {
                list = list.child(
                    div()
                        .h(t().d(1.))
                        .mx(t().d(6.))
                        .my(t().d(3.))
                        .bg(rgb(t().p.line_soft)),
                );
                continue;
            };
            let index = items;
            items += 1;
            let focused = index == on;
            let danger = menu_is_danger(entry);
            list = list.child(
                div()
                    .id(ElementId::Name(format!("box-menu-{index}").into()))
                    .flex()
                    .items_center()
                    .gap(t().d(8.))
                    .px(t().d(8.))
                    .h(t().d(28.))
                    .rounded(t().r(5.))
                    .text_size(t().fs(12.))
                    .text_color(rgb(if danger { t().p.danger } else { t().p.text }))
                    .when(focused, |el| el.bg(rgb(t().p.selected)))
                    .hover(|el| el.bg(rgb(t().p.hover)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.box_menu_run(id, entry, window, cx)
                    }))
                    .child(div().flex_1().child(menu_label(entry)))
                    .when_some(menu_key(entry), |el, key| {
                        el.child(
                            div()
                                .text_size(t().fs(10.5))
                                .text_color(rgb(muted()))
                                .child(key),
                        )
                    }),
            );
        }
        layer = layer.child(
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(t().d(188.))
                .rounded(t().r(8.))
                .bg(rgb(t().p.overlay))
                .border(t().d(1.))
                .border_color(rgb(line_color()))
                .shadow_lg()
                .child(list),
        );
    }

    layer.into_any_element()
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
    // 顶栏：路径 + 改名 / 删除
    col = col.child(
        div()
            .h(t().d(48.))
            .flex()
            .items_center()
            .gap(t().d(8.))
            .px(t().d(14.))
            .border_b(t().d(1.))
            .border_color(rgb(line_color()))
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
                        this.box_begin_rename(node.id, BoxWhere::Tree, window, cx)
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
        // 两个闭包各要一份：同一��会在「改」的闭包之后被移走（E0382）。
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 和 demo 同构的一棵树：工作台 > {前端:{组件库,设计系统}, 后端:...}。
    /// 段数 = demo 里的面积值，所以 weight 与 demo 完全一致。
    fn demo_tree() -> BoxTree {
        fn leaf(id: u64, parent: u64, name: &str, value: usize) -> String {
            let sections: Vec<String> = (0..value)
                .map(|i| format!(r#"{{"boxId":{id},"name":"s{i}","kind":"t","body":""}}"#))
                .collect();
            format!(
                r#"{{"id":{id},"parent":{parent},"name":"{name}","sections":[{}]}}"#,
                sections.join(",")
            )
        }
        fn group(id: u64, parent: Option<u64>, name: &str) -> String {
            let p = match parent {
                Some(p) => p.to_string(),
                None => "null".to_string(),
            };
            format!(r#"{{"id":{id},"parent":{p},"name":"{name}","sections":[]}}"#)
        }
        let mut nodes = vec![group(1, None, "工作台")];
        nodes.push(group(2, Some(1), "前端"));
        nodes.push(group(3, Some(1), "后端"));
        nodes.push(group(4, Some(1), "文档"));
        nodes.push(group(5, Some(2), "组件库"));
        nodes.push(leaf(6, 5, "按钮", 4));
        nodes.push(leaf(7, 5, "表单控件", 3));
        nodes.push(leaf(8, 5, "弹窗", 2));
        nodes.push(group(9, Some(2), "设计系统"));
        nodes.push(leaf(10, 9, "字体", 6));
        nodes.push(leaf(11, 9, "色板", 5));
        nodes.push(leaf(12, 9, "图标", 4));
        nodes.push(group(13, Some(3), "API"));
        nodes.push(leaf(14, 13, "错误码", 5));
        nodes.push(leaf(15, 13, "限流", 2));
        nodes.push(group(16, Some(3), "数据库"));
        nodes.push(group(17, Some(16), "迁移"));
        nodes.push(leaf(18, 17, "0001 建表", 3));
        nodes.push(leaf(19, 17, "0002 索引", 2));
        nodes.push(leaf(20, 16, "备份", 3));
        nodes.push(leaf(21, 4, "readme", 2));
        nodes.push(leaf(22, 4, "约定", 3));
        let json = format!(r#"{{"count":22,"boxes":[{}]}}"#, nodes.join(","));
        serde_json::from_str(&json).expect("demo tree 解析失败")
    }

    #[test]
    fn 根层铺的是根的孩子而不是根自己() {
        let tree = demo_tree();
        let kids = layer_kids(&tree, &[]);
        // demo：盘面第一层是 前端/后端/文档
        let names: Vec<&str> = kids
            .iter()
            .map(|id| tree.find(*id).unwrap().name.as_str())
            .collect();
        assert_eq!(names, vec!["前端", "后端", "文档"]);
    }

    #[test]
    fn 进了组就铺它的孩子() {
        let tree = demo_tree();
        let kids = layer_kids(&tree, &[2]);
        let names: Vec<&str> = kids
            .iter()
            .map(|id| tree.find(*id).unwrap().name.as_str())
            .collect();
        assert_eq!(names, vec!["组件库", "设计系统"]);
    }

    #[test]
    fn 单根且无孩子时把自己画出来() {
        let json = r#"{"count":1,"boxes":[{"id":1,"parent":null,"name":"孤","sections":[]}]}"#;
        let tree: BoxTree = serde_json::from_str(json).unwrap();
        assert_eq!(layer_kids(&tree, &[]), vec![1]);
    }

    #[test]
    fn 权重与demo一致() {
        let tree = demo_tree();
        assert_eq!(tree.find(1).unwrap().weight(&tree.boxes), 44);
        assert_eq!(tree.find(2).unwrap().weight(&tree.boxes), 24);
        assert_eq!(tree.find(3).unwrap().weight(&tree.boxes), 15);
        assert_eq!(tree.find(4).unwrap().weight(&tree.boxes), 5);
    }

    #[test]
    fn 盘面每块都是正面积且互不重叠() {
        let tree = demo_tree();
        let area = Rect::new(0., 0., 1000., 600.);
        let tiles = layout_board(&tree, &[], area);
        // 第一层 3 个组 + 它们内部的所有块
        assert!(tiles.len() > 3, "只铺了 {} 块", tiles.len());
        for t in &tiles {
            assert!(t.rect.w >= 1. && t.rect.h >= 1., "{:?} 面积退化了", t.name);
        }
        // 同层的块两两不重叠
        for (i, a) in tiles.iter().enumerate() {
            for b in &tiles[i + 1..] {
                if a.depth != b.depth {
                    continue;
                }
                let overlap = a.rect.x < b.rect.x + b.rect.w
                    && b.rect.x < a.rect.x + a.rect.w
                    && a.rect.y < b.rect.y + b.rect.h
                    && b.rect.y < a.rect.y + a.rect.h;
                assert!(!overlap, "{} 和 {} 重叠了", a.name, b.name);
            }
        }
    }

    #[test]
    fn 零矩形下不算空也不 panic() {
        // 首帧矩形是 0：不能崩，也不能靠它判空（判空走 layer_kids）。
        let tree = demo_tree();
        let tiles = layout_board(&tree, &[], Rect::new(0., 0., 0., 0.));
        for t in &tiles {
            assert!(t.rect.w.is_finite() && t.rect.h.is_finite());
        }
        assert!(!layer_kids(&tree, &[]).is_empty());
    }
}
