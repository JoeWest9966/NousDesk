# 路线图（Graph View）—— 架构与延展手册

> 这一份是**给会接着改这个页面的人**看的：路线图每一层用了什么、为什么、怎么加功能
> 才不破现在的骨架。2026-12-07 定稿（用户拍板「这个方向做」，之后合并进 `main`）。
>
> 一句话：**壳是我们写的，布局引擎是 `fdg-sim`，画布是 GPUI 的 `canvas`，别自己造轮子。**

---

## 0. 先看这条规矩

三条硬边界，加功能前先过一遍：

1. **不许换画法**：这个页面的一切图形都走 **GPUI `canvas` + `paint_path`**。
   不许再塞 SVG（`svg()` / `paint_svg`）—— 那是**单色 alpha 蒙版**，整张图只能染一个色，
   也不能带变换；就是它把首版逼成「连线画 SVG、标签画 div，各走各的坐标」，于是
   「滚轮只挪文字」。
2. **不许换布局引擎的对外形状**：物理只从 `crates/nousdesk/src/graph_view.rs` 的
   `GraphView` 出。上头只有 `open_with / hit_node / on_mouse_* / on_scroll / relayout /
   fit` 这几个面。换算法（`fdg-sim` → `layout-rs`）是**换实现**，不是换面。
3. **不许绕开 `gpui-kit`**：只吃它的重导出（`use gpui_kit::*`）。要什么积木
   （`canvas` / `PathBuilder` / `point` / `px` / `rgb` / `hsla`）先在 gpui-kit /
   gpui-component 里找，找不到再说 —— 中间有几回自己造，全都返工了。

---

## 1. 分了几层

```
┌─ app.rs  Desktop::graph_layer()             ← 弹窗几何（窗口 → 像素矩形）
│    · popup  = 90% 宽（上限 880）× 88% 高，居中 / 顶部 3%
│    · canvas = popup 内，扣掉头部 44 + 工具条 36 + 脚注 30
│    · 外层必须 .absolute().inset_0()（满窗定位容器）★
│
├─ graph_view.rs  状态 + 事件 + 画        ← 本文件的正文
│    ├─ GraphView          （open/pan/zoom/hover/drag/…）
│    ├─ collect_data()    （引擎会话树 → GraphData）
│    ├─ render()          （弹窗本体 + canvas 闭包）
│    ├─ paint_circle()    （48 段折线逼近圆）
│    └─ scrim()           （遮罩）
│
├─ fdg-sim 0.9            ← 物理（力导向）
│    · force::handy(45, 0.975, gravity, centering)
│    · Simulation::update(dt) 逐帧推进
│
└─ petgraph（随 fdg-sim 进来） ← 图结构（节点 / 边 / 走查）
```

**为什么这么分**：跟 Obsidian 生态里最完整的第三方图视图插件 **Juggl** 一个分层 ——
Juggl = `cytoscape`（数据+画+交互）+ `cytoscape-cola` / `-d3-force` / `-cose-bilkent` /
`-dagre` / `-avsdf`（**可换的布局引擎**）+ `svelte`（壳）。它从没自己写过力导向。
我们对应的是：`petgraph`（结构）+ `fdg-sim`（布局）+ GPUI `canvas`（画）+
`graph_view.rs`（壳：配色、交互、图例、命中）。

---

## 2. 物理引擎：为什么是 `fdg-sim` 而不是 `forceatlas2`

| 候选 | 结论 |
|---|---|
| `forceatlas2` 0.8 / 0.7 / 0.6 / 0.4 / 0.3 | ❌ **全版本 nightly-only**（源码首行 `#![feature(trait_alias)]`，`edition 2024` 也一样）。本项目钉 **stable**，装不上 |
| `fdg-sim` 0.9 | ✅ 采用。`d3-force-3d` 的 Rust 移植：**Handy** / **Fruchterman-Reingold** 两套力、`dt` 驱动、自带走查与命中查询；顺带重导出 `petgraph` 当图结构 |
| `layout-rs` | ⏸ 留作第二条布局后端（`dot` / `sfdp` / `neato` 的移植，确定性分层）。见 §6 反悔点 |

落地参数（`graph_view.rs` 常量）：

```rust
DT            = 0.035    // 一帧步长
SETTLE_TICKS  = 260      // 重新布局时一次跑满
OPEN_TICKS    = 20       // 打开时同步跑几帧（初形），剩下的交给定时器
FRAME_TICKS   = 3        // 定时器一拍推几帧
SETTLE_EPS    = 0.1      // 一拍最大位移小于它就收敛
MAX_SETTLE_FRAMES = 200  // 兜底上限
DRAG_TICKS    = 2        // 拖动时每个 move 事件补几帧
RELEASE_TICKS = 20       // 松手后补几帧
COLLIDE_GAP   = 14.      // 碰撞力在半径之外再留的间距
```

