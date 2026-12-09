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

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use fdg_sim::glam::Vec3;
use fdg_sim::petgraph::graph::NodeIndex;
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

/// 缩放范围（E2）：滚轮与 `− / + / ⤢` 共用。
pub const MIN_ZOOM: f32 = 0.2;
pub const MAX_ZOOM: f32 = 4.0;

/// 一帧的物理步长（`fdg-sim` 的 dt）。
const DT: f32 = 0.035;
/// 打开时跑多少帧让它稳定。
const SETTLE_TICKS: usize = 260;
/// 拖动时每个 move 事件跑多少帧 / 松手后补跑多少帧。
const DRAG_TICKS: usize = 2;
const RELEASE_TICKS: usize = 20;
/// 判定「点击 vs 拖动」的像素距离。
const CLICK_SLOP: f32 = 4.;

/// 小地图（B4）在画布右下角的尺寸，以及它自己的三种颜色。
pub(crate) const MINIMAP_W: f32 = 150.;
pub(crate) const MINIMAP_H: f32 = 104.;
const MINI_EDGE: u32 = 0xff3a3c44;
const MINI_VP: u32 = 0xff8fbfa8;
/// 碰撞力：两个节点圆盘之间至少留多少间距（C2）。
const COLLIDE_GAP: f32 = 14.;
/// 打开时先同步跑几帧给个初形，剩下的交给 16ms 定时器（C5）。
const OPEN_TICKS: usize = 20;
/// 定时器一次推几帧。
const FRAME_TICKS: usize = 3;
/// 收敛阈值：一帧里最大位移小于它就停。
const SETTLE_EPS: f32 = 0.1;
/// 逐帧展开的兜底上限（别无限跑）。
const MAX_SETTLE_FRAMES: usize = 200;
/// 钉住的节点上画的小方点边长。
const PIN_DOT: f32 = 4.;
/// 节点半径基数 / 每层后代码数加多少 / 封顶层数。
const R_MIN: f32 = 5.;
const R_STEP: f32 = 2.4;
const R_CAP: u32 = 6;

/// 正在跑（A1）：呼吸光环。一轮的时长、外扩距离、线宽。
const BUSY_PERIOD: f32 = 1.8;
const BUSY_GAP: f32 = 7.;
const BUSY_W: f32 = 1.3;
/// 当前会话（A5）：内圈家族色 + 外圈白。
const CUR_INNER_GAP: f32 = 1.5;
const CUR_INNER_W: f32 = 1.;
const CUR_GAP: f32 = 4.5;
const CUR_W: f32 = 1.2;
/// 归档（A7）：虚线空心圆。
const ARCH_W: f32 = 1.2;
const ARCH_DASH: f32 = 3.;
const ARCH_COLOR: u32 = 0xff8a8d96;

/// 一个节点要画什么：名字、家族（[`FAMILY_COLORS`] 下标）、后代码数、最后落库时刻，
/// 以及三种状态（A1 busy / A7 归档 / A5 当前会话另存于 `GraphView.current`）。
#[derive(Debug, Clone)]
pub struct NodeInfo {
    pub id: i64,
    pub name: String,
    /// `0` = 主线根，`1..` = 一级分叉家族。
    pub family: u8,
    pub subtree: u32,
    /// 正在跑（`Session.busy` 非空）→ 呼吸光环。
    pub busy: bool,
    /// 归档会话（`Session.archived` 有墓碑）→ 虚线空心圆。
    pub archived: bool,
    /// 最后落库时刻（epoch 毫秒，`Session.updated_at`）：活跃度大小的输入。
    /// `None` = 引擎重启前的老会话，按最小半径画。
    pub updated_at: Option<i64>,
}

/// 画一个节点的全部材料（坐标已是屏幕坐标）。
#[derive(Debug, Clone, Copy)]
pub struct Dot {
    pub x: f32,
    pub y: f32,
    pub r: f32,
    pub color: u32,
    pub hot: bool,
    pub dim: bool,
    pub busy: bool,
    pub current: bool,
    pub archived: bool,
}

/// 一圈描边：半径 = 节点半径 + `gap`。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ring {
    pub gap: f32,
    pub width: f32,
    pub color: u32,
    pub opacity: f32,
    pub dashed: bool,
}

/// 一个节点该描哪些圈（纯函数，单测钉住）。
///
/// 由内到外：归档虚线（贴着节点）→ 当前会话内圈（家族色）→ 当前会话外圈（白）
/// → busy 呼吸光环（最外，家族色提亮）。
pub fn rings(dot: &Dot, breath: f32) -> Vec<Ring> {
    let mut out = Vec::new();
    if dot.archived {
        out.push(Ring {
            gap: 0.,
            width: ARCH_W,
            color: ARCH_COLOR,
            opacity: 0.9,
            dashed: true,
        });
    }
    if dot.current {
        out.push(Ring {
            gap: CUR_INNER_GAP,
            width: CUR_INNER_W,
            color: dot.color,
            opacity: 0.9,
            dashed: false,
        });
        out.push(Ring {
            gap: CUR_GAP,
            width: CUR_W,
            color: 0xffffffff,
            opacity: 0.9,
            dashed: false,
        });
    }
    if dot.busy {
        out.push(Ring {
            gap: BUSY_GAP,
            width: BUSY_W,
            color: lighten(dot.color),
            opacity: breath,
            dashed: false,
        });
    }
    out
}

/// 提亮一档（呼吸光环取家族色提亮）：每通道向 255 走 35%。
pub fn lighten(color: u32) -> u32 {
    let mix = |shift: u32| {
        let c = ((color >> shift) & 0xFF) as f32;
        (c + (255. - c) * 0.35).round() as u32
    };
    (color & 0xFF00_0000) | (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

/// 呼吸相位的推进（纯函数）：一轮 [`BUSY_PERIOD`] 秒，`0..1` 循环。
pub fn advance_phase(phase: f32, dt: f32) -> f32 {
    if !dt.is_finite() || dt <= 0. {
        return phase;
    }
    (phase + dt / BUSY_PERIOD).rem_euclid(1.)
}

/// 呼吸光环这一刻的透明度：`0.25 → 0.85 → 0.25`（余弦，跟 demo 的呼吸一个意思）。
pub fn breath(phase: f32) -> f32 {
    0.55 - 0.30 * (phase * std::f32::consts::TAU).cos()
    /// `Session.updated_at`，epoch 毫秒；`None` = 不知道（老会话 / 引擎没记）。
    pub updated_at: Option<i64>,
}

/// 图数据的不可变快照：`Desktop` 每帧从 `sessions` 拍好注进来。
#[derive(Debug, Clone, Default)]
pub struct GraphData {
    /// 节点（顺序 = 布局种子顺序，稳定可复现）。
    pub nodes: Vec<NodeInfo>,
    /// 边：`(父 id, 子 id)`。
    pub links: Vec<(i64, i64)>,
}

/// 画布前景色：深底一套、浅底一套（F1）。
///
/// 深底是固定色板（跟 Obsidian 同一个决定：不跟主题 palette）；浅底的值照
/// `demo/fork-graph-enhance/preview.html` 的 `.graph.light`。
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// 弹窗标题。
    pub title: u32,
    pub muted: u32,
    /// 普通标签。
    pub label: u32,
    /// hover 标签。
    pub label_hot: u32,
    /// 图例文字。
    pub legend: u32,
    /// 悬停提示条 / 图例底板（带 alpha）。
    pub panel: u32,
    /// 图例 / 底板的边线。
    pub panel_line: u32,
}

impl Palette {
    pub fn for_canvas(dark: bool) -> Self {
        if dark {
            Self {
                title: 0xffe8e8e8,
                muted: 0xff8a8d96,
                label: 0xff9aa0ac,
                label_hot: 0xffffffff,
                legend: 0xff9aa0ac,
                panel: 0x7514151a,
                panel_line: 0xff3a3c44,
            }
        } else {
            // demo `.graph.light`：标题 #1a1a1a、次要 #999、标签 #555、hot #111、
            // 图例 #666、浮层白底。
            Self {
                title: 0xff1a1a1a,
                muted: 0xff999999,
                label: 0xff555555,
                label_hot: 0xff111111,
                legend: 0xff666666,
                panel: 0xf2ffffff,
                panel_line: 0xffe2e2e2,
            }
        }
    }
}

/// 方向键导航的四个方向（B2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

impl Dir {
    /// 单位向量。屏幕 y 向下：`Down` 是 `+y`。
    fn vec(self) -> (f32, f32) {
        match self {
            Dir::Left => (-1., 0.),
            Dir::Right => (1., 0.),
            Dir::Up => (0., -1.),
            Dir::Down => (0., 1.),
        }
    }
}

/// 小地图的坐标映射：世界坐标 × `scale` + `(ox, oy)` = 小地图里的像素。
/// 内容在小地图里居中（两边留白），所以单独记 `ox` / `oy` 而不是只记比例。
#[derive(Debug, Clone, Copy)]
pub struct MinimapRect {
    pub scale: f32,
    pub ox: f32,
    pub oy: f32,
}

impl MinimapRect {
    /// 世界 → 小地图。
    pub fn world_to_mini(&self, p: (f32, f32)) -> (f32, f32) {
        (p.0 * self.scale + self.ox, p.1 * self.scale + self.oy)
    }

    /// 小地图 → 世界（点击反算用）。
    pub fn mini_to_world(&self, p: (f32, f32)) -> (f32, f32) {
        ((p.0 - self.ox) / self.scale, (p.1 - self.oy) / self.scale)
    }
}

/// 节点半径 = `5 + min(后代码数, 6) * 2.4`（Obsidian 按 backlink 定大小）。
pub fn node_radius(subtree: u32) -> f32 {
    R_MIN + subtree.min(R_CAP) as f32 * R_STEP
}

/// 「大小」那档：节点半径按什么算（工具条循环切）。
///
/// 消息数那档**不做**：`/v1/sessions` 不给条数，`last` 只是最后一句摘要；
/// 要真做得先改引擎（#114 / 用户 2026-12-09）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeMode {
    /// 后代码数（默认，`node_radius`）。
    Subtree,
    /// 活跃度：`Session.updated_at`（epoch 毫秒）越新越大。
    Activity,
}

