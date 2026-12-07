//! 路线图弹窗：**Obsidian Graph View 风格**（demo `fork-graph/preview.html`，用户拍板）。
//!
//! 纯 UI 的一层：不认引擎、不发 HTTP。`Desktop` 打开 / 每帧渲染前把会话树拍成
//! [`GraphData`] 注进来，本模块只决定「怎么摆、怎么画、怎么交互」。
//!
//! 三个 Obsidian 手感（demo 里验过的）：
//! - **力导向物理布局**：节点斥力（`2600/d²`，512px 截断）+ 边弹簧（自然长 110）+ 向心
//!   引力，打开时同步跑 420 tick 稳定；拖节点 reheat 0.4，松手再跑 40 tick。
//! - **节点大小 = 后代条数**（Obsidian 按 backlink 数），边 = `parent` 指针。
//! - **邻域高亮**：hover 一个节点 → 它的邻域亮起、其余压暗（Obsidian local graph）。
//!
//! 画布是**自带的深色舞台**（不跟主题 palette）：图谱这类「画布」跟 Obsidian 的
//! 图谱视图一样固定深底，节点色板（[`FAMILY_COLORS`]）也因此固定。
//!
//! 渲染限制（`decisions.md` 2026-11-19 代价 ③）：gpui 的 `paint_svg` 是**单色 alpha
//! 蒙版**（整张 SVG 染一个色），所以边一层 SVG、每个家族一层 SVG；标签用 div 叠
//! 上去 —— 中文走 gpui 字体，不走 usvg。
//!
//! 坐标（`decisions.md` 代价 ②）：画布矩形由调用方按 `window.window_bounds()` 推算
//! （弹窗是定死的相对尺寸），不是布局测量值；窗口 resize 那一帧自愈。

use std::collections::{HashMap, HashSet};

use gpui_kit::*;
use nous_engine::types::Session;

/// 画布底色（浅色主题 / 深色主题各一）。不跟 palette —— 见模块头。
const CANVAS_BG_LIGHT: u32 = 0xff191a1e;
const CANVAS_BG_DARK: u32 = 0xff0f1013;
/// 节点描边（跟画布底走，把点从背景里抠出来）。
const CANVAS_EDGE_STROKE: &str = "#191a1e";
/// 边的颜色（Obsidian 的连线灰）。
const EDGE_COLOR: &str = "#4a4d57";
/// 压暗后的透明度（邻域高亮时其余节点 / 边）。
const DIM: f32 = 0.22;
/// hover 节点的 halo 透明度。
const HALO: f32 = 0.35;

/// 一级分叉家族色板。`[0]` 是主线（灰），`[1..]` 每条一级分叉家族一色。
/// 固定色：画布固定深底，色板跟着画布走，不跟主题（Obsidian 同理）。
pub const FAMILY_COLORS: [&str; 6] = ["#aab2bd", "#e45756", "#4c78a8", "#f58518", "#b279a2", "#76b7a2"];

/// 力导向常数（照 demo，同一套手感）。
const REPULSION: f32 = 2600.;
const REPULSION_CUTOFF: f32 = 512. * 512.;
const SPRING_REST: f32 = 110.;
const SPRING_K: f32 = 0.012;
const GRAVITY: f32 = 0.0035;
const DAMPING: f32 = 0.86;
const ALPHA_DECAY: f32 = 0.012;
/// 节点活动半径下限（跟画布留边）。
const PAD: f32 = 30.;
/// tick 用的虚拟画布尺寸（渲染时按真实 rect clamp，误差下一帧自愈）。
const VIRTUAL_W: f32 = 900.;
const VIRTUAL_H: f32 = 560.;

/// 打开时跑多少 tick（demo 同款：420 够稳定）。
const SETTLE_TICKS: usize = 420;
/// 拖动时每个 move 事件跑多少 tick。
const DRAG_TICKS: usize = 3;
/// 松手 reheat 后跑多少 tick。
const RELEASE_TICKS: usize = 40;
/// 判定「点击 vs 拖动」的像素距离。
const CLICK_SLOP: f32 = 4.;

