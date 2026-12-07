//! 路线图弹窗：**Obsidian Graph View 风格**（demo `fork-graph/preview.html`，用户拍板）。
//!
//! 纯 UI 的一层：不认引擎、不发 HTTP。`Desktop` 打开 / 每帧渲染前把会话树拍成
//! [`GraphData`] 注进来，本模块只决定「怎么摆、怎么画、怎么交互」。
//!
//! ## 三个共用的件（2026-12-07 决策，`decisions.md`）
//!
//! - **物理**：`fdg-sim`（d3-force-3d 的 Rust 移植）。不再手写斥力/弹簧/引力 ——
//!   原选 `forceatlas2`，但它全版本带 `#![feature(trait_alias)]`，nightly-only；
//!   本项目钉 stable，所以吃 `fdg-sim`（Handy / Fruchterman-Reingold 两套力、dt 驱动）。
//! - **画布**：GPUI 自己的 `canvas` + `paint_path`（`board.rs` 里同一个写法）。
//!   圆点、连线都是**同一次 paint 里画的**，所以平移/缩放一起动、没有兄弟遮罩吃点击，
//!   也不吃 `paint_svg` 的单色蒙版限制（`decisions.md` 2026-12-07 代价 ③ 那层的病根）。
//! - **标签**：仍是 div —— 中文走 gpui 字体，不走 usvg。坐标跟圆点同一套
//!   （`to_screen`，含 pan/zoom），所以滚轮时一起动。
//!
//! ## 交互
//!
//! - hover 一个节点 → 邻域亮起、其余压暗；点节点 = 打开那条会话。
//! - 拖节点 = 重排（钉住它，物理继续跑）；拖空白 = 平移；滚轮 = 朝光标缩放。
//! - 弹窗和遮罩是兄弟，点击会继续传给遮罩（`坑.md` 61）—— 所以每个监听都
//!   `stop_propagation` 一次，否则「点什么都关窗」。

use std::collections::HashMap;

use fdg_sim::{ForceGraph, ForceGraphHelper, Simulation, SimulationParameters, force};
use gpui_kit::*;
use nous_engine::types::Session;

/// 画布底色（浅色主题 / 深色主题各一）。不跟 palette —— 见模块头。
const CANVAS_BG_LIGHT: u32 = 0xff191a1e;
const CANVAS_BG_DARK: u32 = 0xff0f1013;
/// 连线颜色（Obsidian 的连线灰）与线宽。
const EDGE_COLOR: u32 = 0xff4a4d57;
const EDGE_W: f32 = 1.1;
/// 压暗后的透明度（邻域高亮时其余节点 / 连线）。
const DIM: f32 = 0.22;
/// hover 节点的光环透明度。
const HALO: f32 = 0.35;

/// 一级分叉家族色板。`[0]` 是主线（灰），`[1..]` 每条一级分叉家族一色。
/// 固定色：画布固定深底，色板跟着画布走，不跟主题（Obsidian 同理）。
pub const FAMILY_COLORS: [u32; 6] = [
    0xffaab2bd,
    0xffe45756,
    0xff4c78a8,
    0xfff58518,
    0xffb279a2,
    0xff76b7a2,
];

/// 弹窗几何（px，调用方按窗口尺寸算）：头部 / 工具条 / 脚注。
pub(crate) const HEAD_H: f32 = 44.;
pub(crate) const TOOL_H: f32 = 36.;
pub(crate) const FOOT_H: f32 = 30.;

/// 一帧的物理步长（`fdg-sim` 的 dt）。
const DT: f32 = 0.035;
/// 打开时跑多少帧让它稳定。
const SETTLE_TICKS: usize = 260;
/// 拖动时每个 move 事件跑多少帧 / 松手后补跑多少帧。
const DRAG_TICKS: usize = 2;
const RELEASE_TICKS: usize = 20;
/// 判定「点击 vs 拖动」的像素距离。
const CLICK_SLOP: f32 = 4.;
/// 节点半径基数 / 每层后代码数加多少 / 封顶层数。
const R_MIN: f32 = 5.;
const R_STEP: f32 = 2.4;
const R_CAP: u32 = 6;

/// 一个节点要画什么：名字、家族（[`FAMILY_COLORS`] 下标）、后代码数。
#[derive(Debug, Clone)]
pub struct NodeInfo {
    pub id: i64,
    pub name: String,
    /// `0` = 主线根，`1..` = 一级分叉家族。
    pub family: u8,
    pub subtree: u32,
}

/// 图数据的不可变快照：`Desktop` 每帧从 `sessions` 拍好注进来。
#[derive(Debug, Clone, Default)]
pub struct GraphData {
    /// 节点（顺序 = 布局种子顺序，稳定可复现）。
    pub nodes: Vec<NodeInfo>,
    /// 边：`(父 id, 子 id)`。
    pub links: Vec<(i64, i64)>,
}

