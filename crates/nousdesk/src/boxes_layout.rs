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

#[cfg(test)]
mod tests {
    use super::*;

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
}