/// 弹窗几何（px，调用方按窗口尺寸算）：头部 / 工具条 / 画布 / 脚注。
pub(crate) const HEAD_H: f32 = 44.;
pub(crate) const TOOL_H: f32 = 36.;
pub(crate) const FOOT_H: f32 = 30.;

/// 一个节点要画什么：名字、家族（`FAMILY_COLORS` 下标）、后代条数。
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


/// 布局里的一个节点（位置 / 速度 / 是否被钉住）。
#[derive(Debug, Clone)]
struct GNode {
    id: i64,
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    fixed: bool,
}

/// 路线图弹窗状态。`open == false` 时整块不画。
pub struct GraphView {
    open: bool,
    nodes: Vec<GNode>,
    links: Vec<(i64, i64)>,
    alpha: f32,
    pan_x: f32,
    pan_y: f32,
    zoom: f32,
    hover: Option<i64>,
    show_all: bool,
    color_on: bool,
    main_only: bool,
    /// 正在拖的节点下标（`None` = 没拖）。
    drag: Option<usize>,
    /// 按下那一点（判点击 vs 拖动）。
    down: Option<(f32, f32)>,
    /// 平移起点（local 坐标 + 当时 pan）。
    panning: Option<(f32, f32, f32, f32)>,
}

impl Default for GraphView {
    fn default() -> Self {
        Self {
            open: false,
            nodes: vec![],
            links: vec![],
            alpha: 1.,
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
        }
    }
}