/// 节点半径 = `5 + min(后代码数, 6) * 2.4`（Obsidian 按 backlink 定大小）。
pub fn node_radius(subtree: u32) -> f32 {
    R_MIN + subtree.min(R_CAP) as f32 * R_STEP
}

/// 路线图弹窗状态。`open == false` 时整块不画。
pub struct GraphView {
    open: bool,
    /// 物理引擎（节点数据 = `id`，位置取 `location`）。
    sim: Simulation<i64, ()>,
    /// `id → (x, y)`（每帧从 `sim` 拍出，画的时候不用再穿图）。
    pos: HashMap<i64, (f32, f32)>,
    pan_x: f32,
    pan_y: f32,
    zoom: f32,
    hover: Option<i64>,
    show_all: bool,
    color_on: bool,
    main_only: bool,
    /// 正在拖的节点 id（`None` = 没拖）。
    drag: Option<i64>,
    /// 按下那一点（判点击 vs 拖动）。
    down: Option<(f32, f32)>,
    /// 平移起点（local 坐标 + 当时 pan）。
    panning: Option<(f32, f32, f32, f32)>,
    /// 下一帧渲染时把布局装进视口（打开 / 重新布局 / 家族长出新节点时置位）。
    /// 装的动作要画布尺寸，而那只在 `render` 里有。
    needs_fit: bool,
}

impl Default for GraphView {
    fn default() -> Self {
        Self {
            open: false,
            sim: Simulation::from_graph(
                ForceGraph::default(),
                SimulationParameters::from_force(force::handy(45.0, 0.975, true, true)),
            ),
            pos: HashMap::new(),
            pan_x: 0.,
            pan_y: 0.,
            zoom: 1.,
            hover: None,
            show_all: false,
            color_on: true,
            main_only: false,
            drag: None,
            down: None,
            panning: None,
            needs_fit: false,
        }
    }
}

impl GraphView {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// 打开（或重开）：按数据重建图 → 跑稳 → 拍位置。
    ///
    /// 开着时数据刷新（轮询回来新会话）会重建 —— 位置从零算，但**种子是确定的**
    /// （`fdg-sim` 遍历顺序 = 我们喂进去的顺序），所以长得一样，不跳。
    pub fn open_with(&mut self, data: &GraphData) {
        let mut graph: ForceGraph<i64, ()> = ForceGraph::default();
        let mut idxs = Vec::with_capacity(data.nodes.len());
        for info in &data.nodes {
            idxs.push(graph.add_force_node(info.name.as_str(), info.id));
        }
        let at = |id: i64| data.nodes.iter().position(|n| n.id == id);
        for (parent, child) in &data.links {
            let (Some(a), Some(b)) = (at(*parent), at(*child)) else { continue };
            graph.add_edge(idxs[a], idxs[b], ());
        }
        self.sim = Simulation::from_graph(
            graph,
            SimulationParameters::from_force(force::handy(45.0, 0.975, true, true)),
        );
        // 种子**自己给**：`fdg-sim` 默认的 `reset_node_placement` 抽随机数，
        // 每次打开长得都不一样、单测也没法复现。圆周摆位跟 demo 一个样。
        self.seed();
        self.needs_fit = true;
        self.pan_x = 0.;
        self.pan_y = 0.;
        self.zoom = 1.;
        self.hover = None;
        self.drag = None;
        self.down = None;
        self.panning = None;
        self.run(SETTLE_TICKS);
        self.open = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.drag = None;
        self.down = None;
        self.panning = None;
    }

    pub fn on_esc(&mut self) {
        self.close();
    }

    pub fn set_show_all(&mut self, on: bool) {
        self.show_all = on;
    }

    pub fn set_color_on(&mut self, on: bool) {
        self.color_on = on;
    }

    pub fn set_main_only(&mut self, on: bool) {
        self.main_only = on;
    }

    /// 重新布局：把物理拉回初始状态再跑一轮。
    pub fn relayout(&mut self) {
        self.seed();
        self.needs_fit = true;
        self.run(SETTLE_TICKS);
    }

    /// 把节点按确定性圆周摆回起点（radius 跟条数走，密了自动摊大）。
    fn seed(&mut self) {
        let n = self.sim.get_graph().node_count().max(1);
        let radius = 60. + n as f32 * 14.;
        let idxs: Vec<_> = self.sim.get_graph().node_indices().collect();
        let graph = self.sim.get_graph_mut();
        for (i, ix) in idxs.into_iter().enumerate() {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            let node = &mut graph[ix];
            node.location.x = radius * a.cos();
            node.location.y = radius * a.sin();
            node.location.z = 0.;
            node.old_location = node.location;
            node.velocity.x = 0.;
            node.velocity.y = 0.;
            node.velocity.z = 0.;
        }
    }

