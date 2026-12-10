//! 头像：图层叠成一张图 + 按 `(包, 挑中的那组图层, 尺寸)` 缓存。
//!
//! 数据从哪儿来：元素库 `imagery` 组下的包（`media/<包>/<层>/[<配色>/]<0000>.png`），
//! 经引擎的两条只读端点（`nous_engine::media`）。挑图是**纯公式**（`pick_all`），
//! 所以同一个 `(包, seed, 模式)` 在任何一端、任何一次重画都得到同一张脸。
//!
//! 这一层只做三件事：
//!
//! - **取**：清单（层表 / 形状数）与每层字节，走 `MediaClient`；层字节按
//!   `(包, 层路径)` 缓存，一张图只下载一次。
//! - **叠**：各层 RGBA 按数组顺序 `over` 到一张画布上（先画的在下）。
//! - **裁**：合成后按 alpha 紧裁（[`trim`]）。头像画的是**透明人物**，不是方框圆框：
//!   不裁的话整张 512 画布缩到 28px，人物只占 46% 宽 = 实际 13px（真踩过）。
//! - **缩**：紧裁之后再缩到尺寸档，成品按「实际画出来的那组图层 + 尺寸」缓存（[`AvatarKey`]）。
//!
//! 画质口径：显示尺寸 × 2（DPR 2）取源。会话行 28px → 56px 源，消息行 40 → 80，
//! 聊天顶栏 22 → 44，设置页预览 128 → 256、大头像 220 → 440；图层原图 512，所以这几档都不用放大。
//!
//! 尺寸档是**宽**：紧裁后等比缩到「宽 = size」，高由人物自身比例定（竖条人物不被压扁，
//! 行内垂直居中、slot 高度不变）。

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use gpui_kit::*;
use image::RgbaImage;
use nous_engine::media::{pick_all, ColorMode, MediaLayer, Picked};

/// 图层原图长边上限（元素仓里就是 512px）。合成画布按它开。
pub const SOURCE_SIDE: u32 = 512;

/// 成品缓存最多留几张（一张 440px 的 RGBA 约 774KB；设置页只是来回看，不存一堵墙）。
const CACHE_CAP: usize = 24;

/// 偏好文件的文件名（在 `APP_DIR` 下）。
const FILE: &str = "avatar.toml";

/// 一张合成好的头像（RGBA，边长 = 尺寸档）。
#[derive(Clone, PartialEq)]
pub(crate) struct AvatarImage {
    pub side: u32,
    pub rgba: Arc<RgbaImage>,
}

impl std::fmt::Debug for AvatarImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AvatarImage").field("side", &self.side).finish()
    }
}

// ── 偏好（`avatar.toml`）────────────────────────────────────────────────

/// 「头像」页的本地偏好：左轨位置、用哪套图、哪种模式。
///
/// 为什么落盘：设置页一开就要显示上一回挑的样子；不存就每次回到默认，「刚挑好的」白挑。
/// 与 `theme.toml` / `sound.toml` 同目录（`APP_DIR`），**不写进 `desktop.toml`**
/// （那份是连接配置，便携包里可能只读）。
///
/// 未知字段忽略、缺字段取默认 —— 以后加一项不该让老配置读不出来。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct AvatarPrefs {
    /// 左轨里「头像」放在主题后（`false`）还是最后（`true`）。
    pub rail_last: bool,
    /// 看哪套图：包 id 去掉 `robohash-` 前缀（`robots` / `cats` …），定长收着好序列化。
    pub set: [u8; 16],
    /// 逐层配色（`true`）还是整张同色（`false`，对齐 robohash.org）。
    pub per_layer: bool,
}

impl Default for AvatarPrefs {
    fn default() -> Self {
        Self { rail_last: false, set: [0; 16], per_layer: false }
    }
}

impl AvatarPrefs {
    pub(crate) fn path() -> Option<std::path::PathBuf> {
        dirs::config_dir().map(|dir| dir.join(crate::config::APP_DIR).join(FILE))
    }

    pub(crate) fn load() -> Self {
        Self::path().map(|p| Self::load_from(&p)).unwrap_or_default()
    }