impl SizeMode {
    /// 下一档（工具条循环：后代数 ↔ 活跃度）。
    pub fn next(self) -> Self {
        match self {
            Self::Subtree => Self::Activity,
            Self::Activity => Self::Subtree,
        }
    }

    /// 工具条按钮 / 图例 / 脚注上的文案。
    pub fn label(self) -> &'static str {
        match self {
            Self::Subtree => "后代数",
            Self::Activity => "活跃度",
        }
    }
}

/// 活跃度档的看窗：一个月内线性，超过一个月就算「老」。
const ACTIVITY_SPAN_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// 活跃度半径：越新越大，封在 `[R_MIN, R_MIN + R_CAP * R_STEP]`。
///
/// - `now` = 数据里最新的 `updated_at`（不取墙上时钟：那会让每帧的半径都变一点，
///   而图只在这份数据变的时候重画）。
/// - `updated_at = None`（引擎重启前的老会话）= 不知道，落最小半径，不冒充新的。
pub fn record_radius(updated_at: Option<i64>, now: Option<i64>) -> f32 {
    let (Some(at), Some(now)) = (updated_at, now) else {
        return R_MIN;
    };
    let age = (now - at).max(0) as f32;
    let frac = 1. - (age / ACTIVITY_SPAN_MS as f32).clamp(0., 1.);
    R_MIN + frac * (R_CAP as f32 * R_STEP)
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
    /// 节点大小按什么算（A9 工具条循环）。
    size_mode: SizeMode,
    /// 点节点打开会话时**不关图**（D3 工具条小开关，默认关 = 现在的行为）。
    pub keep_open: bool,
    /// 正在拖的节点 id（`None` = 没拖）。
    drag: Option<i64>,
    /// 按下那一点（判点击 vs 拖动）。
    down: Option<(f32, f32)>,
    /// 平移起点（local 坐标 + 当时 pan）。
    panning: Option<(f32, f32, f32, f32)>,
    /// 下一帧渲染时把布局装进视口（打开 / 重新布局 / 家族长出新节点时置位）。
    /// 装的动作要画布尺寸，而那只在 `render` 里有。
    needs_fit: bool,
    /// 当前打开的会话（A5 双环）。`None` = 没选中。
    current: Option<i64>,
    /// 呼吸光环的相位（`0..1`）与上一帧时刻（推相位用）。
    phase: f32,
    last_tick: Option<Instant>,
    /// 冻结物理（C3）：`run()` 不再推进，拖动仍然直接写坐标。
    frozen: bool,
    /// 右键钉住的节点（C4）：`id → 钉在那儿的坐标`，物理每帧把坐标写回，
    /// 「重新布局」清空。存坐标而不是只存 id：钉住的节点也要能拖（拖动写这份）。
    pinned: HashMap<i64, (f32, f32)>,
    /// 逐帧展开（C5）：打开只给初形，剩下的由 `tick()` 推。
    settling: bool,
    /// 逐帧展开已经跑了多少帧（兜底上限用）。
    settle_frames: usize,
    /// `id → 半径`（碰撞力每帧要用，`GraphData` 只在 open 那一下有）。
    radius: HashMap<i64, f32>,
    /// 刷新保位（C6）：这一轮物理里当锚的旧节点。
    anchor: HashSet<i64>,
    /// 锚定节点的坐标（跑完原样写回）。
    anchor_pos: HashMap<i64, (f32, f32)>,
    /// 上一次喂进来的数据指纹（节点 id 顺序 + 边）：`sync` 靠它判断「要不要重排」。
    signature: (Vec<i64>, Vec<(i64, i64)>),
    /// 最近一次画布区的尺寸（`− / +` 的锚点 = 它的中心）。
    canvas: (f32, f32),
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
            size_mode: SizeMode::Subtree,
            keep_open: false,
            drag: None,
            down: None,
            panning: None,
            needs_fit: false,
            current: None,
            phase: 0.,
            last_tick: None,
            frozen: false,
            pinned: HashMap::new(),
            settling: false,
            settle_frames: 0,
            radius: HashMap::new(),
            anchor: HashSet::new(),
            anchor_pos: HashMap::new(),
            signature: (Vec::new(), Vec::new()),
            canvas: (0., 0.),
        }
    }
}

impl GraphView {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// 打开（或重开）：按数据重建图 → 跑稳 → 拍位置。
    ///
    /// **刷新保位（C6）**：开着时数据刷新（轮询回来新会话）不再整张重建 —— 老节点按
    /// `id` 沿用旧坐标，新节点绕它的父找个空位，消失的直接丢，再跑少量帧把新节点推开。
    /// 这样新会话是「长出来」而不是「整张跳一下」。
    ///
    /// **逐帧展开（C5）**：打开只同步跑 [`OPEN_TICKS`] 帧给个初形，剩下的交给
    /// [`Self::tick`]（由 `graph_layer` 的 16ms 定时器推）。
    pub fn open_with(&mut self, data: &GraphData) {
        let reusable = self.open && !self.pos.is_empty();
        let old_pos = self.pos.clone();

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

        // 半径表：碰撞力每帧要用，而 `GraphData` 只在 open 这一下有。
        self.radius = data
            .nodes
            .iter()
            .map(|n| (n.id, node_radius(n.subtree)))
            .collect();

        // 老节点当锚：坐标写进去、跑完再原样写回（物理只在新节点上生效）。
        self.anchor.clear();
        self.anchor_pos.clear();
        if reusable {
            for info in &data.nodes {
                if let Some(p) = old_pos.get(&info.id) {
                    self.anchor.insert(info.id);
                    self.anchor_pos.insert(info.id, *p);
                }
            }
        }

        self.sim = Simulation::from_graph(
            graph,
            SimulationParameters::from_force(force::handy(45.0, 0.975, true, true)),
        );
        // 种子**自己给**：`fdg-sim` 默认的 `reset_node_placement` 抽随机数，
        // 每次打开长得都不一样、单测也没法复现。圆周摆位跟 demo 一个样。
        self.seed();

        // 刷新（C6）：老节点摆回原位（锚点本来就不该动），新节点绕它的父找空位。
        if reusable {
            self.restore_anchors();
            self.place_new_around_parents(data, &old_pos);
        }

        if !reusable {
            self.pan_x = 0.;
            self.pan_y = 0.;
            self.zoom = 1.;
        }
        if !reusable {
            self.hover = None;
            self.drag = None;
            self.down = None;
            self.panning = None;
            self.phase = 0.;
            self.last_tick = None;
        }
        // 打开时同步跑一小段：太长就是「点开卡一下」（C5）。
        self.run(OPEN_TICKS);
        self.settle_frames = 0;
        // 正在拖的时候不抢：拖动优先（C5）。
        self.settling = !self.frozen && self.drag.is_none();
        self.open = true;
        // 先按初形装一次视口（马上要看得见），收敛后再装一次（`tick` 的最后一帧）：
        // 初形还没摊开，只装一次的话最后图会跑出画布或缩成一团。
        self.needs_fit = !reusable;
        self.signature = (
            data.nodes.iter().map(|n| n.id).collect(),
            data.links.clone(),
        );
    }

    /// 数据刷新（C6）：节点 / 边没变就什么都不做（别每帧重建）；变了才重排，
    /// 老节点保位、新节点长出来。轮询每 3 秒一次，这里是它的入口。
    pub fn sync(&mut self, data: &GraphData) {
        if !self.open {
            return;
        }
        // 只用 id / 边：名字变了不该触发重排。
        let sig = (
            data.nodes.iter().map(|n| n.id).collect::<Vec<_>>(),
            data.links.clone(),
        );
        if sig == self.signature {
            return;
        }
        self.open_with(data);
    }