impl GraphView {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// 打开（或重开）：按数据重建节点与边。
    ///
    /// 已有的节点**保留位置** —— 开着时数据刷新（轮询回来新会话）不该让画布跳一下；
    /// 新节点按圆形种子摆，跟 demo 一样。
    pub fn open_with(&mut self, data: &GraphData) {
        let mut kept: HashMap<i64, GNode> =
            self.nodes.iter().map(|n| (n.id, n.clone())).collect();
        let mut nodes = Vec::with_capacity(data.nodes.len());
        for (i, info) in data.nodes.iter().enumerate() {
            let (x, y) = seed(i, data.nodes.len());
            match kept.remove(&info.id) {
                Some(n) => nodes.push(n),
                None => nodes.push(GNode {
                    id: info.id,
                    x,
                    y,
                    vx: 0.,
                    vy: 0.,
                    fixed: false,
                }),
            }
        }
        self.nodes = nodes;
        self.links = data.links.clone();
        self.reset_view();
        self.alpha = 1.;
        self.hover = None;
        self.drag = None;
        self.down = None;
        self.panning = None;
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

    /// 平移 / 缩放复位（每次打开都回到初始视角）。
    pub fn reset_view(&mut self) {
        self.pan_x = 0.;
        self.pan_y = 0.;
        self.zoom = 1.;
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

    /// 重新布局：位置重置成种子、alpha 拉满再跑一轮。
    pub fn relayout(&mut self) {
        let total = self.nodes.len();
        for (i, n) in self.nodes.iter_mut().enumerate() {
            let (x, y) = seed(i, total);
            n.x = x;
            n.y = y;
            n.vx = 0.;
            n.vy = 0.;
            n.fixed = false;
        }
        self.alpha = 1.;
        self.run(SETTLE_TICKS);
    }

    /// 一个物理 tick：斥力 → 弹簧 → 向心引力 → 积分 + clamp。
    fn tick(&mut self) {
        let n = self.nodes.len();
        for i in 0..n {
            for j in (i + 1)..n {
                let (dx, dy) = {
                    let a = &self.nodes[i];
                    let b = &self.nodes[j];
                    (b.x - a.x, b.y - a.y)
                };
                let d2 = dx * dx + dy * dy;
                if d2 > REPULSION_CUTOFF {
                    continue;
                }
                let d2 = d2.max(1.);
                let d = d2.sqrt();
                let f = REPULSION / d2;
                let fx = dx / d * f;
                let fy = dy / d * f;
                self.nodes[i].vx -= fx;
                self.nodes[i].vy -= fy;
                self.nodes[j].vx += fx;
                self.nodes[j].vy += fy;
            }
        }
        for (parent, child) in &self.links {
            let (ia, ib) = match (
                self.nodes.iter().position(|x| x.id == *parent),
                self.nodes.iter().position(|x| x.id == *child),
            ) {
                (Some(a), Some(b)) => (a, b),
                _ => continue,
            };
            let (dx, dy) = {
                let a = &self.nodes[ia];
                let b = &self.nodes[ib];
                (b.x - a.x, b.y - a.y)
            };
            let d = (dx * dx + dy * dy).sqrt().max(1.);
            let f = (d - SPRING_REST) * SPRING_K;
            let fx = dx / d * f;
            let fy = dy / d * f;
            self.nodes[ia].vx += fx;
            self.nodes[ia].vy += fy;
            self.nodes[ib].vx -= fx;
            self.nodes[ib].vy -= fy;
        }
        let cx = VIRTUAL_W / 2.;
        let cy = VIRTUAL_H / 2.;
        for n in &mut self.nodes {
            n.vx += (cx - n.x) * GRAVITY;
            n.vy += (cy - n.y) * GRAVITY;
            n.vx *= DAMPING;
            n.vy *= DAMPING;
            if !n.fixed {
                n.x += n.vx * self.alpha;
                n.y += n.vy * self.alpha;
            }
            n.x = n.x.clamp(PAD, VIRTUAL_W - PAD);
            n.y = n.y.clamp(PAD, VIRTUAL_H - PAD);
        }
        self.alpha = (self.alpha - ALPHA_DECAY).max(0.);
    }

    fn run(&mut self, ticks: usize) {
        if self.nodes.is_empty() {
            return;
        }
        for _ in 0..ticks {
            self.tick();
        }
    }

    /// 按下：`Some(id)` = 按在节点上（准备拖它 / 点它），`None` = 按在空白（准备平移）。
    pub fn on_mouse_down(&mut self, local: (f32, f32), data: &GraphData) -> Option<i64> {
        let hit = self.hit_node(local, data);
        self.down = Some(local);
        if let Some(idx) = hit {
            if let Some(n) = self.nodes.get_mut(idx) {
                n.fixed = true;
            }
            self.drag = Some(idx);
        } else {
            self.panning = Some((local.0, local.1, self.pan_x, self.pan_y));
        }
        hit.and_then(|i| self.nodes.get(i).map(|n| n.id))
    }

    /// 移动：拖节点（reheat）/ 平移 / hover 判定。
    pub fn on_mouse_move(&mut self, local: (f32, f32), data: &GraphData) {
        if let Some(idx) = self.drag {
            if let Some(n) = self.nodes.get_mut(idx) {
                n.x = local.0;
                n.y = local.1;
            }
            self.alpha = 0.4;
            self.run(DRAG_TICKS);
        } else if let Some((sx, sy, ox, oy)) = self.panning {
            self.pan_x = ox + (local.0 - sx);
            self.pan_y = oy + (local.1 - sy);
        } else {
            self.hover = self.hit_node(local, data).and_then(|i| self.nodes.get(i).map(|n| n.id));
        }
    }

    /// 松手：拖完 reheat；没怎么动 = 点击（返回点中的节点 id，调用方去打开会话）。
    pub fn on_mouse_up(&mut self, local: (f32, f32), data: &GraphData) -> Option<i64> {
        let was_drag = self.drag.take();
        self.panning = None;
        if let Some(idx) = was_drag {
            if let Some(n) = self.nodes.get_mut(idx) {
                n.fixed = false;
            }
            self.alpha = 0.4;
            self.run(RELEASE_TICKS);
        }
        let Some((dx, dy)) = self.down else { return None };
        self.down = None;
        if (local.0 - dx).abs() < CLICK_SLOP && (local.1 - dy).abs() < CLICK_SLOP {
            return self.hit_node(local, data).and_then(|i| self.nodes.get(i).map(|n| n.id));
        }
        None
    }

    /// 滚轮缩放：朝光标放大 / 缩小（Obsidian / demo 同款手感）。
    pub fn on_scroll(&mut self, local: (f32, f32), delta: f32) {
        let factor = if delta < 0. { 1.12 } else { 1. / 1.12 };
        let z = (self.zoom * factor).clamp(0.4, 2.4);
        // 光标在 local 坐标里不动：pan 跟着光标补偿。
        self.pan_x = local.0 - (local.0 - self.pan_x) * (z / self.zoom);
        self.pan_y = local.1 - (local.1 - self.pan_y) * (z / self.zoom);
        self.zoom = z;
    }

    /// 邻域：hover 节点自己 + 相邻（`None` = 没有高亮，全亮）。
    fn neighborhood(&self) -> Option<HashSet<i64>> {
        let hot = self.hover?;
        let mut nb = HashSet::new();
        nb.insert(hot);
        for (a, b) in &self.links {
            if *a == hot {
                nb.insert(*b);
            } else if *b == hot {
                nb.insert(*a);
            }
        }
        Some(nb)
    }

    /// local → 屏幕（画圆 / 线 / 标签都用它）。
    fn to_screen(&self, local: (f32, f32)) -> (f32, f32) {
        (local.0 * self.zoom + self.pan_x, local.1 * self.zoom + self.pan_y)
    }

    /// 命中测试：半径 = 节点半径 + 4px。
    fn hit_node(&self, local: (f32, f32), data: &GraphData) -> Option<usize> {
        for (i, n) in self.nodes.iter().enumerate() {
            let r = node_radius(
                data.nodes
                    .iter()
                    .find(|x| x.id == n.id)
                    .map(|x| x.subtree)
                    .unwrap_or(1),
            );
            let dx = local.0 - n.x;
            let dy = local.1 - n.y;
            if dx * dx + dy * dy <= (r + 4.) * (r + 4.) {
                return Some(i);
            }
        }
        None
    }
}

/// 布局种子（demo 同款：圆周 + 正弦扰动，确定性 —— 每次打开长得一样）。
fn seed(i: usize, total: usize) -> (f32, f32) {
    let a = i as f32 / total.max(1) as f32 * std::f32::consts::TAU;
    (300. + a.cos() * 180., 220. + (i as f32 * 2.7).sin() * 140.)
}

/// 节点半径 = `5 + min(后代条数, 6) * 2.4`（Obsidian 按 backlink 定大小）。
pub fn node_radius(subtree: u32) -> f32 {
    5. + subtree.min(6) as f32 * 2.4
}

/// `Desktop` 拍数据：整棵家族（根 + 全部后代），家族按出现顺序分配稳定色下标。
pub(crate) fn collect_data(sessions: &[Session], root: i64) -> GraphData {
    let mut in_tree: HashSet<i64> = HashSet::new();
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
        loop {
            let Some(s) = sessions.iter().find(|s| s.id == cur) else { break };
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
            let s = sessions.iter().find(|s| s.id == id).expect("树里的会话一定在列表里");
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

/// 十六进制色 → u32（`rgb()` 收 u32）。
fn hex(hex: &str) -> u32 {
    u32::from_str_radix(&hex[1..], 16).unwrap_or(0xff9aa0ac) | 0xff000000
}

/// 画这一层（弹窗本体）。`popup` 是弹窗在窗口里的像素矩形，`canvas` 是画布区
/// （弹窗内偏移见 [`HEAD_H`] / [`TOOL_H`]）。事件直接接进 `Desktop`（那边有 `cx`
/// 和会话列表），本模块只出状态与 SVG 内容。
pub fn render(
    state: &mut GraphView,
    data: &GraphData,
    popup: Bounds<Pixels>,
    canvas: Bounds<Pixels>,
    cx: &mut Context<crate::app::Desktop>,
) -> AnyElement {
    if !state.open {
        return div().into_any_element();
    }
    let (w, h) = (canvas.size.width.as_f32(), canvas.size.height.as_f32());
    // 打开那一帧就把布局跑稳（渲染前同步 420 tick，几十节点无所谓）。
    if state.alpha > 0.99 {
        state.run(SETTLE_TICKS);
    }
    let bg = if crate::theme::cur().dark { CANVAS_BG_DARK } else { CANVAS_BG_LIGHT };
    let nb = state.neighborhood();
    let hot = state.hover;

    // ── SVG 内容：边一层、每个家族一层（单色蒙版限制，见模块头）──────────
    let mut edges = String::new();
    for (parent, child) in &data.links {
        let Some(a) = state.nodes.iter().find(|n| n.id == *parent) else { continue };
        let Some(b) = state.nodes.iter().find(|n| n.id == *child) else { continue };
        let dim = hot.is_some_and(|hot| *parent != hot && *child != hot);
        edges.push_str(&format!(
            "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"{EDGE_COLOR}\" stroke-opacity=\"{:.2}\" stroke-width=\"1.1\"/>",
            a.x, a.y, b.x, b.y,
            if dim { DIM } else { 1. }
        ));
    }
    let mut family_svgs: std::collections::HashMap<u8, String> = std::collections::HashMap::new();
    for info in &data.nodes {
        let Some(n) = state.nodes.iter().find(|x| x.id == info.id) else { continue };
        let r = node_radius(info.subtree);
        let is_hot = hot.is_some_and(|h| info.id == h);
        let dim = hot.is_some_and(|_| !nb.as_ref().is_some_and(|nb| nb.contains(&info.id)))
            || state.main_only && hot.is_none() && info.family != 0;
        let color = if state.color_on {
            FAMILY_COLORS[info.family as usize]
        } else {
            "#9aa0ac"
        };
        if is_hot {
            family_svgs
                .entry(info.family)
                .or_insert_with(String::new)
                .push_str(&format!(
                    "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"{:.1}\" fill=\"{color}\" fill-opacity=\"{:.2}\"/>",
                    n.x, n.y, r + 4., HALO
                ));
        }
        family_svgs
            .entry(info.family)
            .or_insert_with(String::new)
            .push_str(&format!(
            "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"{:.1}\" fill=\"{color}\" fill-opacity=\"{:.2}\" stroke=\"{CANVAS_EDGE_STROKE}\" stroke-width=\"1.5\"/>",
            n.x, n.y, r,
            if dim { DIM } else { 0.92 }
        ));
    }

    let svg_el = |bytes: &str, color: u32| {
        // `paint_svg` 要一整份 SVG 文档（usvg 报「document does not have a root
        // node」就是裸片段）—— 根元素带 xmlns，尺寸跟画布一致。
        let doc = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w:.0}\" height=\"{h:.0}\">{bytes}</svg>"
        );
        svg()
            .data(doc.as_bytes())
            .text_color(rgb(color))
            .w(px(w))
            .h(px(h))
            .absolute()
            .left_0()
            .top_0()
    };

    // ── 标签（div 叠上去，中文走 gpui 字体）───────────────────────────────
    let mut labels: Vec<AnyElement> = Vec::new();
    for info in &data.nodes {
        let show = state.show_all
            || hot.is_some_and(|_| nb.as_ref().is_some_and(|nb| nb.contains(&info.id)));
        if !show {
            continue;
        }
        let Some(n) = state.nodes.iter().find(|x| x.id == info.id) else { continue };
        let (sx, sy) = state.to_screen((n.x, n.y));
        let r = node_radius(info.subtree) * state.zoom;
        labels.push(
            div()
                .absolute()
                .left(px(sx + r + 5.))
                .top(px(sy - 9.))
                .text_size(px(10.5))
                .text_color(rgb(if hot.is_some_and(|h| info.id == h) { 0xffffffff } else { 0xff9aa0ac }))
                .child(info.name.clone())
                .into_any_element(),
        );
    }

    // ── 图例（画布左下角）：主线 + 每个出现过的家族 + 大小示意 ────────────
    let mut legend: Vec<AnyElement> = Vec::new();
    let mut seen = vec![0u8];
    let legend_item = |color: u32, label: String| {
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
                    .rounded_full()
                    .bg(rgb(color)),
            )
            .child(label)
            .into_any_element()
    };
    for info in &data.nodes {
        if !seen.contains(&info.family) {
            seen.push(info.family);
            let label = info.name.split("· ").next().unwrap_or("").to_string();
            legend.push(legend_item(hex(FAMILY_COLORS[info.family as usize]), label));
        }
    }

    #[derive(Clone, Copy)]
    enum Tool {
        Relayout,
        All,
        Color,
        Main,
    }
    let tool = |label: &str, active: bool, action: Tool| {
        div()
            .id(ElementId::Name(format!("graph-tool-{label:?}").into()))
            .flex_none()
            .border_1()
            .border_color(rgb(if active { 0xff6a6d78 } else { 0xff3a3c44 }))
            .bg(rgb(if active { 0xff3d3f4a } else { 0xff23242b }))
            .text_color(rgb(if active { 0xffffffff } else { 0xffc9ccd4 }))
            .text_size(px(11.))
            .rounded_full()
            .px(px(11.))
            .py(px(3.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| match action {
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
            }))
            .child(label.to_string())
    };

    let (ox, oy) = (canvas.origin.x.as_f32(), canvas.origin.y.as_f32());
    div()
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
                .child(tool("重新布局", state.alpha > 0.5, Tool::Relayout))
                .child(tool("显示全部标签", state.show_all, Tool::All))
                .child(tool("按家族着色", state.color_on, Tool::Color))
                .child(tool("只看主线", state.main_only, Tool::Main)),
        )
        .child(
            div()
                .relative()
                .absolute()
                .left_0()
                .top(px(HEAD_H + TOOL_H))
                .w(px(w))
                .h(px(h))
                .bg(rgb(bg))
                .cursor_grab()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, ev: &gpui::MouseDownEvent, _w, cx| {
                        this.graph_mouse_down((ev.position.x.as_f32() - ox, ev.position.y.as_f32() - oy), cx);
                    }),
                )
                .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _w, cx| {
                    this.graph_mouse_move((ev.position.x.as_f32() - ox, ev.position.y.as_f32() - oy), cx);
                }))
                .on_mouse_up(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, ev: &gpui::MouseUpEvent, _w, cx| {
                        this.graph_mouse_up((ev.position.x.as_f32() - ox, ev.position.y.as_f32() - oy), cx);
                    }),
                )
                .on_scroll(cx.listener(move |this, ev: &gpui::ScrollEvent, _w, cx| {
                    // line_height 20px 是「一行滚一格」的换算系数，跟图谱缩放无关。
                    let dy = ev.delta.pixel_delta(px(20.)).y.as_f32();
                    this.graph_scroll((ev.position.x.as_f32() - ox, ev.position.y.as_f32() - oy), dy, cx);
                }))
                .children(vec![svg_el(&edges, hex(EDGE_COLOR))])
                .children(
                    family_svgs
                        .iter()
                        .map(|(f, bytes)| svg_el(bytes, hex(FAMILY_COLORS[*f as usize]))),
                )
                .children(labels)
                .children(legend),
        )
        .child(
            div()
                .px(px(14.))
                .h(px(FOOT_H))
                .text_size(px(11.))
                .text_color(rgb(0xff8a8d96))
                .child("力导向布局 · 节点大小 = 后代条数 · 边 = parent 指针 · 点节点打开会话"),
        )
        .into_any_element()
}