    pub(crate) fn load_from(path: &std::path::Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        toml::from_str(&text).unwrap_or_else(|e| {
            log::warn!("avatar.toml 读不动（{e}），按默认值走");
            Self::default()
        })
    }

    pub(crate) fn save(&self) -> Result<std::path::PathBuf, String> {
        let path = Self::path().ok_or_else(|| "拿不到配置目录".to_string())?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("建目录失败：{e}"))?;
        }
        let text = toml::to_string_pretty(self).map_err(|e| format!("序列化失败：{e}"))?;
        std::fs::write(&path, text).map_err(|e| format!("写入失败：{e}"))?;
        Ok(path)
    }

    /// 选中的那套（空 = 第一套）。存的是短名，`robots` 与 `robohash-robots` 两种写法都认。
    pub(crate) fn set_id<'a>(&self, all: &'a [String]) -> &'a str {
        let raw = String::from_utf8_lossy(&self.set);
        let want = raw.trim_matches('\0');
        all.iter()
            .find(|id| id.as_str() == want || id.strip_prefix("robohash-").is_some_and(|s| s == want))
            .or_else(|| all.first())
            .map(String::as_str)
            .unwrap_or("")
    }

    pub(crate) fn choose_set(&mut self, id: &str) {
        let short = id.strip_prefix("robohash-").unwrap_or(id).as_bytes();
        self.set = [0; 16];
        for (slot, byte) in self.set.iter_mut().zip(short.iter()) {
            *slot = *byte;
        }
    }
}

// ── 缓存 ───────────────────────────────────────────────────────────────

/// 一个包的清单（层表 + 格式），挑图只需要这些。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PackageInfo {
    pub format: String,
    pub layers: Vec<MediaLayer>,
    pub colors: Vec<String>,
}

/// 成品缓存的键：**实际画出来的那组图层**（路径拼起来）+ 尺寸。
///
/// 用图层路径而不是 `seed`：人工挑选改过的层也是「另一组图层」，用 seed 当键会把
/// 两张不同的脸混成一条缓存。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct AvatarKey {
    pub package: String,
    pub plan: String,
    pub size: u32,
}

impl AvatarKey {
    pub(crate) fn new(package: &str, picked: &[Picked], size: u32) -> Self {
        Self {
            package: package.to_string(),
            plan: picked.iter().map(|p| p.path.as_str()).collect::<Vec<_>>().join(";"),
            size,
        }
    }
}

/// 头像缓存。放在 `Desktop` 上一个字段，UI 只读。
///
/// 设置页与对话页**共用这一份**：同一个 `(包, 层路径)` 只下载一次，
/// 同一张脸在列表 / 消息 / 设置预览里也只叠一次。
#[derive(Default)]
pub(crate) struct AvatarCache {
    /// 包 → 清单。`None` = 问过、没有（负缓存：不再问）。
    packages: HashMap<String, Option<PackageInfo>>,
    /// `(包, 层路径)` → 下载过的图层字节。
    blobs: HashMap<String, Vec<u8>>,
    /// 成品。
    finished: HashMap<AvatarKey, Arc<AvatarImage>>,
    /// 成品的插入顺序（满了丢最老的）。
    order: VecDeque<AvatarKey>,
}

impl AvatarCache {
    /// 包清单（已问过就回缓存；没问过回 `None`，调用方该去问）。
    pub(crate) fn package(&self, id: &str) -> Option<&PackageInfo> {
        self.packages.get(id)?.as_ref()
    }

    /// 问过没有（含负缓存）。
    pub(crate) fn asked(&self, id: &str) -> bool {
        self.packages.contains_key(id)
    }

    /// 记下清单：`None` = 这个包取不到 / 没有 media。
    pub(crate) fn set_package(&mut self, id: &str, info: Option<PackageInfo>) {
        self.packages.insert(id.to_string(), info);
    }

    /// 一层字节的缓存键：清单里的相对路径已经含层与配色，加包 id 就够。
    fn blob_key(package: &str, path: &str) -> String {
        format!("{package}/{path}")
    }