**`fdg-sim` 只给「斥力 + 弹簧 + 引力」，碰撞 / 冻结 / 钉住 / 保位是我们自己在
`run()` 的一帧里补的**（顺序：`sim.update` → `collide` → `hold`）。它没有 collide force：

- **C2 碰撞**：每帧两两推开，最小距离 = 两个半径 + `COLLIDE_GAP`。O(n²)，跟「上百条之前
  同步跑」的边界一致。半径表 `radius` 在 `open_with` 时从 `GraphData` 拍下来
  （碰撞在 `run` 里跑，那里没有 `GraphData`）。
- **C3 冻结**：`frozen` 为真时 `run()` 不推进物理，但仍然拍位置、仍然写回钉子 / 锚点
  （否则拖动看不见、锚点被 `seed()` 抹掉）。拖动节点照旧直接写坐标。
- **C4 钉住**：右键节点 = 钉 / 解钉，`pinned: id → 坐标`（存坐标而不是只存 id：钉住的
  节点也要能拖，拖的时候更新这份）。视觉是小方点。**「重新布局」清空全部钉子。**
  右键坐标取 `MouseButton::Right` 的 **down** 事件（Linux 上右键菜单跟 down 走）。
- **C5 逐帧展开**：打开只同步跑 `OPEN_TICKS` 帧，`settling` 置位；`graph_layer` 开一条
  常驻的 16ms 循环（`Desktop::graph_start_settle`），每拍 `tick()` 推 `FRAME_TICKS` 帧，
  返回「还要不要继续」。任何用户交互（按下 / 滚轮）立刻 `settling = false` 接管。
  收敛后装一次视口（初形阶段还没摊开，装早了最后会跑出画布）。
- **C6 刷新保位**：`open_with` 在已打开时不再整张重建 —— 老节点按 `id` 当锚（跑完写回旧坐标），
  新节点绕它的父摆圆周空位，消失的直接丢。轮询入口是 `sync(&data)`（指纹没变就什么都不做）。

**自造种子（必须保留）**：`fdg-sim` 的 `reset_node_placement()` 抽随机数，每次打开
长得都不一样，单测也没法复现。所以 `GraphView::seed()` 自己按圆周摆位
（radius = `60 + 条数 × 14`），再跑物理。**动这段之前先看 §5 那条
`relayout_is_deterministic` 单测。**

---

## 3. 画法：一次 paint，一套坐标

```rust
canvas(
    |_bounds, _, _| {},                       // prepaint：现在什么都不算
    |bounds, _, window, _| {                  // paint：连线 / 光环 / 圆点
        let (ox, oy) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
        let at = |p| point(px(ox + p.0), px(oy + p.1));
        // 连线 → pb.move_to/line_to → build() → window.paint_path(path, rgb(EDGE))
        // 圆点 → paint_circle(window, at(center), r, color, opacity)
    },
)
```

**三条必须记住的**：

1. **`paint_path` 吃绝对坐标**：`canvas` 的原点不一定在 `(0,0)`，忘了加
   `bounds.origin` 就是整张图平移一个输出区偏移（`坑.md` 34）。
2. **圆是 48 段折线**，不是贝塞尔：点线渲染下看不出多边形，但比手写四段贝塞尔少一个
   出错的地方（`board.rs` 同一个做法）。
3. **`paint_path` 的颜色只收实色**：要半透明就 `Hsla::from(rgb(c)).opacity(a)`
   （`paint_path(path, color: impl Into<Background>)`，`Background` 有 `From<Hsla>`）。
   别去 `blend_over` —— 那是另一套 API。

**标签仍然是 div**（不是画出来的）：中文走 GPUI 字体栈，不走 `usvg`。
它跟圆点**共用 `to_screen()`**（`local * zoom + pan`），所以滚轮、拖动一起动 ——
这就是首版 bug「滚轮只挪文字」的根治点。字号跟着缩放：`10.5 * zoom`。

---

## 4. 交互：三件事都靠 `stop_propagation`

`坑.md` 61：**遮罩与弹窗是兄弟节点，点弹窗的那一下会继续传给遮罩**（于是「点什么都关窗」）。
所以下面每一处监听里都先 `cx.stop_propagation()`：

