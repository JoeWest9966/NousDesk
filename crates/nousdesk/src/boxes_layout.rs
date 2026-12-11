//! Treemap 的排布：squarified（沿短边排行，越方越好）+ 递归下钻。
//!
//! 纯函数、不碰窗口也不碰引擎：给一棵「每个孩子有多大」的树和一个矩形，回来一堆
//! 绝对坐标的块。这样它能被单测钉住（面积守恒、不重叠、越方越好），渲染那一侧只负责画。
//!
//! 算法跟外观稿 `demo/box/preview-v2.html` 的 `squarify` / `layoutAll` 是同一份
//! （也就是 JoeWest9966/Treemap 那个仓的做法）：每一层都在父块的内部矩形里再排一次，
//! 所以层级没有上限。

/// 一块地：左上角 + 宽高，单位是逻辑像素，坐标是盘面的绝对坐标。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// 面积。空矩形是 0。
    pub fn area(&self) -> f32 {
        self.w.max(0.) * self.h.max(0.)
    }

    /// 四边各收进去 `d`（收到最小 1px 为止：0 宽的块点不到、也画不出来）。
    pub fn shrink(&self, d: f32) -> Self {
        Self {
            x: self.x + d,
            y: self.y + d,
            w: (self.w - d * 2.).max(1.),
            h: (self.h - d * 2.).max(1.),
        }
    }

    /// 顶部切掉 `h` 做标题带，剩下的是孩子的地。
    pub fn below(&self, h: f32) -> Self {
        Self {
            x: self.x,
            y: self.y + h,
            w: self.w,
            h: (self.h - h).max(1.),
        }
    }

    /// 左右各收 `d`、底部收 `d`（标题带之下的内容区）。
    pub fn inset(&self, d: f32) -> Self {
        Self {
            x: self.x + d,
            y: self.y,
            w: (self.w - d * 2.).max(1.),
            h: (self.h - d).max(1.),
        }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }
}

/// squarified：把 `values` 按比例铺满 `box`，返回跟输入一一对应的矩形。
///
/// - 全 0（或空）的值按 1 算：一个空的盒子也得占一格，不能凭空消失。
/// - 行是沿**短边**排的：往短的那条边上一行一行码，行内每个块的长宽比尽量接近 1。
pub fn squarify(values: &[f32], area: Rect) -> Vec<Rect> {
    let mut out = Vec::with_capacity(values.len());
    if values.is_empty() {
        return out;
    }
    let floor: Vec<f32> = values
        .iter()
        .map(|v| if v.is_finite() && *v > 0. { *v } else { 1. })
        .collect();
    let total: f32 = floor.iter().sum();
    // 先按面积归一化：每个值对应多少平方像素。
    let scaled: Vec<f32> = floor.iter().map(|v| v / total * area.area()).collect();

    let mut free = area;
    let mut row: Vec<f32> = Vec::new();

    // 一行「最差的长宽比」：worst = max(side²·max/sum², sum²/(side²·min))。
    let worst = |row: &[f32], side: f32| -> f32 {
        let sum: f32 = row.iter().sum();
        if sum <= 0. || side <= 0. {
            return f32::INFINITY;
        }
        let max = row.iter().cloned().fold(f32::MIN, f32::max);
        let min = row.iter().cloned().fold(f32::MAX, f32::min);
        (side * side * max / (sum * sum)).max(sum * sum / (side * side * min))
    };

    let mut flush = |row: &mut Vec<f32>, free: &mut Rect, out: &mut Vec<Rect>| {
        if row.is_empty() {
            return;
        }
        let sum: f32 = row.iter().sum();
        if free.w >= free.h {
            // 高比宽小：一行竖着排在左边，宽度 = 面积和 / 高。
            let w = (sum / free.h).min(free.w);
            let mut y = free.y;
            for v in row.iter() {
                let h = if w > 0. { v / w } else { 0. };
                out.push(Rect::new(free.x, y, w, h));
                y += h;
            }
            free.x += w;
            free.w = (free.w - w).max(0.);
        } else {
            let h = (sum / free.w).min(free.h);
            let mut x = free.x;
            for v in row.iter() {
                let w = if h > 0. { v / h } else { 0. };
                out.push(Rect::new(x, free.y, w, h));
                x += w;
            }
            free.y += h;
            free.h = (free.h - h).max(0.);
        }
        row.clear();
    };

    for v in scaled {
        let side = free.w.min(free.h);
        if row.is_empty() || worst(&row, side) >= worst(&{ let mut r = row.clone(); r.push(v); r }, side)
        {
            row.push(v);
        } else {
            flush(&mut row, &mut free, &mut out);
            row.push(v);
        }
    }
    flush(&mut row, &mut free, &mut out);
    out
}