    /// 这一层（某个配色）下载过没有：同层各形状共用一个目录，只要有一张就够。
    pub(crate) fn has_layer(&self, package: &str, layer: &str, color: Option<&str>) -> bool {
        let prefix = match color {
            Some(color) => format!("{package}/{layer}/{color}/"),
            None => format!("{package}/{layer}/"),
        };
        self.blobs.keys().any(|key| key.starts_with(&prefix))
    }

    pub(crate) fn blob(&self, package: &str, path: &str) -> Option<&Vec<u8>> {
        self.blobs.get(&Self::blob_key(package, path))
    }

    pub(crate) fn set_blob(&mut self, package: &str, path: &str, bytes: Vec<u8>) {
        self.blobs.insert(Self::blob_key(package, path), bytes);
    }

    fn image(&self, key: &AvatarKey) -> Option<Arc<AvatarImage>> {
        self.finished.get(key).cloned()
    }

    fn set_image(&mut self, key: AvatarKey, image: Arc<AvatarImage>) {
        if self.finished.insert(key.clone(), image).is_none() {
            self.order.push_back(key);
        }
        while self.order.len() > CACHE_CAP {
            if let Some(old) = self.order.pop_front() {
                self.finished.remove(&old);
            }
        }
    }

    /// 一条设计串能写进模板/触发器的形状：`set1 body:pink#2 face:pink#5 …`。
    /// 只做展示与复制，不落库（挑图真相仍是 seed）。
    pub(crate) fn design(package: &str, picked: &[Picked]) -> String {
        let parts: Vec<String> = picked
            .iter()
            .map(|p| match &p.color {
                Some(color) => format!("{}:{color}#{}", p.layer, p.index),
                None => format!("{}:{}", p.layer, p.index),
            })
            .collect();
        format!("{package} {}", parts.join(" "))
    }
}

// ── 挑 / 叠 / 缩 ───────────────────────────────────────────────────────

/// 挑出「这一页该显示的那一套」：清单齐了就按公式挑，人工改过的层再覆盖上去。
///
/// `picks` 是 `(层序号, 形状序号, 配色)`：人工挑的那一层压过公式的结果，
/// 别的层照公式走（所以「换一张」与「手改一层」可以同时成立）。
pub(crate) fn preview_layers(
    cache: &AvatarCache,
    package: &str,
    seed: &str,
    mode: ColorMode,
    picks: &[(u32, u32, Option<String>)],
) -> Option<Vec<Picked>> {
    let info = cache.package(package)?;
    let mut picked = pick_all(package, seed, &info.format, &info.layers, mode)?;
    for (layer, index, color) in picks {
        let slot = picked.get_mut(*layer as usize)?;
        if let Some(color) = color {
            slot.color = Some(color.clone());
        }
        slot.index = *index;
        slot.path = match &slot.color {
            Some(color) => format!("{}/{color}/{index:04}.{}", slot.layer, info.format),
            None => format!("{}/{index:04}.{}", slot.layer, info.format),
        };
    }
    Some(picked)
}

/// 自检：金矢量跑真公式，回 `(通过条数, 总条数)`。
///
/// 设置页那条「金矢量自检 N/M」用它 —— 写死 `7/7` 的徽章会在公式漂移后继续撒谎。
pub(crate) fn self_check() -> (usize, usize) {
    let golden = nous_engine::media::golden_vectors();
    let passed = golden
        .iter()
        .filter(|(package, seed, mode, layer, colors, count, color, index)| {
            let layers = [MediaLayer {
                name: layer.to_string(),
                shapes: if colors.is_empty() {
                    vec![nous_engine::media::ShapeCount { color: None, count: *count }]
                } else {
                    colors
                        .iter()
                        .map(|c| nous_engine::media::ShapeCount {
                            color: Some(c.to_string()),
                            count: *count,
                        })
                        .collect()
                },
            }];
            pick_all(package, seed, "png", &layers, *mode).is_some_and(|picked| {
                picked[0].index == *index && picked[0].color.as_deref() == *color
            })
        })
        .count();
    (passed, golden.len())
}