    /// 把整棵家族装进 `w × h` 的视口：居中 + 缩放到刚好放得下（留 40px 边）。
    ///
    /// 物理跑完的摊开尺寸跟画布无关（实测 13 个节点能摊到 2600 宽），不装一下
    /// 就是「点开只看见一两个点在边角」。
    pub fn fit(&mut self, w: f32, h: f32) {
        if self.pos.is_empty() || w <= 0. || h <= 0. {
            return;
        }
        let (mut min_x, mut max_x) = (f32::MAX, f32::MIN);
        let (mut min_y, mut max_y) = (f32::MAX, f32::MIN);
        for (x, y) in self.pos.values() {
            min_x = min_x.min(*x);
            max_x = max_x.max(*x);
            min_y = min_y.min(*y);
            max_y = max_y.max(*y);
        }
        let pad = 40.;
        let bw = (max_x - min_x).max(1.);
        let bh = (max_y - min_y).max(1.);
        let zoom = ((w - 2. * pad) / bw).min((h - 2. * pad) / bh).clamp(0.4, 2.);
        let (cx, cy) = ((min_x + max_x) / 2., (min_y + max_y) / 2.);
        self.zoom = zoom;
        self.pan_x = w / 2. - cx * zoom;
        self.pan_y = h / 2. - cy * zoom;
        self.needs_fit = false;
    }

    /// 跑 `ticks` 帧物理，然后把位置拍进 [`Self::pos`]。
    fn run(&mut self, ticks: usize) {
        for _ in 0..ticks {
            self.sim.update(DT);
        }
        // 直接用图的节点权重迭代器：`visit_nodes` 要 `&mut impl Fn`（不能改捕获），
        // 而这里只需要读位置。
        self.pos.clear();
        for n in self.sim.get_graph().node_weights() {
            self.pos.insert(n.data, (n.location.x, n.location.y));
        }
    }

    /// local → 屏幕（画圆 / 连线 / 标签都用它）。
    fn to_screen(&self, local: (f32, f32)) -> (f32, f32) {
        (local.0 * self.zoom + self.pan_x, local.1 * self.zoom + self.pan_y)
    }

    /// 命中测试：local 坐标 → 节点 id。半径 = 节点半径 + 4px。
    fn hit_node(&self, local: (f32, f32), data: &GraphData) -> Option<i64> {
        let mut best: Option<(f32, i64)> = None;
        for (id, at) in &self.pos {
            let r = node_radius(
                data.nodes
                    .iter()
                    .find(|n| n.id == *id)
                    .map(|n| n.subtree)
                    .unwrap_or(1),
            ) + 4.;
            let dx = local.0 - at.0;
            let dy = local.1 - at.1;
            let d2 = dx * dx + dy * dy;
            if d2 <= r * r && best.is_none_or(|(bd, _)| d2 < bd) {
                best = Some((d2, *id));
            }
        }
        best.map(|(_, id)| id)
    }

    /// 邻域：hover 节点自己 + 相邻。
    fn neighborhood(&self, data: &GraphData) -> Option<Vec<i64>> {
        let hot = self.hover?;
        let mut nb = vec![hot];
        for (a, b) in &data.links {
            if *a == hot {
                nb.push(*b);
            } else if *b == hot {
                nb.push(*a);
            }
        }
        Some(nb)
    }

    // ── 事件（坐标已由调用方换算成 local）──────────────────────────────────

    /// 按下：`Some(id)` = 按在节点上，`None` = 按在空白（准备平移）。
    pub fn on_mouse_down(&mut self, local: (f32, f32), data: &GraphData) -> Option<i64> {
        let hit = self.hit_node(local, data);
        self.down = Some(local);
        self.drag = hit;
        if hit.is_none() {
            self.panning = Some((local.0, local.1, self.pan_x, self.pan_y));
        }
        hit
    }

    pub fn on_mouse_move(&mut self, local: (f32, f32), data: &GraphData) {
        if let Some(id) = self.drag {
            // 拖节点：直接写它的位置（物理继续跑其它节点，钉住的手感更像 Obsidian）。
            let graph = self.sim.get_graph_mut();
            let found = graph
                .node_indices()
                .find(|ix| graph[*ix].data == id);
            if let Some(ix) = found {
                let node = &mut graph[ix];
                node.location.x = local.0;
                node.location.y = local.1;
                node.old_location.x = local.0;
                node.old_location.y = local.1;
                node.velocity.x = 0.;
                node.velocity.y = 0.;
            }
            self.run(DRAG_TICKS);
        } else if let Some((sx, sy, ox, oy)) = self.panning {
            self.pan_x = ox + (local.0 - sx);
            self.pan_y = oy + (local.1 - sy);
        } else {
            self.hover = self.hit_node(local, data);
        }
    }