// ── 盘面布局（纯函数）：给渲染层和测试共用，不依赖 gpui ──
use nous_engine::boxes::{BoxItem, BoxTree};

/// 盘面外边距。
pub(crate) const BOARD_PAD: f32 = 10.;
/// 块之间的缝。
pub(crate) const GAP: f32 = 2.;
/// 组的标题带下面那圈内边距。
pub(crate) const SIDE: f32 = 6.;

/// 8 个序列色（demo / Treemap 那一套）。
pub(crate) fn series_color(index: usize) -> u32 {
    const SERIES: [u32; 8] = [
        0xd14d41, 0xda702c, 0xd0a215, 0x879a39, 0x3aa99f, 0x4385be, 0x8b7ec8, 0xce5d97,
    ];
    SERIES[index % SERIES.len()]
}

/// 一个盒子的分支色：同级里的第几个 → 8 个序列色。
pub(crate) fn branch_color(tree: &BoxTree, id: u64) -> u32 {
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

/// 这一层要画的东西：每个组的孩子 + 每个叶子的权重，摊平成一串块。
pub(crate) struct BoardTile {
    pub(crate) pub(crate) id: u64,
    pub(crate) pub(crate) rect: Rect,
    pub(crate) depth: usize,
    /// 第 1 层的块按同级序号分色，更深一层继承父色（demo 同款）。
    pub(crate) color: u32,
    pub(crate) is_group: bool,
    pub(crate) name: String,
    pub(crate) weight: usize,
    /// 根到这块的路径（demo 的 handle，等宽字体小字）。
    pub(crate) path: String,
}

/// 当前这层要铺哪些盒子（盘面只画「这一层」，不画容器自己）。
///
/// - 进了组：铺它的孩子。
/// - 没进组：只有一个根时，这个根是**容器**（demo 的 root 是虚拟的，
///   盘面画的是它的孩子）；多个根并列时，这些根本身各占一块。
///
/// 「空不空」必须从这里判，不能拿测到的矩形去算 —— 矩形第一帧还是 0，
/// 用 0 去 squarify 永远是空，canvas 就永远不挂载，矩形也就永远测不到（死锁）。
pub(crate) fn layer_kids(tree: &BoxTree, focus: &[u64]) -> Vec<u64> {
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
pub(crate) fn layout_board(tree: &BoxTree, focus: &[u64], area: Rect) -> Vec<BoardTile> {
    pub(crate) let mut out = Vec::new();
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
    pub(crate) let values: Vec<f32> = kids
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
            pub(crate) id: kid.id,
            rect,
            pub(crate) depth: depth + 1,
            pub(crate) color: kid_color,
            is_group,
            pub(crate) name: kid.name.clone(),
            pub(crate) weight: kid.weight(&tree.boxes),
            pub(crate) path: tree.path_of(kid.id).join("/"),
        });
        if is_group {
            let head = title_band(rect, depth + 1);
            let inner = rect.below(head).inset(SIDE);
            place_kids(tree, &grand, inner, depth + 1, kid_color, out);
        }
    }
}