/// 成品图：缓存里有就取，没有就现画一张再存。任何一层没下载就回 `None`
/// （调用方负责先把字节取回来）。
pub(crate) fn image(
    cache: &mut AvatarCache,
    package: &str,
    picked: &[Picked],
    size: u32,
) -> Option<Arc<AvatarImage>> {
    let key = AvatarKey::new(package, picked, size);
    if let Some(hit) = cache.image(&key) {
        return Some(hit);
    }
    let canvas = stack(cache, package, picked, SOURCE_SIDE)?;
    // 紧裁再缩：不裁的话人物只占画布一小块，28px 下等于一个点（见模块头）。
    let scaled = fit_width(&trim(&canvas), size);
    let image = Arc::new(AvatarImage { side: scaled.width(), rgba: Arc::new(scaled) });
    cache.set_image(key, image.clone());
    Some(image)
}

/// 把各层按顺序叠到 `side × side` 的画布上（先画的在下，后画的盖上去）。
pub(crate) fn stack(
    cache: &AvatarCache,
    package: &str,
    picked: &[Picked],
    side: u32,
) -> Option<RgbaImage> {
    let mut canvas: Option<RgbaImage> = None;
    for layer in picked {
        // 透明人物：`background` 那层不画（星际猿有，别的套没有）。
        if is_backdrop(&layer.layer) {
            continue;
        }
        let bytes = cache.blob(package, &layer.path)?;
        let img = match image::load_from_memory(bytes) {
            Ok(img) => img.to_rgba8(),
            Err(e) => {
                log::warn!("对话头像：层解码失败 {package}/{}：{e}", layer.path);
                return None;
            }
        };
        let img = if img.width() != side || img.height() != side { resize(&img, side) } else { img };
        canvas = Some(match canvas {
            None => img,
            Some(mut base) => {
                over(&mut base, &img);
                base
            }
        });
    }
    canvas
}

/// `over`：逐像素 alpha 合成（`src over dst`），不预乘。
fn over(base: &mut RgbaImage, top: &RgbaImage) {
    for (b, s) in base.pixels_mut().zip(top.pixels()) {
        let sa = s[3] as u32;
        if sa == 0 {
            continue;
        }
        if sa == 255 {
            *b = *s;
            continue;
        }
        let da = b[3] as u32;
        let inv = 255 - sa;
        let out_a = sa * 255 + da * inv;
        if out_a == 0 {
            *b = [0, 0, 0, 0].into();
            continue;
        }
        for c in 0..3 {
            let value = (s[c] as u32 * sa * 255 + b[c] as u32 * da * inv) / out_a;
            b[c] = value.min(255) as u8;
        }
        b[3] = (out_a / 255) as u8;
    }
}

/// RGBA → `RenderImage`（GPUI 要 BGRA 字节序，与 `upstream::decode_png` 同一条）。
pub(crate) fn render_image(rgba: &RgbaImage) -> Arc<RenderImage> {
    let mut buf = rgba.clone();
    buf.pixels_mut().for_each(|p| p.0.swap(0, 2));
    let frame = image::Frame::new(buf);
    Arc::new(RenderImage::new(smallvec::SmallVec::from_elem(frame, 1)))
}

/// 面积平均的缩小（只缩不放）。
fn resize(src: &RgbaImage, side: u32) -> RgbaImage {
    if src.width() == side && src.height() == side {
        return src.clone();
    }
    let sw = src.width();
    let sh = src.height();
    let mut out = RgbaImage::new(side, side);
    let x_ratio = sw as f32 / side as f32;
    let y_ratio = sh as f32 / side as f32;
    for y in 0..side {
        for x in 0..side {
            let x0 = (x as f32 * x_ratio) as u32;
            let y0 = (y as f32 * y_ratio) as u32;
            let x1 = (((x + 1) as f32 * x_ratio) as u32).clamp(x0 + 1, sw);
            let y1 = (((y + 1) as f32 * y_ratio) as u32).clamp(y0 + 1, sh);
            let mut acc = [0u64; 4];
            let mut n = 0u64;
            for yy in y0..y1 {
                for xx in x0..x1 {
                    let p = src.get_pixel(xx, yy);
                    for c in 0..4 {
                        acc[c] += p[c] as u64;
                    }
                    n += 1;
                }
            }
            let n = n.max(1);
            out.put_pixel(
                x,
                y,
                image::Rgba([
                    (acc[0] / n) as u8,
                    (acc[1] / n) as u8,
                    (acc[2] / n) as u8,
                    (acc[3] / n) as u8,
                ]),
            );
        }
    }
    out
}