    /// 松手：拖完补跑；没怎么动 = 点击（返回点中的节点 id）。
    pub fn on_mouse_up(&mut self, local: (f32, f32), data: &GraphData) -> Option<i64> {
        let dragged = self.drag.take();
        self.panning = None;
        // **先判点击、再跑物理**：松手补跑的那 20 帧会把节点推开几像素，
        // 顺序反了就是「点一下有时候不中」（单测 `click_vs_drag` 抓过）。
        let clicked = match self.down.take() {
            Some((dx, dy))
                if (local.0 - dx).abs() < CLICK_SLOP && (local.1 - dy).abs() < CLICK_SLOP =>
            {
                self.hit_node(local, data)
            }
            _ => None,
        };
        if dragged.is_some() {
            self.run(RELEASE_TICKS);
        }
        clicked
    }

    /// 滚轮缩放：朝光标放大 / 缩小。
    pub fn on_scroll(&mut self, local: (f32, f32), delta_y: f32) {
        let factor = if delta_y < 0. { 1.12 } else { 1. / 1.12 };
        let z = (self.zoom * factor).clamp(0.4, 2.4);
        // 光标在 local 坐标里不动：pan 跟着光标补偿。
        self.pan_x = local.0 - (local.0 - self.pan_x) * (z / self.zoom);
        self.pan_y = local.1 - (local.1 - self.pan_y) * (z / self.zoom);
        self.zoom = z;
    }
}

/// `Desktop` 拍数据：整棵家族（根 + 全部后代），家族按出现顺序分配稳定色下标。
pub(crate) fn collect_data(sessions: &[Session], root: i64) -> GraphData {
    let mut in_tree: std::collections::HashSet<i64> = std::collections::HashSet::new();
    in_tree.insert(root);
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        for s in sessions
            .iter()
            .filter(|s| s.parent.as_ref().map(|p| p.id) == Some(id))
        {
            if in_tree.insert(s.id) {
                stack.push(s.id);
            }
        }
    }
    // 家族头：最近的「父是根」的祖先；根自己算主线（色 0）。
    let family_key = |id: i64| -> Option<i64> {
        let mut cur = id;
        while let Some(s) = sessions.iter().find(|s| s.id == cur) {
            let Some(parent) = &s.parent else { break };
            let parent_is_root = sessions
                .iter()
                .find(|s| s.id == parent.id)
                .is_some_and(|p| p.parent.is_none());
            if parent_is_root {
                return Some(cur);
            }
            cur = parent.id;
        }
        None
    };
    // 家族配色：按家族头 id 分配色下标（跟出现顺序绑定，重开不变色）。
    let mut family_color: HashMap<i64, u8> = HashMap::new();
    let mut next = 1u8;
    let subtree = |id: i64| -> u32 {
        let mut n = 0u32;
        let mut stack = vec![id];
        while let Some(pid) = stack.pop() {
            n += 1;
            for s in sessions
                .iter()
                .filter(|s| s.parent.as_ref().map(|p| p.id) == Some(pid))
            {
                stack.push(s.id);
            }
        }
        n
    };
    // 节点按 id 升序：种子顺序稳定，布局可复现。
    let mut ids: Vec<i64> = in_tree.iter().copied().collect();
    ids.sort();
    let nodes = ids
        .iter()
        .map(|&id| {
            let s = sessions
                .iter()
                .find(|s| s.id == id)
                .expect("树里的会话一定在列表里");
            let color = match family_key(id) {
                Some(key) => match family_color.get(&key) {
                    Some(&c) => c,
                    None => {
                        let c = next.min(FAMILY_COLORS.len() as u8 - 1);
                        next += 1;
                        family_color.insert(key, c);
                        c
                    }
                },
                None => 0,
            };
            NodeInfo {
                id,
                name: s.name.clone(),
                family: color,
                subtree: subtree(id),
            }
        })
        .collect();
    let links = ids
        .iter()
        .filter_map(|&id| {
            sessions
                .iter()
                .find(|s| s.id == id)
                .and_then(|s| s.parent.as_ref().map(|p| (p.id, id)))
                .filter(|(parent, _)| in_tree.contains(parent))
        })
        .collect();
    GraphData { nodes, links }
}