| 位置 | 事件 |
|---|---|
| 弹窗根（有 `.id()` 才能挂） | `on_click` |
| 四个工具钮 | `on_click` |
| 画布容器 | `on_mouse_down` / `on_mouse_move` / `on_mouse_up` / `on_scroll` |
| 遮罩 | `on_click`（这个才该关窗） |

**坐标换算**（画布 listener 里）：`local = (event.position - canvas.origin) / zoom`；
命中判定 `hit_node(local, data)` 用 `(半径 + 4px)`，命中多个取最近。

**点击 vs 拖动**：按下记 `down`，松手时若位移 < `CLICK_SLOP(4px)` 才算点击
（点中 = 打开那条会话并关窗），否则只当拖动。

---

## 5. 单测守着什么（14 条，`graph_view.rs` 的 `mod tests`）

| 测试 | 守的线 |
|---|---|
| `family_colors` | 主线灰、每条一级分叉一色、深层归家族头 |
| `subtree_counts` | 后代码数（节点大小）含自己、深层累加 |
| `settle_positions_are_finite` | 物理跑得完、坐标有限、摊开不超 2400 |
| `hit_test` | 点节点中心命中它、点远处不命中 |
| `click_vs_drag` | 没动 = 点击；拖过就不是 |
| `zoom_toward_cursor` | 放大一格 ×1.12，光标下的点不跑 |
| `relayout_is_deterministic` | 同种子同帧数 → 同结果（随机种子漏了这条会红） |
| `radius_by_subtree` | 半径随后代码数涨、封顶 6 层 |
| `no_overlap_after_settle` | 41 节点跑稳后任意两个圆盘不重叠（C2） |
| `frozen_keeps_positions` | 冻结后 `run()` 不改坐标，拖动只动被拖的那个（C3） |
| `pinned_node_stays_and_relayout_clears` | 钉住的不动、重新布局清空（C4） |
| `tick_settles_then_stops` | 逐帧展开收敛就停、不无限跑（C5） |
| `interaction_interrupts_settling` | 交互立刻接管（C5） |
| `refresh_keeps_old_positions` | 刷新后老节点位移 < 1px、新节点长出来（C6） |

---

## 6. 加功能怎么加（按这四种，别新开一套）

**① 改长相（配色 / 半径 / 线宽 / 暗化程度）**
只动 `graph_view.rs` 顶部常量与 `render` 里的取值。色板 `FAMILY_COLORS` 是**固定色**
（画布是固定深底，跟 Obsidian 同一个决定），不跟主题 palette。

**② 加一种交互（比如双击聚焦、右键菜单）**
在画布容器的 `on_*` 后面加 listen，先 `stop_propagation()`，再改 `GraphView` 的状态，
再 `cx.notify()`。**别把状态塞进 `Desktop`** —— `Desktop` 只持有 `graph_view` 一个字段。

**③ 加一种图形语义（比如「置顶」用双环、未读用小红点）**
在 `render` 的 paint 闭包里加画法（`paint_circle` / 自己再写一个小的 path 帮手），
把要画的东西在闭包外先算成 `Vec<...>`（像现在的 `dots` / `edges` / `hot_halo` 那样）。
**不要在闭包里读 `state` 的可变字段** —— paint 是 `FnOnce`，读不到 `&mut`。

**④ 换布局算法 / 加第二布局后端**
`GraphView` 的对外面不动，只换内部 `sim`。要换到 `layout-rs`（确定性分层）时，
建议这样做：保留 `seed()` 与 `fit()`，把 `Simulation` 换成 `layout` 的 `Graph`，
`run()` 变成一次性求解而不是逐帧推进。

---

## 7. 已知边界 / 反悔点

- **物理是同步跑的**：打开同步 20 帧，之后由 16ms 循环每拍 3 帧；拖动每事件 2 帧。
  家族上百条会话之前无所谓，上了要先挪到 tokio 任务里（跟 `decisions.md`
  2026-11-19 反悔点 ① 是同一条）。碰撞是 O(n²)，同一条边界。
- **缩放只缩放坐标，不缩放像素**：标签字号手动跟 `zoom`，极端缩放有舍入差。
  真要 60fps 下的平滑放大，才考虑 `paint_glyph` 逐字画。
- **`fit()` 只在 `needs_fit` 时跑**：打开 / 重新布局 / 家族长出新节点。窗口 resize
  不重算 —— 若用户抱怨「窗口拉大后图偏小」，在 `graph_layer` 里比对画布尺寸，
  变了就置 `needs_fit`。
- **深底写死**：`CANVAS_BG_LIGHT = #191a1e`。要做浅色主题版，加 `theme.toml` 开关再动，
  别硬凑 palette（`decisions.md` 同一条）。