/// 标题带的高：够高才有，不然宁可不显示名字，也不压着子块。
pub(crate) fn title_band(rect: Rect, depth: usize) -> f32 {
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


#[cfg(test)]
mod tests {
    use super::*;
    use nous_engine::boxes::BoxTree;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.5
    }

    #[test]
    fn empty_values_give_no_boxes() {
        assert!(squarify(&[], Rect::new(0., 0., 100., 100.)).is_empty());
    }

    #[test]
    fn area_is_conserved() {
        let area = Rect::new(0., 0., 640., 480.);
        let got = squarify(&[4., 3., 2., 6., 5., 4., 5., 2.], area);
        let sum: f32 = got.iter().map(Rect::area).sum();
        assert!(approx(sum, area.area()), "面积和 {sum} 应当 ≈ {}", area.area());
    }

    #[test]
    fn boxes_do_not_overlap_and_stay_inside() {
        let area = Rect::new(10., 20., 300., 200.);
        let got = squarify(&[3., 1., 4., 1., 5.], area);
        for (i, a) in got.iter().enumerate() {
            assert!(a.x >= area.x - 0.01 && a.y >= area.y - 0.01, "{a:?} 跑出左上");
            assert!(
                a.x + a.w <= area.x + area.w + 0.5 && a.y + a.h <= area.y + area.h + 0.5,
                "{a:?} 跑出右下"
            );
            for b in got.iter().skip(i + 1) {
                let overlap_x = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
                let overlap_y = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
                assert!(
                    overlap_x <= 0.5 || overlap_y <= 0.5,
                    "两块叠上了：{a:?} / {b:?}"
                );
            }
        }
    }

    /// 越方越好：相等的值铺在正方形上，每块都该接近正方形（长宽比 < 2）。
    #[test]
    fn equal_values_give_nearly_square_tiles() {
        let got = squarify(&[1.; 4], Rect::new(0., 0., 400., 400.));
        for r in &got {
            let ratio = (r.w / r.h).max(r.h / r.w);
            assert!(ratio < 2.0, "{r:?} 太扁了（长宽比 {ratio}）");
        }
    }

    #[test]
    fn zero_and_negative_values_still_get_a_tile() {
        let got = squarify(&[0., -3., 5.], Rect::new(0., 0., 300., 100.));
        assert_eq!(got.len(), 3);
        for r in &got {
            assert!(r.w > 0. && r.h > 0., "{r:?} 不该是 0 面积");
        }
    }

    #[test]
    fn a_single_value_fills_the_whole_area() {
        let area = Rect::new(5., 5., 120., 80.);
        let got = squarify(&[7.], area);
        assert_eq!(got.len(), 1);
        assert!(approx(got[0].area(), area.area()));
    }

    #[test]
    fn shrink_never_goes_below_one_pixel() {
        let thin = Rect::new(0., 0., 1., 1.).shrink(6.);
        assert_eq!((thin.w, thin.h), (1., 1.));
    }

    #[test]
    fn contains_is_inclusive_on_the_edges() {
        let r = Rect::new(10., 10., 50., 20.);
        assert!(r.contains(10., 10.));
        assert!(r.contains(60., 30.));
        assert!(!r.contains(61., 30.));
    }

    // ── 盘面：与 demo 同构的一棵树 ────────────────────────────
    // 段数 = demo 里的面积值，所以 weight 与 demo 完全一致。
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
    fn root_layer_lays_out_the_roots_children() {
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
    fn inside_a_group_lays_out_its_children() {
        let tree = demo_tree();
        let kids = layer_kids(&tree, &[2]);
        let names: Vec<&str> = kids
            .iter()
            .map(|id| tree.find(*id).unwrap().name.as_str())
            .collect();
        assert_eq!(names, vec!["组件库", "设计系统"]);
    }

    #[test]
    fn a_lone_root_without_children_draws_itself() {
        let json = r#"{"count":1,"boxes":[{"id":1,"parent":null,"name":"孤","sections":[]}]}"#;
        let tree: BoxTree = serde_json::from_str(json).unwrap();
        assert_eq!(layer_kids(&tree, &[]), vec![1]);
    }

    #[test]
    fn weights_match_the_demo() {
        let tree = demo_tree();
        assert_eq!(tree.find(1).unwrap().weight(&tree.boxes), 44);
        assert_eq!(tree.find(2).unwrap().weight(&tree.boxes), 24);
        assert_eq!(tree.find(3).unwrap().weight(&tree.boxes), 15);
        assert_eq!(tree.find(4).unwrap().weight(&tree.boxes), 5);
    }

    #[test]
    fn every_tile_has_area_and_siblings_do_not_overlap() {
        let tree = demo_tree();
        let area = Rect::new(0., 0., 1000., 600.);
        let tiles = layout_board(&tree, &[], area);
        assert!(tiles.len() > 3, "只铺了 {} 块", tiles.len());
        for t in &tiles {
            assert!(t.rect.w >= 1. && t.rect.h >= 1., "{} 面积退化了", t.name);
        }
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
    fn a_zero_area_does_not_crash_and_is_not_empty() {
        // 首帧矩形是 0：不能崩，也不能靠它判空（判空走 layer_kids）。
        let tree = demo_tree();
        let tiles = layout_board(&tree, &[], Rect::new(0., 0., 0., 0.));
        for t in &tiles {
            assert!(t.rect.w.is_finite() && t.rect.h.is_finite());
        }
        assert!(!layer_kids(&tree, &[]).is_empty());
    }
}