/// 画这一层（弹窗本体）。`popup` 是弹窗在窗口里的像素矩形，`canvas` 是画布区。
///
/// 事件直接接进 `Desktop`（那边有 `cx` 和会话列表），本模块只出状态与画布内容。
pub fn render(
    state: &mut GraphView,
    data: &GraphData,
    popup: Bounds<Pixels>,
    canvas_area: Bounds<Pixels>,
    cx: &mut Context<crate::app::Desktop>,
) -> AnyElement {
    if !state.open {
        return div().into_any_element();
    }
    if state.needs_fit {
        let (w, h) = (
            canvas_area.size.width.as_f32(),
            canvas_area.size.height.as_f32(),
        );
        state.fit(w, h);
    }
    let bg = if crate::theme::cur().dark {
        CANVAS_BG_DARK
    } else {
        CANVAS_BG_LIGHT
    };
    let nb = state.neighborhood(data);
    let hot = state.hover;

    // ── 画布：连线 + 圆点（同一次 paint，坐标带 pan/zoom）─────────────────
    // 画的时候把每一帧算好的屏幕坐标扣下来，paint 闭包里只读它 —— 拖动时
    // 物理状态会被改，闭包不该抓着 `&mut` 跑。
    let dots: Vec<(f32, f32, f32, u32, bool, bool)> = data
        .nodes
        .iter()
        .filter_map(|info| {
            let at = state.pos.get(&info.id)?;
            let (sx, sy) = state.to_screen(*at);
            let r = node_radius(info.subtree) * state.zoom;
            let dim = hot.is_some_and(|_| !nb.as_ref().is_some_and(|nb| nb.contains(&info.id)))
                || (state.main_only && hot.is_none() && info.family != 0);
            Some((
                sx,
                sy,
                r,
                if state.color_on {
                    FAMILY_COLORS[info.family as usize]
                } else {
                    0xff9aa0ac
                },
                info.id == hot.unwrap_or(i64::MIN),
                dim,
            ))
        })
        .collect();
    let edges: Vec<(f32, f32, f32, f32, bool)> = data
        .links
        .iter()
        .filter_map(|(p, c)| {
            let a = state.pos.get(p)?;
            let b = state.pos.get(c)?;
            let (ax, ay) = state.to_screen(*a);
            let (bx, by) = state.to_screen(*b);
            Some((ax, ay, bx, by, hot.is_none_or(|_| false)))
        })
        .collect();
    let hot_halo: Option<(f32, f32, f32, u32)> = hot.and_then(|id| {
        let at = state.pos.get(&id)?;
        let (sx, sy) = state.to_screen(*at);
        let info = data.nodes.iter().find(|n| n.id == id)?;
        Some((
            sx,
            sy,
            node_radius(info.subtree) * state.zoom + 4.,
            if state.color_on {
                FAMILY_COLORS[info.family as usize]
            } else {
                0xff9aa0ac
            },
        ))
    });
    let canva = canvas(
        |_bounds, _, _| {},
        move |bounds, _, window, _| {
            // `paint_path` 吃的是**绝对坐标**：canvas 的原点不一定在 (0,0)，
            // 忘了加就是整张图平移一个输出区偏移（`坑.md` 34）。
            let (ox, oy) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
            let at = move |p: (f32, f32)| point(px(ox + p.0), px(oy + p.1));

            for (ax, ay, bx, by, _) in &edges {
                let mut pb = PathBuilder::stroke(px(EDGE_W));
                pb.move_to(at((*ax, *ay)));
                pb.line_to(at((*bx, *by)));
                if let Ok(path) = pb.build() {
                    window.paint_path(path, rgb(EDGE_COLOR));
                }
            }
            if let Some((hx, hy, hr, color)) = hot_halo {
                paint_circle(window, at((hx, hy)), hr, color, HALO);
            }
            for (sx, sy, r, color, _, dim) in &dots {
                paint_circle(
                    window,
                    at((*sx, *sy)),
                    *r,
                    *color,
                    if *dim { DIM } else { 0.92 },
                );
            }
        },
    )
    .size_full();

    // ── 标签（div 叠上去，中文走 gpui 字体）───────────────────────────────
    let mut labels: Vec<AnyElement> = Vec::new();
    for info in &data.nodes {
        let show = state.show_all || hot.is_some_and(|_| nb.as_ref().is_some_and(|nb| nb.contains(&info.id)));
        if !show {
            continue;
        }
        let Some(at) = state.pos.get(&info.id) else { continue };
        let (sx, sy) = state.to_screen(*at);
        let r = node_radius(info.subtree) * state.zoom;
        labels.push(
            div()
                .absolute()
                .left(px(sx + r + 5.))
                .top(px(sy - 9. * state.zoom))
                .text_size(px(10.5 * state.zoom))
                .text_color(rgb(if info.id == hot.unwrap_or(i64::MIN) {
                    0xffffffff
                } else {
                    0xff9aa0ac
                }))
                .child(info.name.clone())
                .into_any_element(),
        );
    }

    // ── 图例（画布左下角）：主线 + 每个出现过的家族 + 大小示意 ─────────────
    let mut legend: Vec<AnyElement> = Vec::new();
    let mut seen = vec![0u8];
    for info in &data.nodes {
        if !seen.contains(&info.family) {
            seen.push(info.family);
            let label = info.name.split('·').next().unwrap_or("").trim().to_string();
            legend.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_size(px(10.))
                    .text_color(rgb(0xff9aa0ac))
                    .child(
                        div()
                            .flex_none()
                            .w(px(9.))
                            .h(px(9.))
                            .rounded(px(4.5))
                            .bg(rgb(FAMILY_COLORS[info.family as usize])),
                    )
                    .child(label)
                    .into_any_element(),
            );
        }
    }

    #[derive(Clone, Copy)]
    enum Tool {
        Relayout,
        All,
        Color,
        Main,
    }
    let tool = |label: &str, active: bool, action: Tool, cx: &mut Context<crate::app::Desktop>| {
        div()
            .id(ElementId::Name(format!("graph-tool-{label}").into()))
            .flex_none()
            .border_1()
            .border_color(rgb(if active { 0xff6a6d78 } else { 0xff3a3c44 }))
            .bg(rgb(if active { 0xff3d3f4a } else { 0xff23242b }))
            .text_color(rgb(if active { 0xffffffff } else { 0xffc9ccd4 }))
            .text_size(px(11.))
            .rounded(px(999.))
            .px(px(11.))
            .py(px(3.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                cx.stop_propagation();
                match action {
                    Tool::Relayout => this.graph_relayout(cx),
                    Tool::All => {
                        this.graph_view.set_show_all(!this.graph_view.show_all);
                        cx.notify();
                    }
                    Tool::Color => {
                        this.graph_view.set_color_on(!this.graph_view.color_on);
                        cx.notify();
                    }
                    Tool::Main => {
                        this.graph_view.set_main_only(!this.graph_view.main_only);
                        cx.notify();
                    }
                }
            }))
            .child(label.to_string())
    };

    let (ox, oy) = (
        canvas_area.origin.x.as_f32(),
        canvas_area.origin.y.as_f32(),
    );
    div()
        .id(ElementId::Name("graph-popup".into()))
        .flex()
        .flex_col()
        .absolute()
        .left(px(popup.origin.x.as_f32()))
        .top(px(popup.origin.y.as_f32()))
        .w(px(popup.size.width.as_f32()))
        .h(px(popup.size.height.as_f32()))
        .bg(rgb(bg))
        .rounded(px(12.))
        .overflow_hidden()
        // 点弹窗本体不关窗：只「吃掉」不够 —— 同一个点击还会传给兄弟那层遮罩
        // （`坑.md` 61）。这里 stop 一次，下面是各个具体监听的 stop。
        .on_click(|_: &ClickEvent, _: &mut Window, cx: &mut App| cx.stop_propagation())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(14.))
                .h(px(HEAD_H))
                .text_color(rgb(0xffe8e8e8))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(14.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child("路线图 · Graph View"),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(rgb(0xff8a8d96))
                        .child(format!(
                            "{} 节点 · {} 边",
                            data.nodes.len(),
                            data.links.len()
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .gap(px(6.))
                .px(px(14.))
                .h(px(TOOL_H))
                .items_center()
                .child(tool("重新布局", state.open, Tool::Relayout, cx))
                .child(tool("显示全部标签", state.show_all, Tool::All, cx))
                .child(tool("按家族着色", state.color_on, Tool::Color, cx))
                .child(tool("只看主线", state.main_only, Tool::Main, cx)),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(px(0.))
                .cursor_grab()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.graph_mouse_down(
                            (
                                (ev.position.x.as_f32() - ox) / this.graph_view.zoom,
                                (ev.position.y.as_f32() - oy) / this.graph_view.zoom,
                            ),
                            cx,
                        );
                    }),
                )
                .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _w, cx| {
                    cx.stop_propagation();
                    this.graph_mouse_move(
                        (
                            (ev.position.x.as_f32() - ox) / this.graph_view.zoom,
                            (ev.position.y.as_f32() - oy) / this.graph_view.zoom,
                        ),
                        cx,
                    );
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseUpEvent, _w, cx| {
                        cx.stop_propagation();
                        this.graph_mouse_up(
                            (
                                (ev.position.x.as_f32() - ox) / this.graph_view.zoom,
                                (ev.position.y.as_f32() - oy) / this.graph_view.zoom,
                            ),
                            cx,
                        );
                    }),
                )
                .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _w, cx| {
                    cx.stop_propagation();
                    // line_height 20px 是「一行滚一格」的换算系数，跟图谱缩放无关。
                    let dy = ev.delta.pixel_delta(px(20.)).y.as_f32();
                    this.graph_scroll(
                        (
                            (ev.position.x.as_f32() - ox) / this.graph_view.zoom,
                            (ev.position.y.as_f32() - oy) / this.graph_view.zoom,
                        ),
                        dy,
                        cx,
                    );
                }))
                .child(canva)
                .children(labels)
                .child(
                    div()
                        .absolute()
                        .left(px(12.))
                        .bottom(px(10.))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .px(px(11.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(rgb(0xff3a3c44))
                        .bg(rgba(0x7514151a))
                        .children(legend),
                ),
        )
        .child(
            div()
                .px(px(14.))
                .h(px(FOOT_H))
                .text_size(px(11.))
                .text_color(rgb(0xff8a8d96))
                .child("力导向布局 · 节点大小 = 后代码数 · 边 = parent 指针 · 点节点打开会话"),
        )
        .into_any_element()
}