    /// 把老节点摆回旧坐标（`seed()` 刚把它们抹成圆周，物理也会推它们）。
    fn restore_anchors(&mut self) {
        let anchor_pos = &self.anchor_pos;
        let graph = self.sim.get_graph_mut();
        for ix in graph.node_indices().collect::<Vec<_>>() {
            if let Some((x, y)) = anchor_pos.get(&graph[ix].data) {
                let node = &mut graph[ix];
                node.location.x = *x;
                node.location.y = *y;
                node.old_location.x = *x;
                node.old_location.y = *y;
                node.velocity = Vec3::ZERO;
            }
        }
    }

    /// 新节点摆位（C6）：绕它的父摆一个圆周空位；多个新兄弟就按角度错开。
    fn place_new_around_parents(&mut self, data: &GraphData, old: &HashMap<i64, (f32, f32)>) {
        let mut angle: HashMap<i64, f32> = HashMap::new();
        let Self { sim, radius, .. } = self;
        let graph = sim.get_graph_mut();
        for ix in graph.node_indices().collect::<Vec<_>>() {
            let id = graph[ix].data;
            if old.contains_key(&id) {
                continue;
            }
            // 它的父：从边里找（无向图，父是另一头那个老节点）。
            // 用**旧坐标**：这时候图里的位置还是 `seed()` 的圆周，不是老节点真正的落点。
            let parent = graph
                .neighbors(ix)
                .find_map(|n| old.get(&graph[n].data).copied())
                .or_else(|| {
                    // 没有父（或父也是新的）：拿已有节点的均值当中心。
                    let mut sum = (0f32, 0f32);
                    let mut n = 0;
                    for p in old.values() {
                        sum = (sum.0 + p.0, sum.1 + p.1);
                        n += 1;
                    }
                    (n > 0).then(|| (sum.0 / n as f32, sum.1 / n as f32))
                });
            let parent_at = parent.unwrap_or((0., 0.));
            // 链接的父 id（没链接就用自己的 id）：同一父下的新兄弟按圆周分摊。
            let key = data
                .links
                .iter()
                .find(|(_, c)| *c == id)
                .map(|(p, _)| *p)
                .unwrap_or(id);
            let k = angle.entry(key).or_insert(0.);
            *k += std::f32::consts::TAU / 8.;
            let r = 44. + radius.get(&id).copied().unwrap_or(8.) + 8.;
            let node = &mut graph[ix];
            node.location.x = parent_at.0 + r * k.cos();
            node.location.y = parent_at.1 + r * k.sin();
            node.location.z = 0.;
            node.old_location = node.location;
            node.velocity = Vec3::ZERO;
        }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.settling = false;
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

    /// 当前打开的会话是谁（A5 双环）。由 `open_graph` 从 `Desktop.selected` 灌进来。
    pub fn set_current(&mut self, id: Option<i64>) {
        self.current = id;
    }

    /// 推一帧呼吸相位：返回这一帧的透明度。`reduce_motion` 时给静止值。
    pub fn tick_breath(&mut self, now: Instant, reduce_motion: bool) -> f32 {
        let dt = self.last_tick.map_or(0., |t| (now - t).as_secs_f32());
        self.last_tick = Some(now);
        // 卡了一帧 / 窗口刚回来：别让相位一次跳过去半圈。
        self.phase = advance_phase(self.phase, dt.min(0.1));
        if reduce_motion { 0.55 } else { breath(self.phase) }
    }

    pub fn set_keep_open(&mut self, on: bool) {
        self.keep_open = on;
    }

    /// 切下一档大小（后代数 ↔ 活跃度）。
    pub fn cycle_size(&mut self) {
        self.size_mode = self.size_mode.next();
    }

    /// 这个节点的半径（带大小档，不带 zoom）。
    fn radius(&self, info: &NodeInfo, activity_now: Option<i64>) -> f32 {
        match self.size_mode {
            SizeMode::Subtree => node_radius(info.subtree),
            SizeMode::Activity => record_radius(info.updated_at, activity_now),
        }
    }

    /// 重新布局：把物理拉回初始状态再跑一轮。**清空全部钉子（C4）**。
    pub fn relayout(&mut self) {
        self.pinned.clear();
        self.anchor.clear();
        self.anchor_pos.clear();
        if self.frozen {
            // 冻结时只清钉子，不动坐标 —— 否则一按就跳到圆周种子。
            return;
        }
        self.seed();
        self.needs_fit = true;
        self.run(SETTLE_TICKS);
        self.settling = false;
    }

    // ── 物理开关（C3 / C4 / C5）─────────────────────────────────

    /// 冻结物理（C3）：`run()` 不再推进；拖动、缩放、平移照旧。
    pub fn set_frozen(&mut self, on: bool) {
        self.frozen = on;
        if on {
            self.settling = false;
        } else {
            // 解冻：再展开一轮（上面的力还留着没算完的部分）。
            self.settling = true;
            self.settle_frames = 0;
        }
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    /// 右键钉住 / 解钉（C4）。返回 `(id, 现在是不是钉住的)`；点空白返回 `None`。
    pub fn toggle_pin(&mut self, local: (f32, f32), data: &GraphData) -> Option<(i64, bool)> {
        let id = self.hit_node(local, data)?;
        let now = if self.pinned.remove(&id).is_some() {
            false
        } else {
            let at = self.pos.get(&id).copied().unwrap_or(local);
            self.pinned.insert(id, at);
            true
        };
        Some((id, now))
    }

    pub fn is_pinned(&self, id: i64) -> bool {
        self.pinned.contains_key(&id)
    }

    /// 还在逐帧展开吗（C5）。
    pub fn is_settling(&self) -> bool {
        self.settling
    }

    /// 定时器一次：推 [`FRAME_TICKS`] 帧，返回「还要不要继续」（C5）。
    /// 能量低于阈值、跑到上限、被冻结、被关掉都返回 `false`。
    pub fn tick(&mut self) -> bool {
        if !self.settling || self.frozen || !self.open {
            self.settling = false;
            return false;
        }
        let before = self.pos.clone();
        self.run(FRAME_TICKS);
        self.settle_frames += 1;
        // 能量 = 这一帧里最大的位移。
        let mut max = 0f32;
        for (id, p) in &before {
            if let Some(q) = self.pos.get(id) {
                max = max.max((q.0 - p.0).abs().max((q.1 - p.1).abs()));
            }
        }
        if max < SETTLE_EPS || self.settle_frames >= MAX_SETTLE_FRAMES {
            self.settling = false;
            self.needs_fit = true;
            // 收敛了：锚点的使命结束（它的坐标本来就是终点）。
            self.anchor.clear();
            self.anchor_pos.clear();
        }
        // 收敛那一帧也要把锚点写回：`before` 里老节点本来就在旧坐标，不写回也算
        // 「没动」，但下一帧的力又会把它们推走。
        self.restore_anchors();
        self.settling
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
        let zoom = ((w - 2. * pad) / bw).min((h - 2. * pad) / bh).clamp(MIN_ZOOM, MAX_ZOOM);
        let (cx, cy) = ((min_x + max_x) / 2., (min_y + max_y) / 2.);
        self.zoom = zoom;
        self.pan_x = w / 2. - cx * zoom;
        self.pan_y = h / 2. - cy * zoom;
        self.needs_fit = false;
    }

    /// 跑 `ticks` 帧物理，然后把位置拍进 [`Self::pos`]。
    ///
    /// 一帧 = `fdg-sim` 一步 + 我们自己的两层（它没有现成的）：
    /// **碰撞**（C2：圆盘不重叠）、**钉子 / 锚点**（C4 / C6：坐标写回）。
    fn run(&mut self, ticks: usize) {
        for _ in 0..ticks {
            // 冻结（C3）：不推进物理，但钉子 / 锚点照旧写回、位置照旧拍一份
            // （拖动、刷新还得看得见，锚点也不会被 `seed()` 覆盖掉）。
            if !self.frozen {
                self.sim.update(DT);
                self.collide();
            }
            self.hold();
        }
        self.snapshot();
    }

    fn snapshot(&mut self) {
        // 直接用图的节点权重迭代器：`visit_nodes` 要 `&mut impl Fn`（不能改捕获），
        // 而这里只需要读位置。
        self.pos.clear();
        for n in self.sim.get_graph().node_weights() {
            self.pos.insert(n.data, (n.location.x, n.location.y));
        }
    }

    /// C2 碰撞力：两两推开（每帧 O(n²)，跟「上百条之前同步跑」的边界一致）。
    /// 最小间距 = 两个半径之和（票里说的 +14 留给节点之间的边线和标签）。
    fn collide(&mut self) {
        // 拆开字段借用：`sim` 要可变，`pinned` / `radius` 同时只读。
        let Self {
            sim,
            pinned,
            radius,
            ..
        } = self;
        let graph = sim.get_graph_mut();
        let idxs: Vec<NodeIndex> = graph.node_indices().collect();
        for i in 0..idxs.len() {
            for j in (i + 1)..idxs.len() {
                let (a, b) = (idxs[i], idxs[j]);
                let ra = radius.get(&graph[a].data).copied().unwrap_or(6.);
                let rb = radius.get(&graph[b].data).copied().unwrap_or(6.);
                let min = ra + rb + COLLIDE_GAP;
                let dx = graph[b].location.x - graph[a].location.x;
                let dy = graph[b].location.y - graph[a].location.y;
                let d = (dx * dx + dy * dy).sqrt().max(0.01);
                if d >= min {
                    continue;
                }
                let (ux, uy) = (dx / d, dy / d);
                let (pin_a, pin_b) = (
                    pinned.contains_key(&graph[a].data),
                    pinned.contains_key(&graph[b].data),
                );
                // 两边都自由：各推一半；一边钉住：另一边推全额。
                let (pa, pb) = match (pin_a, pin_b) {
                    (true, true) => (0., 0.),
                    (true, false) => (0., min - d),
                    (false, true) => (min - d, 0.),
                    (false, false) => {
                        let half = (min - d) / 2.;
                        (half, half)
                    }
                };
                graph[a].location.x -= ux * pa;
                graph[a].location.y -= uy * pa;
                graph[b].location.x += ux * pb;
                graph[b].location.y += uy * pb;
            }
        }
    }

    /// 钉住的、当锚的节点，坐标原样写回（速度清零）。
    ///
    /// 钉住的就固定在自己当前的坐标（拖动写过的也算数），不另存一份 —— 两份就
    /// 会在拖动时打架。锚点（刷新保位）才是跑完后回到旧坐标。
    fn hold(&mut self) {
        if self.pinned.is_empty() && self.anchor.is_empty() {
            return;
        }
        let Self {
            sim,
            pinned,
            anchor,
            anchor_pos,
            ..
        } = self;
        let graph = sim.get_graph_mut();
        for ix in graph.node_indices().collect::<Vec<_>>() {
            let id = graph[ix].data;
            let at = pinned
                .get(&id)
                .copied()
                .or_else(|| anchor_pos.get(&id).copied().filter(|_| anchor.contains(&id)));
            if let Some((x, y)) = at {
                let node = &mut graph[ix];
                node.location.x = x;
                node.location.y = y;
                node.old_location.x = x;
                node.old_location.y = y;
                node.velocity = Vec3::ZERO;
            }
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
            // 命中半径跟画出来的圆一致（含大小档），否则「点得中看不见 / 看得见点不中」。
            let r = data
                .nodes
                .iter()
                .find(|n| n.id == *id)
                .map(|n| self.radius(n, self.activity_now(data)))
                .unwrap_or(R_MIN)
                + 4.;
            let dx = local.0 - at.0;
            let dy = local.1 - at.1;
            let d2 = dx * dx + dy * dy;
            if d2 <= r * r && best.is_none_or(|(bd, _)| d2 < bd) {
                best = Some((d2, *id));
            }
        }
        best.map(|(_, id)| id)
    }

    /// 活跃度那档的看窗：数据里最新的 `updated_at`（不取墙上时钟，见 [`record_radius`]）。
    fn activity_now(&self, data: &GraphData) -> Option<i64> {
        data.nodes.iter().filter_map(|n| n.updated_at).max()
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
    /// 用户一动手就接管，不再逐帧展开（C5：用户交互优先）。
    pub fn on_mouse_down(&mut self, local: (f32, f32), data: &GraphData) -> Option<i64> {
        self.settling = false;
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
            // 冻结时只写坐标，不跑物理（C3）。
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
            // 拖的是钉住的节点：钉子跟着走（否则下一帧就被写回原地）。
            if let Some(p) = self.pinned.get_mut(&id) {
                *p = local;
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

    /// hover 的节点（回车要打开它）。
    pub fn hover(&self) -> Option<i64> {
        self.hover
    }

    /// 方向键导航（B2）：挑「该方向半平面内、投影最近」的节点，改 `hover`。
    ///
    /// 打分跟 demo 一致：`perp * 2 - along * 0.1`（横着偏得越少越好，
    /// 顺带偏好远一点的，免得在两个节点之间犹豫）。`along <= 10` 的算「不在前面」。
    /// 当前没有 hover 时从视口中心附近那个节点起步。
    pub fn navigate(&mut self, dir: Dir, data: &GraphData) -> Option<i64> {
        let (dx, dy) = dir.vec();
        let cur = match self.hover.filter(|id| self.pos.contains_key(id)) {
            Some(id) => id,
            None => {
                // 视口中心（世界坐标）最近的那个节点。
                let center = (-self.pan_x / self.zoom, -self.pan_y / self.zoom);
                self.pos
                    .iter()
                    .min_by(|a, b| {
                        let d = |p: &(f32, f32)| (p.0 - center.0).powi(2) + (p.1 - center.1).powi(2);
                        d(a.1).partial_cmp(&d(b.1)).unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .map(|(id, _)| *id)?
            }
        };
        let from = self.pos[&cur];
        let mut best: Option<(f32, i64)> = None;
        for info in &data.nodes {
            if info.id == cur {
                continue;
            }
            let Some(at) = self.pos.get(&info.id) else { continue };
            let (ddx, ddy) = (at.0 - from.0, at.1 - from.1);
            let along = ddx * dx + ddy * dy;
            if along <= 10. {
                continue;
            }
            let perp = (ddx * dy - ddy * dx).abs();
            let score = perp * 2. - along * 0.1;
            if best.is_none_or(|(b, _)| score < b) {
                best = Some((score, info.id));
            }
        }
        if let Some((_, id)) = best {
            self.hover = Some(id);
            Some(id)
        } else {
            None
        }
    }

    /// 小地图的坐标映射：把整张图装进 `w × h` 的框里（比例取小的那个，内容居中）。
    pub fn minimap_rect(&self, w: f32, h: f32) -> MinimapRect {
        let (mut min_x, mut max_x) = (f32::MAX, f32::MIN);
        let (mut min_y, mut max_y) = (f32::MAX, f32::MIN);
        for (x, y) in self.pos.values() {
            min_x = min_x.min(*x);
            max_x = max_x.max(*x);
            min_y = min_y.min(*y);
            max_y = max_y.max(*y);
        }
        if self.pos.is_empty() {
            min_x = 0.;
            max_x = 1.;
            min_y = 0.;
            max_y = 1.;
        }
        let bw = (max_x - min_x).max(1.);
        let bh = (max_y - min_y).max(1.);
        let scale = (w / bw).min(h / bh);
        MinimapRect {
            scale,
            ox: (w - bw * scale) / 2. - min_x * scale,
            oy: (h - bh * scale) / 2. - min_y * scale,
        }
    }

    /// 点小地图：把点中的那个世界坐标挪到视口中心（`pan = center - world * zoom`）。
    pub fn on_minimap_click(
        &mut self,
        at: (f32, f32),
        viewport: (f32, f32),
        w: f32,
        h: f32,
    ) {
        let rect = self.minimap_rect(w, h);
        let world = rect.mini_to_world(at);
        self.pan_x = viewport.0 / 2. - world.0 * self.zoom;
        self.pan_y = viewport.1 / 2. - world.1 * self.zoom;
    }

    /// 滚轮缩放：朝光标放大 / 缩小。用户交互优先（C5）。
    pub fn on_scroll(&mut self, local: (f32, f32), delta_y: f32) {
        self.settling = false;
        let factor = if delta_y < 0. { 1.12 } else { 1. / 1.12 };
        self.zoom_at(local, factor);
    }

    /// `− / +`：以画布中心为锛 ×`factor`（E2）。
    pub fn zoom_by(&mut self, factor: f32, w: f32, h: f32) {
        self.zoom_at((w / 2., h / 2.), factor);
    }

    /// 最近一次画布区的尺寸（`− / + / ⤢` 要用；由 `render` 记下）。
    pub fn canvas_size(&self) -> (f32, f32) {
        self.canvas
    }

    /// 锛点 `local` 不动的缩放：`local` 在缩放前的 local 坐标里与缩放后一致。
    /// 滚轮与 `− / +` 共用这一段（票里说的「复用 `on_scroll` 那段」）。
    fn zoom_at(&mut self, local: (f32, f32), factor: f32) {
        let z = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        // 已经在边上就不要再改 pan：否则一直按同一方向会默默漂移。
        if (z - self.zoom).abs() < f32::EPSILON {
            return;
        }
        // 锚点在 local 坐标里不动：pan 跟着锚点补偿。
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
                busy: s.busy.is_some(),
                archived: s.archived.is_some(),
                updated_at: s.updated_at,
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
    focus: &FocusHandle,
    cx: &mut Context<crate::app::Desktop>,
) -> AnyElement {
    if !state.open {
        return div().into_any_element();
    }
    let (cw, ch) = (
        canvas_area.size.width.as_f32(),
        canvas_area.size.height.as_f32(),
    );
    state.canvas = (cw, ch);
    if state.needs_fit {
        state.fit(cw, ch);
    }
    // F1：画布跟主题。深底是写死的固定色板（连线 / 标签 / 图例都不跟 palette），
    // 浅底才要整套换前景，见 [`Palette`]。
    let dark = crate::theme::cur().dark;
    let pal = Palette::for_canvas(dark);
    let bg = if dark { CANVAS_BG_DARK } else { CANVAS_BG_LIGHT };
    let has_busy = data.nodes.iter().any(|n| n.busy);
    let reduce_motion = cx.reduce_motion();
    let breath = state.tick_breath(Instant::now(), reduce_motion);
    let nb = state.neighborhood(data);
    let hot = state.hover;
    let activity_now = state.activity_now(data);

    // ── 画布：连线 + 圆点（同一次 paint，坐标带 pan/zoom）─────────────────
    // 画的时候把每一帧算好的屏幕坐标扣下来，paint 闭包里只读它 —— 拖动时
    // 物理状态会被改，闭包不该抓着 `&mut` 跑。
    let dots: Vec<Dot> = data
        .nodes
        .iter()
        .filter_map(|info| {
            let at = state.pos.get(&info.id)?;
            let (sx, sy) = state.to_screen(*at);
            let r = state.radius(info, activity_now) * state.zoom;
            let dim = hot.is_some_and(|_| !nb.as_ref().is_some_and(|nb| nb.contains(&info.id)))
                || (state.main_only && hot.is_none() && info.family != 0);
            Some(Dot {
                x: sx,
                y: sy,
                r,
                color: if state.color_on {
                    FAMILY_COLORS[info.family as usize]
                } else {
                    0xff9aa0ac
                },
                hot: info.id == hot.unwrap_or(i64::MIN),
                dim,
                busy: info.busy,
                current: state.current == Some(info.id),
                archived: info.archived,
            })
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
            state.radius(info, activity_now) * state.zoom + 4.,
            if state.color_on {
                FAMILY_COLORS[info.family as usize]
            } else {
                pal.legend
            },
        ))
    });
    // 钉住的节点（C4）：画一个小方点（跟星点不同形状）。
    let pins: Vec<(f32, f32)> = data
        .nodes
        .iter()
        .filter(|info| state.is_pinned(info.id))
        .filter_map(|info| state.pos.get(&info.id).map(|at| state.to_screen(*at)))
        .collect();
    let canva = canvas(
        move |_bounds, window, cx| {
            // 呼吸光环是循环动画，没有 `with_animation` 的终点可停：在跑就每帧
            // 再要一帧（`reduce_motion` 时它是静止的，不再要）。
            if has_busy && !cx.reduce_motion() {
                window.request_animation_frame();
            }
        },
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
            for dot in &dots {
                let alpha = if dot.dim { DIM } else { 0.92 };
                if dot.archived {
                    // A7：归档 = 虚线空心圆（不填色），跟活会话一眼分得开。
                    paint_ring(
                        window,
                        at((dot.x, dot.y)),
                        dot.r,
                        ARCH_COLOR,
                        alpha,
                        ARCH_W,
                        Some(ARCH_DASH),
                    );
                } else {
                    paint_circle(window, at((dot.x, dot.y)), dot.r, dot.color, alpha);
                }
                // A1 呼吸 / A5 双环：描在节点外面，压暗的节点跟着暗。
                for ring in rings(dot, breath) {
                    paint_ring(
                        window,
                        at((dot.x, dot.y)),
                        dot.r + ring.gap,
                        ring.color,
                        ring.opacity * if dot.dim { DIM } else { 1. },
                        ring.width,
                        ring.dashed.then_some(ARCH_DASH),
                    );
                }
            }
            for (px_, py_) in &pins {
                let (x, y) = (px_ - PIN_DOT / 2., py_ - PIN_DOT / 2.);
                let mut pb = PathBuilder::fill();
                pb.move_to(at((x, y)));
                pb.line_to(at((x + PIN_DOT, y)));
                pb.line_to(at((x + PIN_DOT, y + PIN_DOT)));
                pb.line_to(at((x, y + PIN_DOT)));
                pb.close();
                if let Ok(path) = pb.build() {
                    window.paint_path(path, rgb(0xffffffff));
                }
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
        let r = state.radius(info, activity_now) * state.zoom;
        labels.push(
            div()
                .absolute()
                .left(px(sx + r + 5.))
                .top(px(sy - 9. * state.zoom))
                .text_size(px(10.5 * state.zoom))
                .text_color(rgb(if info.id == hot.unwrap_or(i64::MIN) {
                    pal.label_hot
                } else {
                    pal.label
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
                    .text_color(rgb(pal.legend))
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
    // 大小档也进图例：圆点大小是什么意思，得在图旁边说清楚。
    let size_note = match state.size_mode {
        SizeMode::Subtree => "节点大小 = 后代数",
        SizeMode::Activity => "节点大小 = 活跃度（越新越大）",
    };
    legend.push(
        div()
            .mt(px(2.))
            .text_size(px(10.))
            .text_color(rgb(0xff8a8d96))
            .child(size_note)
            .into_any_element(),
    );
    if matches!(state.size_mode, SizeMode::Activity) {
        legend.push(
            div()
                .text_size(px(10.))
                .text_color(rgb(0xff8a8d96))
                .child("没有时间的老会话按最小画")
                .into_any_element(),
        );
    }

    #[derive(Clone, Copy)]
    enum Tool {
        Relayout,
        Freeze,
        All,
        Color,
        Main,
        Size,
        Keep,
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
                    Tool::Freeze => {
                        let on = !this.graph_view.is_frozen();
                        this.graph_view.set_frozen(on);
                        cx.notify();
                    }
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
                    Tool::Size => {
                        this.graph_view.cycle_size();
                        cx.notify();
                    }
                    Tool::Keep => {
                        this.graph_view.set_keep_open(!this.graph_view.keep_open);
                        cx.notify();
                    }
                }
            }))
            .child(label.to_string())
    };

    #[derive(Clone, Copy)]
    enum ZoomAction {
        In,
        Out,
        Fit,
    }
    let zoom_btn = |label: &str, action: ZoomAction, cx: &mut Context<crate::app::Desktop>| {
        div()
            .id(ElementId::Name(format!("graph-zoom-{label}").into()))
            .flex_none()
            .w(px(22.))
            .h(px(20.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.))
            .bg(rgb(0xff23242b))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                cx.stop_propagation();
                match action {
                    ZoomAction::In => this.graph_zoom(1.2, cx),
                    ZoomAction::Out => this.graph_zoom(0.83, cx),
                    ZoomAction::Fit => this.graph_fit(cx),
                }
            }))
            .child(label.to_string())
    };

    let (ox, oy) = (
        canvas_area.origin.x.as_f32(),
        canvas_area.origin.y.as_f32(),
    );
    let (vw, vh) = (
        canvas_area.size.width.as_f32(),
        canvas_area.size.height.as_f32(),
    );

    // ── 小地图（B4）：右下角 150×104，跟主画布同一份 `pos`，只是换了比例 ────────
    let mini = state.minimap_rect(MINIMAP_W, MINIMAP_H);
    let mini_dots: Vec<(f32, f32, u32)> = data
        .nodes
        .iter()
        .filter_map(|info| {
            let at = state.pos.get(&info.id)?;
            let (x, y) = mini.world_to_mini(*at);
            Some((x, y, FAMILY_COLORS[info.family as usize]))
        })
        .collect();
    let mini_edges: Vec<(f32, f32, f32, f32)> = data
        .links
        .iter()
        .filter_map(|(p, c)| {
            let a = mini.world_to_mini(*state.pos.get(p)?);
            let b = mini.world_to_mini(*state.pos.get(c)?);
            Some((a.0, a.1, b.0, b.1))
        })
        .collect();
    // 视口在世界上占的那块（左上角 = 画布 local 的 (0,0) 反算回世界），再映到小地图里。
    let vp = {
        let tl = mini.world_to_mini((-state.pan_x / state.zoom, -state.pan_y / state.zoom));
        let (w, h) = (vw / state.zoom * mini.scale, vh / state.zoom * mini.scale);
        // 夹在小地图框里：图放得很大时视口框比小地图还小，放得很小时又比它大。
        // 四个边都夹，宽高再保单，否则左上角出框时会剩个负宽。
        let x0 = tl.0.clamp(0., MINIMAP_W);
        let y0 = tl.1.clamp(0., MINIMAP_H);
        let x1 = (tl.0 + w).clamp(0., MINIMAP_W);
        let y1 = (tl.1 + h).clamp(0., MINIMAP_H);
        (x0, y0, (x1 - x0).max(1.), (y1 - y0).max(1.))
    };
    let mini_canvas = canvas(
        |_bounds, _, _| {},
        move |bounds, _, window, _| {
            let (mx, my) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
            let at = move |p: (f32, f32)| point(px(mx + p.0), px(my + p.1));
            for (ax, ay, bx, by) in &mini_edges {
                let mut pb = PathBuilder::stroke(px(1.));
                pb.move_to(at((*ax, *ay)));
                pb.line_to(at((*bx, *by)));
                if let Ok(path) = pb.build() {
                    window.paint_path(path, rgb(MINI_EDGE));
                }
            }
            for (x, y, c) in &mini_dots {
                paint_circle(window, at((*x, *y)), 1.8, *c, 0.9);
            }
            // 视口矩形：描边（实色，`paint_path` 不收半透明以外的花样）。
            let (vx, vy, vw_, vh_) = vp;
            let mut pb = PathBuilder::stroke(px(1.));
            pb.move_to(at((vx, vy)));
            pb.line_to(at((vx + vw_, vy)));
            pb.line_to(at((vx + vw_, vy + vh_)));
            pb.line_to(at((vx, vy + vh_)));
            pb.close();
            if let Ok(path) = pb.build() {
                window.paint_path(path, rgb(MINI_VP));
            }
        },
    )
    .size_full();
    let (mini_x, mini_y) = (
        ox + vw - 12. - MINIMAP_W,
        oy + vh - 10. - MINIMAP_H,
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
        // 键盘导航（B2）的落点：弹窗根拿焦点，方向键 / ↵ / Esc 在图开着时生效。
        // 输入框聚焦时 `graph_key` 自己不接管（不抢键）。
        .track_focus(focus)
        .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
            if this.graph_key(&ev.keystroke, window, cx) {
                cx.stop_propagation();
            }
        }))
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
                .text_color(rgb(pal.title))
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
                        .text_color(rgb(pal.muted))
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
                .child(tool("冻结物理", state.frozen, Tool::Freeze, cx))
                .child(tool("显示全部标签", state.show_all, Tool::All, cx))
                .child(tool("按家族着色", state.color_on, Tool::Color, cx))
                .child(tool("只看主线", state.main_only, Tool::Main, cx))
                .child(tool(
                    &format!("大小：{}", state.size_mode.label()),
                    matches!(state.size_mode, SizeMode::Activity),
                    Tool::Size,
                    cx,
                ))
                .child(tool("保持打开", state.keep_open, Tool::Keep, cx))
                .child(div().flex_1())
                // E2 缩放控件：− 百分比 + ⤢（夹在 MIN_ZOOM / MAX_ZOOM，单测
                // `zoom_buttons_anchor_and_clamp`）。
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .text_size(px(11.))
                        .text_color(rgb(0xffc9ccd4))
                        .child(zoom_btn("−", ZoomAction::Out, cx))
                        .child(
                            div()
                                .flex_none()
                                .w(px(42.))
                                .text_align(gpui::TextAlign::Center)
                                .child(format!("{}%", (state.zoom * 100.).round() as i32)),
                        )
                        .child(zoom_btn("+", ZoomAction::In, cx))
                        .child(zoom_btn("⤢", ZoomAction::Fit, cx)),
                ),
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
                // 右键 = 钉住 / 解钉（C4）。坐标取 right 的 **down** 事件（Linux 上
                // 右键菜单跟 down 走，up 不一定来）。
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.graph_right_click(
                            (
                                (ev.position.x.as_f32() - ox) / this.graph_view.zoom,
                                (ev.position.y.as_f32() - oy) / this.graph_view.zoom,
                            ),
                            cx,
                        );
                    }),
                )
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
                    // 小地图：画全部节点 + 连线 + 当前视口框；点它 = 把那个世界坐标
                    // 挪到视口中心。绝对是相对画布容器的右下角。
                    div()
                        .id(ElementId::Name("graph-minimap".into()))
                        .absolute()
                        .left(px(mini_x - ox))
                        .top(px(mini_y - oy))
                        .w(px(MINIMAP_W))
                        .h(px(MINIMAP_H))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(rgb(MINI_EDGE))
                        .bg(rgba(0xc814151a))
                        .overflow_hidden()
                        .cursor_crosshair()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                // 先停：画布容器自己的 on_mouse_down 会把这一下当平移 / 拖节点。
                                cx.stop_propagation();
                                this.graph_minimap_click(
                                    (ev.position.x.as_f32() - mini_x, ev.position.y.as_f32() - mini_y),
                                    (vw, vh),
                                    cx,
                                );
                            }),
                        )
                        .child(mini_canvas),
                )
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
                        .border_color(rgb(pal.panel_line))
                        .bg(rgba(pal.panel))
                        .children(legend),
                ),
        )
        .child(
            div()
                .px(px(14.))
                .h(px(FOOT_H))
                .text_size(px(11.))
                .text_color(rgb(pal.muted))
                .child(format!(
                    "力导向布局 · 节点大小 = {} · 边 = parent 指针 · 点节点打开会话{} · 方向键导航 · ↵ 打开 · 点小地图跳转",
                    state.size_mode.label(),
                    if state.keep_open { "（保持打开）" } else { "" }
                )),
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

/// 描一圈（A1 光环 / A5 双环 / A7 虚线）：跟 [`paint_circle`] 同一套 48 段折线，
/// 只是走 stroke、可选虚线。
fn paint_ring(
    window: &mut Window,
    center: gpui::Point<gpui::Pixels>,
    radius: f32,
    color: u32,
    opacity: f32,
    width: f32,
    dash: Option<f32>,
) {
    let steps = 48;
    let mut pb = PathBuilder::stroke(px(width));
    if let Some(d) = dash {
        pb = pb.dash_array(&[px(d), px(d)]);
    }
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
    use std::collections::HashMap;

    use super::{
        advance_phase, breath, collect_data, lighten, node_radius, record_radius, rings, Dir, Dot,
        GraphData, GraphView, NodeInfo, Ring, SizeMode, FAMILY_COLORS, MAX_ZOOM, MINIMAP_H,
        MINIMAP_W, MIN_ZOOM, SETTLE_TICKS,
    };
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

    /// 缩放控件：`+` / `−` 以画布中心为锚，中心下的点不跑；范围夹在 MIN/MAX。
    #[test]
    fn zoom_buttons_anchor_and_clamp() {
        let mut view = GraphView::default();
        view.open_with(&collect_data(&family(), 139651));
        let (w, h) = (800., 520.);
        let center = (w / 2., h / 2.);
        let under = |v: &GraphView| ((center.0 - v.pan_x) / v.zoom, (center.1 - v.pan_y) / v.zoom);
        let before = under(&view);
        let z0 = view.zoom;
        view.zoom_by(1.2, w, h);
        assert!((view.zoom - z0 * 1.2).abs() < 1e-5, "`+` = ×1.2");
        let after = under(&view);
        assert!((before.0 - after.0).abs() < 1e-2 && (before.1 - after.1).abs() < 1e-2,
            "中心下的点跑了：{before:?} → {after:?}");
        // 一路按到顶 / 到底：夹在 MAX_ZOOM / MIN_ZOOM。
        for _ in 0..40 {
            view.zoom_by(1.2, w, h);
        }
        assert!((view.zoom - MAX_ZOOM).abs() < 1e-6, "+ 封顶 {}", view.zoom);
        for _ in 0..80 {
            view.zoom_by(0.83, w, h);
        }
        assert!((view.zoom - MIN_ZOOM).abs() < 1e-6, "− 封底 {}", view.zoom);
    }

    /// 滚轮也吃同一对夹范围（以前没有上限）。
    #[test]
    fn scroll_zoom_clamps_to_range() {
        let mut view = GraphView::default();
        view.open_with(&collect_data(&family(), 139651));
        for _ in 0..60 {
            view.on_scroll((400., 300.), -1.);
        }
        assert!(view.zoom <= MAX_ZOOM + 1e-6, "滚轮超过上限：{}", view.zoom);
        for _ in 0..200 {
            view.on_scroll((400., 300.), 1.);
        }
        assert!(view.zoom >= MIN_ZOOM - 1e-6, "滚轮低于下限：{}", view.zoom);
    }

    /// 「保持打开」：默认关；开了之后点节点不关图。
    #[test]
    fn keep_open_flag() {
        let mut view = GraphView::default();
        view.open_with(&collect_data(&family(), 139651));
        assert!(!view.keep_open, "默认不保持（= 现在的行为）");
        view.set_keep_open(true);
        assert!(view.keep_open);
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
    /// （先跑满一轮：`open_with` 现在只给初形，剩下交给 `tick()`。）
    #[test]
    fn relayout_is_deterministic() {
        let data = collect_data(&family(), 139651);
        let mut a = GraphView::default();
        a.open_with(&data);
        while a.tick() {}
        let mut b = GraphView::default();
        b.open_with(&data);
        while b.tick() {}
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
    }

    /// 大一点的家族（53 个）：根 + 4 条一级分叉，每条再挂 12 个。
    /// 碰撞力在小图上看不出差别（13 节点本来就不怎么重叠），验收要几十个节点。
    fn big_family() -> Vec<Session> {
        let mut out = vec![s(1, "root", None)];
        let mut id = 100;
        for f in 0..4 {
            let head = id;
            id += 1;
            out.push(s(head, &format!("root · 分叉{f}"), Some(1)));
            for k in 0..12 {
                out.push(s(id, &format!("子 {f}-{k}"), Some(head)));
                id += 1;
            }
        }
        out
    }

    /// C2 碰撞力：几十个节点跑稳之后，任意两个圆盘都不重叠。
    #[test]
    fn no_overlap_after_settle() {
        let data = collect_data(&big_family(), 1);
        assert!(data.nodes.len() >= 50, "大图才有意义：{}", data.nodes.len());
        let mut view = GraphView::default();
        view.open_with(&data);
        while view.tick() {}
        let sub = |id: i64| data.nodes.iter().find(|n| n.id == id).unwrap().subtree;
        let ids: Vec<i64> = view.pos.keys().copied().collect();
        for i in 0..ids.len() {
            for j in (i + 1)..ids.len() {
                let a = view.pos[&ids[i]];
                let b = view.pos[&ids[j]];
                let d = ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt();
                let min = node_radius(sub(ids[i])) + node_radius(sub(ids[j]));
                assert!(
                    d >= min - 1.0,
                    "{} 与 {} 重叠：{d:.1} < {min:.1}",
                    ids[i],
                    ids[j]
                );
            }
        }
    }

    /// C3 冻结：`run()` 不再改坐标，拖动松手补跑的那几帧也不动别人。
    #[test]
    fn frozen_keeps_positions() {
        let data = collect_data(&family(), 139651);
        let mut view = GraphView::default();
        view.open_with(&data);
        while view.tick() {}
        // 冻结前的实际坐标（不靠 fit / 视口）。
        let settled: HashMap<i64, (f32, f32)> = view.pos.clone();
        view.set_frozen(true);
        assert!(view.is_frozen());
        assert!(!view.tick(), "冻结时 tick 不跑");
        let other = *settled.keys().next().unwrap();
        let o = settled[&other];
        view.on_mouse_down(o, &data);
        view.on_mouse_move((o.0 + 40., o.1 + 40.), &data);
        view.on_mouse_up((o.0 + 40., o.1 + 40.), &data);
        for (k, p) in &settled {
            if *k == other {
                continue; // 被拖的那个由拖动直接写坐标（冻结只关物理）
            }
            let q = view.pos[k];
            assert!(
                (q.0 - p.0).abs() < 0.01 && (q.1 - p.1).abs() < 0.01,
                "{k} 冻结后动了：{p:?} → {q:?}"
            );
        }
    }

    /// C4 钉住：钉住的节点不再动；重新布局清空全部钉子。
    #[test]
    fn pinned_node_stays_and_relayout_clears() {
        let data = collect_data(&family(), 139651);
        let mut view = GraphView::default();
        view.open_with(&data);
        while view.tick() {}
        let (id, at) = view.pos.iter().map(|(k, v)| (*k, *v)).next().unwrap();
        assert_eq!(view.toggle_pin(at, &data), Some((id, true)));
        assert!(view.is_pinned(id));
        let pinned_at = view.pos[&id];
        // 拖另一个节点并松手（松手会补跑物理）。
        let other = *view.pos.keys().find(|k| **k != id).unwrap();
        let o = view.pos[&other];
        view.on_mouse_down(o, &data);
        view.on_mouse_move((o.0 + 50., o.1 + 50.), &data);
        view.on_mouse_up((o.0 + 50., o.1 + 50.), &data);
        let now = view.pos[&id];
        assert!(
            (now.0 - pinned_at.0).abs() < 0.01 && (now.1 - pinned_at.1).abs() < 0.01,
            "钉住的节点不该动：{pinned_at:?} → {now:?}"
        );
        view.relayout();
        assert!(!view.is_pinned(id), "重新布局清空全部钉子");
    }

    /// C5 逐帧展开：打开只给初形，`tick()` 推到收敛就停；不会无限跑。
    #[test]
    fn tick_settles_then_stops() {
        let data = collect_data(&family(), 139651);
        let mut view = GraphView::default();
        view.open_with(&data);
        assert!(view.is_settling(), "打开先给初形，剩下的交给定时器");
        let mut n = 0;
        while view.tick() {
            n += 1;
            assert!(n < 300, "逐帧展开不该无限跑");
        }
        assert!(!view.is_settling());
        assert!(view
            .pos
            .values()
            .all(|p| p.0.is_finite() && p.1.is_finite()));
    }

    /// C5 用户交互优先：一交互就立刻接管，不再逐帧展开。
    #[test]
    fn interaction_interrupts_settling() {
        let data = collect_data(&family(), 139651);
        let mut view = GraphView::default();
        view.open_with(&data);
        assert!(view.is_settling());
        view.on_scroll((400., 300.), -1.);
        assert!(!view.is_settling(), "用户交互优先，立刻接管");
    }

    /// C6 刷新保位：轮询回来多一个会话，老节点不跳（位移 < 1px）。
    #[test]
    fn refresh_keeps_old_positions() {
        let data = collect_data(&family(), 139651);
        let mut view = GraphView::default();
        view.open_with(&data);
        while view.tick() {}
        let before = view.pos.clone();
        let mut grown = family();
        grown.push(s(140600, "新会话", Some(140512)));
        let data2 = collect_data(&grown, 139651);
        view.open_with(&data2);
        for (id, p) in &before {
            let q = view.pos.get(id).expect("老节点还在");
            assert!(
                (q.0 - p.0).abs() < 1.0 && (q.1 - p.1).abs() < 1.0,
                "{id} 刷新后跳了：{p:?} → {q:?}"
            );
        }
        assert!(view.pos.contains_key(&140600), "新节点长出来了");
    }

    /// 节点半径随后代码数涨、封顶六层。
    #[test]
    fn radius_by_subtree() {
        assert_eq!(node_radius(1), 5. + 2.4, "叶子：1 个后代 × 2.4");
        assert_eq!(node_radius(6), 5. + 6. * 2.4);
        assert_eq!(node_radius(99), node_radius(6), "封顶");
    }

    fn dot() -> Dot {
        Dot {
            x: 0.,
            y: 0.,
            r: 10.,
            color: 0xff4c78a8,
            hot: false,
            dim: false,
            busy: false,
            current: false,
            archived: false,
        }
    }

    /// 三种状态各自拍对：`busy` 看 `Session.busy` 有没有值（`"queued"` 也算跑），
    /// `archived` 看墓碑有没有。
    #[test]
    fn collect_data_captures_busy_and_archived() {
        let mut sessions = family();
        if let Some(s) = sessions.iter_mut().find(|s| s.id == 140355) {
            s.busy = Some(serde_json::json!("running"));
        }
        if let Some(s) = sessions.iter_mut().find(|s| s.id == 140388) {
            s.busy = Some(serde_json::json!("queued"));
        }
        if let Some(s) = sessions.iter_mut().find(|s| s.id == 140410) {
            s.archived = Some(nous_engine::types::ArchiveTombstone::default());
        }
        let data = collect_data(&sessions, 139651);
        let n = |id: i64| data.nodes.iter().find(|n| n.id == id).unwrap();
        assert!(n(140355).busy, "running 算在跑");
        assert!(n(140388).busy, "queued 也是在跑（busy 不是布尔）");
        assert!(!n(139651).busy, "busy = null 就是没跑");
        assert!(n(140410).archived, "有墓碑 = 归档");
        assert!(!n(140355).archived, "没墓碑不是归档");
        assert_eq!(
            data.nodes.iter().filter(|n| n.busy).count(),
            2,
            "别把整棵子树带成 busy"
        );
        assert_eq!(data.nodes.iter().filter(|n| n.archived).count(), 1);
    }

    /// A5 双环：当前会话必描两圈，内圈家族色、外圈白；别的节点不描。
    #[test]
    fn current_session_gets_double_ring() {
        let mut d = dot();
        d.current = true;
        let rs = rings(&d, 0.5);
        assert_eq!(rs.len(), 2, "双环 = 两圈");
        assert_eq!(rs[0].color, d.color, "内圈家族色");
        assert_eq!(rs[1].color, 0xffffffff, "外圈白");
        assert!(rs[0].gap < rs[1].gap, "内圈比外圈贴得近");
        assert!(rs.iter().all(|r| !r.dashed));
        assert!(rings(&dot(), 0.5).is_empty(), "普通节点不描圈");
    }

    /// A1 呼吸：busy 一圈，透明度跟着相位走（余弦，0 与 1 同一个值、半圈最亮）。
    #[test]
    fn busy_ring_breathes() {
        let mut d = dot();
        d.busy = true;
        let one = rings(&d, 0.7);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].opacity, 0.7, "透明度就是这一帧的呼吸值");
        assert_eq!(one[0].color, lighten(d.color), "光环取家族色提亮");
        assert_eq!(breath(0.), breath(1.), "一轮首尾相接");
        assert!(breath(0.5) > breath(0.), "半圈最亮");
        assert!((0.2..=0.9).contains(&breath(0.25)));
        assert_eq!(advance_phase(0.9, 0.1), 0.9 + 0.1 / 1.8, "按周期推进");
        assert!(advance_phase(0.9, 1.8) < 1., "过一轮就回卷");
        assert_eq!(advance_phase(0.3, f32::NAN), 0.3, "坏 dt 不动相位");
    }

    /// A7 归档：虚线、不填色的那圈贴着节点；跟 busy 叠着时两圈都在。
    #[test]
    fn archived_ring_is_dashed_and_stacks_with_busy() {
        let mut d = dot();
        d.archived = true;
        d.busy = true;
        let rs = rings(&d, 0.4);
        assert_eq!(rs.len(), 2);
        assert_eq!(
            rs[0],
            Ring {
                gap: 0.,
                width: 1.2,
                color: 0xff8a8d96,
                opacity: 0.9,
                dashed: true,
            },
            "归档虚线贴着节点"
        );
        assert!(!rs[1].dashed && rs[1].opacity == 0.4, "busy 在外、不虚线");
    }

    /// `set_current` 决定谁画双环（`open_graph` 灌 `Desktop.selected`）。
    #[test]
    fn set_current_marks_the_open_session() {
        let data = collect_data(&family(), 139651);
        let mut view = GraphView::default();
        view.open_with(&data);
        view.set_current(Some(140410));
        let at = view.pos[&140410];
        let d = Dot {
            x: at.0,
            y: at.1,
            r: node_radius(4),
            color: FAMILY_COLORS[0],
            hot: false,
            dim: false,
            busy: false,
            current: view.current == Some(140410),
            archived: false,
        };
        assert_eq!(rings(&d, 0.).len(), 2);
        view.set_current(None);
        assert!(view.current.is_none());
    }

    // ── B2 方向键导航 ────────────────────────────────────────────────────

    /// 手摆一个十字（世界坐标，zoom=1 / pan=0）：中心 1，右 2、左 3、下 4、上 5。
    fn cross() -> (GraphView, GraphData) {
        let data = GraphData {
            nodes: (1..=5)
                .map(|id| NodeInfo {
                    id,
                    name: format!("n{id}"),
                    family: 0,
                    subtree: 1,
                    busy: false,
                    archived: false,
                    updated_at: None,
                })
                .collect(),
            links: vec![],
        };
        let mut view = GraphView::default();
        view.open = true;
        view.pos = HashMap::from([
            (1, (0., 0.)),
            (2, (100., 0.)),
            (3, (-100., 0.)),
            (4, (0., 100.)),
            (5, (0., -100.)),
        ]);
        (view, data)
    }

    /// 四个方向各跳对一次：从中心出发，右 → 2、左 → 3、下 → 4、上 → 5。
    #[test]
    fn navigate_four_directions() {
        let (mut view, data) = cross();
        view.hover = Some(1);
        assert_eq!(view.navigate(Dir::Right, &data), Some(2));
        assert_eq!(view.hover, Some(2), "导航要改 hover");
        view.hover = Some(1);
        assert_eq!(view.navigate(Dir::Left, &data), Some(3));
        view.hover = Some(1);
        assert_eq!(view.navigate(Dir::Down, &data), Some(4));
        view.hover = Some(1);
        assert_eq!(view.navigate(Dir::Up, &data), Some(5));
    }

    /// 到边界不动：最右边再按右，没有更右的了 → 原样（hover 不变）。
    #[test]
    fn navigate_stops_at_edge() {
        let (mut view, data) = cross();
        view.hover = Some(2);
        assert_eq!(view.navigate(Dir::Right, &data), None);
        assert_eq!(view.hover, Some(2), "没得跳就留在原地");
        // 没 hover 时第一步：从最近的那个（这里取第一个）开始，不 panic。
        view.hover = None;
        assert!(view.navigate(Dir::Right, &data).is_some());
    }

    // ── B4 小地图 ────────────────────────────────────────────────────────

    /// 视口 800×600，世界摊在 0..=400 × 0..=200：映射比例取较小的那个（留白居中）。
    #[test]
    fn minimap_rect_scale_and_center() {
        let mut view = GraphView::default();
        view.pos = HashMap::from([(1, (0., 0.)), (2, (400., 200.))]);
        let r = view.minimap_rect(MINIMAP_W, MINIMAP_H);
        assert!(r.scale > 0.);
        // 内容居中：世界外框的中心映射到小地图中心附近。
        let (cx, cy) = r.world_to_mini((200., 100.));
        assert!((cx - MINIMAP_W / 2.).abs() < 1.0, "水平居中：{cx}");
        assert!((cy - MINIMAP_H / 2.).abs() < 1.0, "垂直居中：{cy}");
    }

    /// 点小地图里的一点 → 那个世界坐标挪到视口中心：`pan = center - world*zoom`。
    #[test]
    fn minimap_click_centers_that_point() {
        let mut view = GraphView::default();
        view.pos = HashMap::from([(1, (0., 0.)), (2, (400., 200.))]);
        view.zoom = 1.5;
        let viewport = (800., 600.);
        let r = view.minimap_rect(MINIMAP_W, MINIMAP_H);
        let world = (200., 100.);
        let click = r.world_to_mini(world);
        view.on_minimap_click(click, viewport, MINIMAP_W, MINIMAP_H);
        // 点现在该在视口正中。
        let (sx, sy) = view.to_screen(world);
        assert!((sx - viewport.0 / 2.).abs() < 1.0, "水平居中：{sx}");
        assert!((sy - viewport.1 / 2.).abs() < 1.0, "垂直居中：{sy}");
    }

    /// 活跃度那档：`updated_at = None` 落最小半径（「不知道」不是「很久以前」，
    /// 但也不能冒充新的）；越新越大、封顶；单位是毫秒（拿秒喂进去会顶到上限）。
    #[test]
    fn radius_by_activity() {
        const T: i64 = 1_700_000_000_000;
        let now = Some(T);
        assert_eq!(record_radius(None, now), record_radius(Some(T - 365 * 86_400_000), now), "没有时间 = 最旧");
        assert_eq!(record_radius(None, now), 5., "落最小半径");
        assert_eq!(record_radius(Some(T), now), 5. + 6. * 2.4, "刚刚动过的封顶");
        let day = 86_400_000;
        let r = |ago: i64| record_radius(Some(T - ago), now);
        assert!(r(0) >= r(day));
        assert!(r(day) > r(7 * day));
        assert!(r(7 * day) > r(30 * day));
        assert!(r(30 * day) >= 5., "封底");
        // 毫秒不是秒：130 秒前（拿秒当毫秒的话看着像 1970 年）必须还是大的。
        assert!(record_radius(Some(T - 130_000), now) > 5. + 3. * 2.4);
    }

    /// 两档都单调、封顶：后代数越多越大（不减），越老越小（不增）。
    #[test]
    fn radius_modes_are_monotonic_and_capped() {
        let now = Some(1_700_000_000_000);
        let (mut prev_sub, mut prev_act) = (0f32, f32::MAX);
        for i in 0..12u32 {
            let sub = node_radius(i);
            let act = record_radius(Some(now.unwrap() - i as i64 * 86_400_000 * 3), now);
            assert!(sub >= prev_sub, "第 {i} 档后代码数变小了：{prev_sub} → {sub}");
            assert!(act <= prev_act, "第 {i} 档越老反而越大：{prev_act} → {act}");
            assert!(act >= 5., "第 {i} 档低于最小半径：{act}");
            prev_sub = sub;
            prev_act = act;
        }
        assert_eq!(prev_sub, 5. + 6. * 2.4, "后代数封顶");
        assert_eq!(prev_act, 5., "33 天前 = 最小");
    }

    /// 大小档循环：后代数 → 活跃度 → 后代数（消息数那档不做，见票）。
    #[test]
    fn size_mode_cycles() {
        assert_eq!(SizeMode::Subtree.next(), SizeMode::Activity);
        assert_eq!(SizeMode::Activity.next(), SizeMode::Subtree);
        assert_eq!(SizeMode::Subtree.label(), "后代数");
        assert_eq!(SizeMode::Activity.label(), "活跃度");
    }
}