// ── 紧裁：透明人物 ─────────────────────────────────────────────────────

/// 这一层的名字是不是「整张不透明的底」。
///
/// 星际猿（`robohash-apes`）有一层 `background`：整张 512×512 全不透明。
/// 透明人物不画它，否则那套的头像就是一个方块（别的五套都没有这层）。
pub(crate) fn is_backdrop(layer: &str) -> bool {
    layer.to_ascii_lowercase().contains("background")
}

/// 按 alpha 紧裁：去掉四周全透明的边，回裁好的图（全透明就回原图）。
///
/// 只认 alpha（不看颜色）：图层是带 premultiply 之外的普通 RGBA，
/// 半透明边缘保留，裁出来的边界就是「有像素」的最小矩形。
pub(crate) fn trim(src: &RgbaImage) -> RgbaImage {
    let mut x0 = u32::MAX;
    let mut y0 = u32::MAX;
    let mut x1 = 0;
    let mut y1 = 0;
    let mut any = false;
    for (x, y, px) in src.enumerate_pixels() {
        if px[3] == 0 {
            continue;
        }
        any = true;
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x + 1);
        y1 = y1.max(y + 1);
    }
    if !any {
        return src.clone();
    }
    image::imageops::crop_imm(src, x0, y0, x1 - x0, y1 - y0).to_image()
}

/// 紧裁后缩到「宽 = `size`」，只缩不放（源比目标窄就保持 1:1，centered 不需要：宽度就是口径）。
pub(crate) fn fit_width(src: &RgbaImage, size: u32) -> RgbaImage {
    let w = src.width().max(1);
    if size >= w {
        return src.clone();
    }
    let h = ((src.height() as u64 * size as u64) / w as u64).max(1) as u32;
    image::imageops::resize(src, size, h, image::imageops::FilterType::Triangle)
}

// ── 尺寸档 ────────────────────────────────────────────────────────────

/// 显示的几档尺寸（槽位 px, 取源宽 px）。源 = 槽位 × 2（DPR 2）：
/// 会话行 32 → 64、消息行 48 → 96、聊天顶栏 24 → 48、目录列 20 → 40、
/// 设置页预览 128 → 256、大头像 220 → 440。
///
/// 前三档是 demo 方案 4（「大一号」）的数：透明人物在 28px 下线条会糊成一块，
/// 大一档更容易认（用户 2026-12-09 拍板）。
///
/// 槽位是**正方形**（微信式，2026-12-10 用户拍板）：人物在其中等比 contain 居中，
/// 不再「宽固定、高随人物比例」——那样竖长条的机器人会比气泡还高、行高矮不一。
pub(crate) const INBOX: (u32, u32) = (32, 64);
pub(crate) const MSG: (u32, u32) = (48, 96);
pub(crate) const HEAD: (u32, u32) = (24, 48);
pub(crate) const NAV: (u32, u32) = (20, 40);
pub(crate) const PREVIEW: (u32, u32) = (128, 256);
pub(crate) const HERO: (u32, u32) = (220, 440);

/// 这张脸被画在哪些地方（设置页「谁在用」那张卡按它列，尺寸也回它）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Consumer {
    Inbox,
    Message,
    Head,
    Nav,
}

impl Consumer {
    /// `(显示宽, 取源宽)`。
    pub(crate) fn size(self) -> (u32, u32) {
        match self {
            Self::Inbox => INBOX,
            Self::Message => MSG,
            Self::Head => HEAD,
            Self::Nav => NAV,
        }
    }

    /// 给界面看的一句话。
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Inbox => "会话行",
            Self::Message => "消息行",
            Self::Head => "聊天顶栏",
            Self::Nav => "目录列",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder as _;
    use nous_engine::media::ShapeCount;