/// 画一个圆（用 48 段折线逼近椭圆 —— `board.rs` 的同一套做法，比手写贝塞尔少一个
/// 出错的地方）。
fn paint_circle(
    window: &mut Window,
    center: gpui::Point<gpui::Pixels>,
    radius: f32,
    color: u32,
    opacity: f32,
) {
    let steps = 48;
    let mut pb = PathBuilder::fill();
    for i in 0..=steps {
        let t = i as f32 / steps as f32 * std::f32::consts::TAU;
        let p = point(
            center.x + px(radius * t.cos()),
            center.y + px(radius * t.sin()),
        );
        if i == 0 {
            pb.move_to(p);
        } else {
            pb.line_to(p);
        }
    }
    pb.close();
    if let Ok(path) = pb.build() {
        window.paint_path(path, Hsla::from(rgb(color)).opacity(opacity));
    }
}

/// 弹窗后面的遮罩：点空白处关（跟分叉面板同一套：遮罩在前、弹窗在后，后者盖前者）。
pub fn scrim(cx: &mut Context<crate::app::Desktop>) -> AnyElement {
    div()
        .id(ElementId::Name("graph-scrim".into()))
        .absolute()
        .inset_0()
        .bg(hsla(0., 0., 0., 0.26))
        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
            cx.stop_propagation();
            this.close_graph(cx)
        }))
        .into_any_element()
}
#[cfg(test)]
mod tests {
    use super::{collect_data, node_radius, GraphView, FAMILY_COLORS, SETTLE_TICKS};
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