/// 弹窗后面的遮罩：点空白处关（跟分叉面板同一套：scrim 在前、弹窗在后，后者盖前者）。
pub fn scrim(cx: &mut Context<crate::app::Desktop>) -> AnyElement {
    div()
        .id(ElementId::Name("graph-scrim".into()))
        .absolute()
        .inset_0()
        .bg(rgba(0x42000000))
        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.close_graph(cx)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{collect_data, node_radius, FAMILY_COLORS, GraphView, PAD, VIRTUAL_H, VIRTUAL_W, SETTLE_TICKS};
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
        assert_eq!(fam(140355), 1);
        assert_eq!(fam(140410), 1);
        assert_eq!(fam(140544), 1);
        assert_eq!(fam(140466), 1);
        assert_eq!(fam(140477), 1);
        assert!(data.nodes.iter().all(|n| (n.family as usize) < FAMILY_COLORS.len()));
    }
    #[test]
    fn 后代条数_含自己_深层累加() {
        let data = collect_data(&family(), 139651);
        let sub = |id: i64| data.nodes.iter().find(|n| n.id == id).unwrap().subtree;
        assert_eq!(sub(139651), 13, "整棵家族");
        assert_eq!(sub(140544), 1, "叶子只有自己");
        assert_eq!(sub(140102), 9, "bash 家族：102 自己 + 355/388/410/466/477/512/533/544 八条");
        assert_eq!(sub(140410), 4, "410 → 512 → 533 → 544");
    }

    #[test]
    fn 打开后跑稳_节点留在画布里() {
        let data = collect_data(&family(), 139651);
        let mut view = GraphView::default();
        view.open_with(&data);
        assert!(view.is_open());
        for n in &view.nodes {
            assert!(n.x >= PAD && n.x <= VIRTUAL_W - PAD, "x 跑出画布: {}", n.x);
            assert!(n.y >= PAD && n.y <= VIRTUAL_H - PAD, "y 跑出画布: {}", n.y);
            assert!(n.x.is_finite() && n.y.is_finite(), "坐标出现 NaN/inf");
        }
    }

    #[test]
    fn 重开保留位置_新节点按种子摆() {
        let data = collect_data(&family(), 139651);
        let mut view = GraphView::default();
        view.open_with(&data);
        let before: Vec<(f32, f32)> = view.nodes.iter().map(|n| (n.x, n.y)).collect();
        // 同一份数据重开：位置不动（轮询刷新不跳画布）。
        view.open_with(&data);
        let after: Vec<(f32, f32)> = view.nodes.iter().map(|n| (n.x, n.y)).collect();
        assert_eq!(before, after);
    }

    #[test]
    fn 重新布局回到种子() {
        let data = collect_data(&family(), 139651);
        let mut view = GraphView::default();
        view.open_with(&data);
        view.relayout();
        // relayout 重置种子 + 跑 420 tick：位置跟第一次打开跑完的结果一致。
        let mut fresh = GraphView::default();
        fresh.open_with(&data);
        fresh.run(SETTLE_TICKS);
        let a: Vec<(f32, f32)> = view.nodes.iter().map(|n| (n.x, n.y)).collect();
        let b: Vec<(f32, f32)> = fresh.nodes.iter().map(|n| (n.x, n.y)).collect();
        assert_eq!(a, b, "同样的种子 + 同样的 tick 数 = 同样的结果");
    }

    #[test]
    fn 节点半径_随后代条数涨_封顶六() {
        assert_eq!(node_radius(1), 5. + 2.4, "叶子：subtree=1 → 5+1×2.4");
        assert_eq!(node_radius(6), 5. + 6. * 2.4);
        assert_eq!(node_radius(99), node_radius(6), "封顶");
    }

    #[test]
    fn 缩放_朝光标_不跑偏() {
        let mut view = GraphView::default();
        view.on_scroll((400., 300.), -1.); // 放大
        assert!((view.zoom - 1.12).abs() < 1e-6);
        // 光标 (400,300) 缩放后仍对着同一点：local 不变。
        let local = ((400. - view.pan_x) / view.zoom, (300. - view.pan_y) / view.zoom);
        assert!((local.0 - 400.).abs() < 1e-3 && (local.1 - 300.).abs() < 1e-3);
    }

    #[test]
    fn 点击判定_按下没动才算点击() {
        // 单节点家族：松手那 40 tick 只有向心引力，位移远小于命中半径，判定可复现。
        let one = vec![s(1, " solo", None)];
        let data = collect_data(&one, 1);
        let mut view = GraphView::default();
        view.open_with(&data);
        let center = view.nodes.first().map(|n| (n.x, n.y)).unwrap();
        // 按下命中、松手（没拖动）→ 返回它 = 点击。
        assert_eq!(view.on_mouse_down(center, &data), Some(view.nodes[0].id));
        assert_eq!(view.on_mouse_up(center, &data), Some(view.nodes[0].id));
        // 按在空白处 → 不命中。
        assert_eq!(view.on_mouse_down((5., 5.), &data), None);
        assert_eq!(view.on_mouse_up((5., 5.), &data), None);
    }
}