    fn layer(name: &str, colors: &[&str], count: u32) -> MediaLayer {
        MediaLayer {
            name: name.into(),
            shapes: if colors.is_empty() {
                vec![ShapeCount { color: None, count }]
            } else {
                colors.iter().map(|c| ShapeCount { color: Some((*c).into()), count }).collect()
            },
        }
    }

    /// 一张 4×4 纯色 png（真编码器出的字节，走真解码路径）。
    fn solid(rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba(rgba));
        let mut out = std::io::Cursor::new(Vec::new());
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(img.as_raw(), 4, 4, image::ExtendedColorType::Rgba8)
            .unwrap();
        out.into_inner()
    }

    fn two_layer_cache(top: [u8; 4]) -> (AvatarCache, Vec<Picked>) {
        let mut cache = AvatarCache::default();
        cache.set_package(
            "p",
            Some(PackageInfo {
                format: "png".into(),
                layers: vec![layer("body", &[], 1), layer("mouth", &[], 1)],
                colors: vec![],
            }),
        );
        let picked = pick_all("p", "s", "png", &cache.package("p").unwrap().layers, ColorMode::Whole)
            .unwrap();
        cache.set_blob("p", &picked[0].path, solid([255, 0, 0, 255]));
        cache.set_blob("p", &picked[1].path, solid(top));
        (cache, picked)
    }

    fn stacking_paints_in_array_order() {
        let (cache, picked) = two_layer_cache([0, 0, 255, 255]);
        let img = stack(&cache, "p", &picked, 4).unwrap();
        // 后一层不透明 → 整张是后一层的颜色。
        assert_eq!(img.get_pixel(0, 0).0, [0, 0, 255, 255]);
    }

    fn transparent_pixels_do_not_eat_the_layer_below() {
        let (cache, picked) = two_layer_cache([0, 0, 0, 0]);
        let img = stack(&cache, "p", &picked, 4).unwrap();
        assert_eq!(img.get_pixel(0, 0).0, [255, 0, 0, 255]);
    }

    fn half_transparent_over_opaque_is_a_blend() {
        let (mut cache, picked) = two_layer_cache([255, 255, 255, 128]);
        cache.set_blob("p", &picked[0].path, solid([0, 0, 0, 255]));
        let img = stack(&cache, "p", &picked, 4).unwrap();
        let px = img.get_pixel(0, 0).0;
        assert!(px[0] > 120 && px[0] < 135, "半透明白压黑 ≈ 128，实际 {px:?}");
        assert_eq!(px[3], 255);
    }

    fn image_is_refused_until_every_layer_is_cached() {
        let mut cache = AvatarCache::default();
        cache.set_package(
            "p",
            Some(PackageInfo {
                format: "png".into(),
                layers: vec![layer("body", &[], 1)],
                colors: vec![],
            }),
        );
        let picked = pick_all("p", "s", "png", &cache.package("p").unwrap().layers, ColorMode::Whole)
            .unwrap();
        assert!(image(&mut cache, "p", &picked, 8).is_none(), "一层都没缓存");
        cache.set_blob("p", &picked[0].path, solid([1, 2, 3, 255]));
        let img = image(&mut cache, "p", &picked, 8).expect("齐了就合成");
        assert_eq!((img.side, img.rgba.width(), img.rgba.height()), (8, 8, 8));
        // 第二次命中缓存：同一个 Arc，不是重画。
        let again = image(&mut cache, "p", &picked, 8).unwrap();
        assert!(Arc::ptr_eq(&img, &again));
    }

    fn cache_evicts_the_oldest_when_full() {
        let mut cache = AvatarCache::default();
        cache.set_package(
            "p",
            Some(PackageInfo { format: "png".into(), layers: vec![layer("body", &[], 1)], colors: vec![] }),
        );
        let picked = pick_all("p", "s", "png", &cache.package("p").unwrap().layers, ColorMode::Whole)
            .unwrap();
        cache.set_blob("p", &picked[0].path, solid([1, 2, 3, 255]));
        for size in 0..(CACHE_CAP as u32 + 4) {
            image(&mut cache, "p", &picked, 8 + size);
        }
        assert_eq!(cache.finished.len(), CACHE_CAP, "缓存有上限");
        assert_eq!(cache.order.len(), CACHE_CAP);
        // 最老的几张被挤掉了，最新的还在。
        assert!(cache.image(&AvatarKey::new("p", &picked, 8)).is_none());
        assert!(cache.image(&AvatarKey::new("p", &picked, 8 + CACHE_CAP as u32 + 3)).is_some());
    }

    fn trim_cuts_the_transparent_border() {
        // 8×8 里只有中间 4×4 有像素：裁出来就是那 4×4。
        let src = image::RgbaImage::from_fn(8, 8, |x, y| {
            if (2..6).contains(&x) && (2..6).contains(&y) {
                image::Rgba([9, 9, 9, 255])
            } else {
                image::Rgba([9, 9, 9, 0])
            }
        });
        let out = trim(&src);
        assert_eq!(out.dimensions(), (4, 4));
        assert_eq!(out.get_pixel(0, 0).0, [9, 9, 9, 255]);
        // 全透明：原样回来，不裁成 0×0。
        let empty = image::RgbaImage::new(8, 8);
        assert_eq!(trim(&empty).dimensions(), (8, 8));
    }

    fn fit_width_keeps_the_aspect_and_never_upscales() {
        // 40×120 的竖条缩到宽 20 → 20×60（比例不变）。
        let src = image::RgbaImage::from_pixel(40, 120, image::Rgba([1, 2, 3, 255]));
        let out = fit_width(&src, 20);
        assert_eq!(out.dimensions(), (20, 60));
        // 只缩不放：源比目标窄就原样。
        assert_eq!(fit_width(&src, 80).dimensions(), (40, 120));
    }

    fn backdrop_layer_is_skipped_when_stacking() {
        assert!(is_backdrop("background"));
        assert!(is_backdrop("Background"));
        assert!(!is_backdrop("body"));
        // 两层：背景层不透明，前景层全透明 → 成品应该是全透明（背景没被画上去）。
        let mut cache = AvatarCache::default();
        cache.set_package(
            "p",
            Some(PackageInfo {
                format: "png".into(),
                layers: vec![layer("background", &[], 1), layer("body", &[], 1)],
                colors: vec![],
            }),
        );
        let picked = pick_all("p", "s", "png", &cache.package("p").unwrap().layers, ColorMode::Whole)
            .unwrap();
        cache.set_blob("p", &picked[0].path, solid([255, 0, 0, 255]));
        cache.set_blob("p", &picked[1].path, solid([0, 0, 0, 0]));
        assert_eq!(picked[0].layer, "background", "背景层排在最前");
        let img = stack(&cache, "p", &picked, 4).unwrap();
        assert_eq!(img.get_pixel(0, 0).0[3], 0, "背景层不该被画上去");
    }

    fn consumers_share_one_size_table() {
        // 两处口径（常量与枚举）必须是同一份数字。
        assert_eq!(Consumer::Inbox.size(), INBOX);
        assert_eq!(Consumer::Message.size(), MSG);
        assert_eq!(Consumer::Head.size(), HEAD);
        assert_eq!(Consumer::Nav.size(), NAV);
        // 列表与消息的尺寸故意不一样（用户的要求）。
        assert_ne!(INBOX.0, MSG.0);
        // 每一档的源都是显示的 2 倍（DPR 2）。
        for c in [Consumer::Inbox, Consumer::Message, Consumer::Head, Consumer::Nav] {
            let (show, source) = c.size();
            assert_eq!(source, show * 2, "{c:?} 取源不是显示的两倍");
            assert!(!c.label().is_empty());
        }
    }

    fn resize_shrinks_to_the_requested_square() {
        let src = image::RgbaImage::from_fn(64, 64, |x, y| image::Rgba([x as u8, y as u8, 7, 255]));
        let out = resize(&src, 16);
        assert_eq!(out.dimensions(), (16, 16));
        // 面积平均：第一格覆盖 4×4 的原点，均值应该是 1.5 / 1.5。
        assert_eq!(out.get_pixel(0, 0).0, [1, 1, 7, 255]);
    }

    fn render_image_swaps_to_bgra() {
        let rgba = image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255]));
        let render = render_image(&rgba);
        let bytes: &[u8] = render.as_bytes(0).expect("第一帧");
        assert_eq!(&bytes[..4], &[3, 2, 1, 255], "GPUI 要 BGRA");
    }

    fn manual_picks_override_only_their_layer() {
        let mut cache = AvatarCache::default();
        cache.set_package(
            "p",
            Some(PackageInfo {
                format: "png".into(),
                layers: vec![layer("body", &["red", "blue"], 3), layer("mouth", &[], 4)],
                colors: vec!["red".into(), "blue".into()],
            }),
        );
        let auto = preview_layers(&cache, "p", "s", ColorMode::Whole, &[]).unwrap();
        let manual =
            preview_layers(&cache, "p", "s", ColorMode::Whole, &[(0, 1, Some("blue".into()))]).unwrap();
        assert_eq!((manual[0].index, manual[0].color.as_deref()), (1, Some("blue")));
        assert_eq!(manual[0].path, "body/blue/0001.png");
        assert_eq!(manual[1], auto[1], "没点过的层照公式走");
    }

    fn self_check_runs_the_real_formula() {
        let (passed, total) = self_check();
        assert_eq!(total, 8);
        assert_eq!(passed, total, "金矢量与公式不一致：{passed} / {total}");
    }

    fn prefs_default_and_round_trip() {
        let prefs = AvatarPrefs::default();
        assert_eq!(prefs, AvatarPrefs::load_from(std::path::Path::new("/nonexistent/avatar.toml")));
        let text = toml::to_string_pretty(&prefs).unwrap();
        assert_eq!(toml::from_str::<AvatarPrefs>(&text).unwrap(), prefs);
        // 未知字段忽略、缺字段取默认。
        let partial = toml::from_str::<AvatarPrefs>("rail_last = true\nfuture = 1").unwrap();
        assert!(partial.rail_last);
        assert!(!partial.per_layer);
        // 套装 id 存短名，对表时两种写法都认。
        let mut prefs = AvatarPrefs::default();
        prefs.choose_set("robohash-cats");
        let all = vec!["robohash-robots".to_string(), "robohash-cats".to_string()];
        assert_eq!(prefs.set_id(&all), "robohash-cats");
        assert_eq!(AvatarPrefs::default().set_id(&all), "robohash-robots", "空 = 第一套");
    }

    fn design_string_is_the_copyable_form() {
        let picked = vec![
            Picked { layer: "body".into(), color: Some("pink".into()), index: 2, path: "body/pink/0002.png".into() },
            Picked { layer: "fur".into(), color: None, index: 5, path: "fur/0005.png".into() },
        ];
        assert_eq!(AvatarCache::design("set1", &picked), "set1 body:pink#2 fur:5");
    }

    /// 一条 `#[test]` 入口：GPUI 的 `#[test]` 宏展开很深，一个模块挂十条就撞默认递归
    /// 上限（真撞过）。判据各自是普通函数，这里逐个跑 —— 失败信息仍带原来的断言文案。
    ///
    /// 写全路径：本模块 `use super::*` 会把 gpui 的 `test` 宏也带进来，它展开又回写
    /// `#[test]`，于是自己展开自己。
    #[::core::prelude::v1::test]
    fn avatar_units() {
        stacking_paints_in_array_order();
        transparent_pixels_do_not_eat_the_layer_below();
        half_transparent_over_opaque_is_a_blend();
        image_is_refused_until_every_layer_is_cached();
        cache_evicts_the_oldest_when_full();
        resize_shrinks_to_the_requested_square();
        trim_cuts_the_transparent_border();
        fit_width_keeps_the_aspect_and_never_upscales();
        consumers_share_one_size_table();
        backdrop_layer_is_skipped_when_stacking();
        render_image_swaps_to_bgra();
        manual_picks_override_only_their_layer();
        self_check_runs_the_real_formula();
        prefs_default_and_round_trip();
        design_string_is_the_copyable_form();
    }
}