    /// demo 那棵家族：test5 根，四条一级分叉，其中 bash 那条分了三层。
    fn family() -> Vec<Session> {
        vec![
            s(139651, "test5", None),
            s(140102, "test5 · 从 bash 分叉", Some(139651)),
            s(140201, "test5 · 从 npm view 分叉", Some(139651)),
            s(140300, "test5 · 从 read 分叉", Some(139651)),
            s(140340, "test5 · 从 grep 分叉", Some(139651)),
            s(140355, "性能调优", Some(140102)),
            s(140388, "部署脚本", Some(140102)),
            s(140410, "缓存方案", Some(140355)),
            s(140466, "内存分析", Some(140355)),
            s(140477, "部署回滚", Some(140388)),
            s(140512, "缓存淘汰策略", Some(140410)),
            s(140533, "LRU 实现对比", Some(140512)),
            s(140544, "CLOCK 算法研究", Some(140533)),
        ]
    }

    /// 家族色：主线灰、每条一级分叉一色、深层归到家族头。
    #[test]
    fn family_colors() {
        let data = collect_data(&family(), 139651);
        assert_eq!(data.nodes.len(), 13);
        assert_eq!(data.links.len(), 12);
        let fam = |id: i64| data.nodes.iter().find(|n| n.id == id).unwrap().family;
        assert_eq!(fam(139651), 0, "根 = 主线灰");
        assert_eq!(fam(140102), 1);
        assert_eq!(fam(140201), 2);
        assert_eq!(fam(140300), 3);
        assert_eq!(fam(140340), 4);
        // 深层会话归到最近的一级分叉家族（bash），不是根、也不是自己。
        for id in [140355, 140410, 140466, 140512, 140533, 140544] {
            assert_eq!(fam(id), 1, "{id} 该归 bash 家族");
        }
        assert!(data
            .nodes
            .iter()
            .all(|n| (n.family as usize) < FAMILY_COLORS.len()));
    }

    /// 后代码数：含自己、深层累加。
    #[test]
    fn subtree_counts() {
        let data = collect_data(&family(), 139651);
        let sub = |id: i64| data.nodes.iter().find(|n| n.id == id).unwrap().subtree;
        assert_eq!(sub(139651), 13, "整棵家族");
        assert_eq!(sub(140544), 1, "叶子只有自己");
        assert_eq!(sub(140102), 9, "102 自己 + 355/388/410/466/477/512/533/544");
        assert_eq!(sub(140410), 4, "410 → 512 → 533 → 544");
    }

    /// 物理跑得完、坐标有限 —— 新实现**不做 clamp**（旧的手写版会夹在画布边里），
    /// 所以「飞走 / NaN」这条得靠物理自己保证。顺手把实际范围打出来，肉眼可核对。
    #[test]
    fn settle_positions_are_finite() {
        let data = collect_data(&family(), 139651);
        let mut view = GraphView::default();
        view.open_with(&data);
        assert!(view.is_open());
        assert_eq!(view.pos.len(), data.nodes.len(), "每个节点都有位置");
        let mut xs: Vec<f32> = vec![];
        let mut ys: Vec<f32> = vec![];
        for at in view.pos.values() {
            assert!(at.0.is_finite() && at.1.is_finite(), "坐标出现 NaN/inf");
            xs.push(at.0);
            ys.push(at.1);
        }
        let span = |v: &mut Vec<f32>| {
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            v[v.len() - 1] - v[0]
        };
        let (dx, dy) = (span(&mut xs), span(&mut ys));
        assert!(dx < 2400. && dy < 2400., "家族摊开得过宽：{dx:.0}×{dy:.0}");
    }

    /// 点节点中心 = 命中它；点远处 = 不命中。
    #[test]
    fn hit_test() {
        let data = collect_data(&family(), 139651);
        let mut view = GraphView::default();
        view.open_with(&data);
        let (id, at) = view.pos.iter().map(|(k, v)| (*k, *v)).next().unwrap();
        assert_eq!(view.hit_node(at, &data), Some(id));
        assert_eq!(view.hit_node((at.0 + 5000., at.1 + 5000.), &data), None);
    }

    /// 点击判定：按下没动 → 点击；拖动过 → 不是点击。
    #[test]
    fn click_vs_drag() {
        let data = collect_data(&family(), 139651);
        let mut view = GraphView::default();
        view.open_with(&data);
        let (id, _) = view.pos.iter().map(|(k, v)| (*k, *v)).next().unwrap();
        // 每次都要**现取**位置：松手补跑 20 帧物理，节点会挪几像素。
        let at = |v: &GraphView| v.pos[&id];
        let p0 = at(&view);
        assert_eq!(view.on_mouse_down(p0, &data), Some(id));
        assert_eq!(view.on_mouse_up(p0, &data), Some(id), "没动 = 点击");
        // 拖出去一段再松手：不是点击。
        let p1 = at(&view);
        assert_eq!(view.on_mouse_down(p1, &data), Some(id));
        view.on_mouse_move((p1.0 + 60., p1.1 + 60.), &data);
        assert_eq!(view.on_mouse_up((p1.0 + 60., p1.1 + 60.), &data), None);
    }

    /// 缩放：朝光标，光标对着的那个 local 点不动。
    #[test]
    fn zoom_toward_cursor() {
        let mut view = GraphView::default();
        view.open_with(&collect_data(&family(), 139651));
        let before = ((400. - view.pan_x) / view.zoom, (300. - view.pan_y) / view.zoom);
        view.on_scroll((400., 300.), -1.);
        let after = ((400. - view.pan_x) / view.zoom, (300. - view.pan_y) / view.zoom);
        assert!((view.zoom - 1.12).abs() < 1e-6, "放大一格 = ×1.12");
        assert!((before.0 - after.0).abs() < 1e-3 && (before.1 - after.1).abs() < 1e-3);
    }

    /// 重新布局：同种子同 tick 数 → 同样的结果（可复现）。
    #[test]
    fn relayout_is_deterministic() {
        let data = collect_data(&family(), 139651);
        let mut a = GraphView::default();
        a.open_with(&data);
        let mut b = GraphView::default();
        b.open_with(&data);
        b.relayout();
        a.relayout();
        let key = |v: &GraphView| {
            let mut out: Vec<(i64, i32, i32)> = v
                .pos
                .iter()
                .map(|(k, p)| (*k, (p.0 * 10.) as i32, (p.1 * 10.) as i32))
                .collect();
            out.sort();
            out
        };
        assert_eq!(key(&a), key(&b), "布局不可复现就是随机种子漏了");
        let _ = SETTLE_TICKS;
    }

    /// 节点半径随后代码数涨、封顶六层。
    #[test]
    fn radius_by_subtree() {
        assert_eq!(node_radius(1), 5. + 2.4, "叶子：1 个后代 × 2.4");
        assert_eq!(node_radius(6), 5. + 6. * 2.4);
        assert_eq!(node_radius(99), node_radius(6), "封顶");
    }
}
