//! 头像：图层叠成一张图 + 按 `(包, seed, 模式, 尺寸)` 缓存。
//!
//! 数据从哪儿来：元素库 `imagery` 组下的包（`media/<包>/<层>/[<配色>/]<0000>.png`），
//! 经引擎的两条只读端点（`nous_engine::media`）。挑图是**纯公式**（`pick_all`），
//! 所以同一个 `(包, seed, 模式)` 在任何一端、任何一次重画都得到同一张脸。
//!
//! 这一层只做三件事，不碰 GPUI 之外的东西：
//!
//! - **取**：清单（层表 / 形状数）与每层字节，走 `MediaClient`；每层字节按
//!   `(包, 层, 配色, 图名)` 缓存，一张图只用下载一次。
//! - **叠**：把各层 RGBA 按数组顺序 `over` 到一张画布上（先画的在下）。
//! - **缩**：合成够大的一次（`SIZE` 见 [`SOURCE_SIDE`]），显示时按需缩到 28 / 56 / …
//!   尺寸档，成品按 `(包, seed, 模式, 尺寸)` 缓存。
//!
//! 画质口径：显示尺寸 × 2（DPR 2）取源。会话行 28px → 56px 源，设置页大头像
//! 220px → 440px 源；图层原图是 512px，所以 512 以内不放大，超过 512 才要更多原图。
//!
//! 状态机与上游头像（`upstream::AvatarCell`）同一套：占位先行、图到只换内容不重排。

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::*;
use image::RgbaImage;
use nous_engine::media::{pick_all, ColorMode, MediaClient, MediaLayer, Picked};

/// 偏好文件的文件名（在 `APP_DIR` 下）。
const FILE: &str = "avatar.toml";

/// 图层原图长边上限（元素仓里就是 512px）。合成画布按它开。
pub const SOURCE_SIDE: u32 = 512;

/// 一张合成好的头像（RGBA，边长 = 请求的尺寸档）。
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

/// 一个头像的显示状态：占位先行，图到只换内容。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum AvatarCell {
    /// 请求在路上（渲染 = 首字母/色块占位，尺寸一样所以不跳）。
    Pending,
    /// 合成好的图。
    Ok(Arc<AvatarImage>),
    /// 取不到 / 解不动：本会话内不再重试。
    Fail,
}

// ── 偏好（`avatar.toml`）────────────────────────────────────────────────

/// 「头像」页的本地偏好：左轨位置、用哪套图、哪种模式。
///
/// 为什么落盘：设置页一开就要显示上一回挑的样子；不存就每次回到默认，
/// 「我刚挑好的」白挑。与 `theme.toml` / `sound.toml` 同目录（`APP_DIR`），
/// **不写进 `desktop.toml`**（那份是连接配置，便携包里可能只读）。
///
/// 未知字段忽略、缺字段取默认 —— 以后加一项不该让老配置读不出来。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct AvatarPrefs {
    /// 左轨里「头像」放在主题后（`false`）还是最后（`true`）。
    pub rail_last: bool,
    /// 看哪套图（包 id 的后半段：`robots` / `cats` …）。空 = 第一套。
    pub set: [u8; 16],
    /// 整张同色还是逐层配色。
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

    /// 选中的那套（空 = 第一套）。
    pub(crate) fn set_id<'a>(&self, all: &'a [String]) -> &'a str {
        let want = String::from_utf8_lossy(&self.set);
        let want = want.trim_matches('\0');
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

/// 一个包的清单（层表 + 格式），挑图只需要这些。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PackageInfo {
    pub format: String,
    pub layers: Vec<MediaLayer>,
    pub colors: Vec<String>,
}

/// 头像缓存与状态。放在 `Desktop` 上一个字段，UI 只读。
#[derive(Default)]
pub(crate) struct AvatarCache {
    /// 包 → 清单。`None` = 问过、没有（不再问）。
    packages: HashMap<String, Option<PackageInfo>>,
    /// `(包, 层, 配色, 图名)` → 解好的图层字节。图名已经是相对路径，
    /// 配色在路径里，这里只是用它当键方便查。
    layer_bytes: HashMap<String, Vec<u8>>,
    /// `(包, seed, 模式, 尺寸)` → 成品。
    finished: HashMap<AvatarKey, AvatarCell>,
}

/// 成品缓存的键：一条会话/一个设置预览就是一组。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct AvatarKey {
    pub package: String,
    pub seed: String,
    pub mode: ColorMode,
    pub size: u32,
}

impl AvatarKey {
    pub(crate) fn new(package: &str, seed: &str, mode: ColorMode, size: u32) -> Self {
        Self { package: package.to_string(), seed: seed.to_string(), mode, size }
    }
}

impl AvatarCache {
    /// 包清单（已问过就回缓存；没问过回 `None`，调用方该去问）。
    pub(crate) fn package(&self, id: &str) -> Option<&PackageInfo> {
        self.packages.get(id)?.as_ref()
    }

    /// 记下清单：`None` = 这个包取不到/没有 media（负缓存，别反复问）。
    pub(crate) fn set_package(&mut self, id: &str, info: Option<PackageInfo>) {
        self.packages.insert(id.to_string(), info);
    }

    /// 问过没有？
    pub(crate) fn asked(&self, id: &str) -> bool {
        self.packages.contains_key(id)
    }

    /// 成品。
    pub(crate) fn finished(&self, key: &AvatarKey) -> Option<&AvatarCell> {
        self.finished.get(key)
    }

    pub(crate) fn set_finished(&mut self, key: AvatarKey, cell: AvatarCell) {
        self.finished.insert(key, cell);
    }

    /// 一层字节的缓存键：清单里的相对路径已经含层与配色，加包 id 就够。
    fn blob_key(package: &str, path: &str) -> String {
        format!("{package}/{path}")
    }

    pub(crate) fn blob(&self, package: &str, path: &str) -> Option<&Vec<u8>> {
        self.layer_bytes.get(&Self::blob_key(package, path))
    }

    pub(crate) fn set_blob(&mut self, package: &str, path: &str, bytes: Vec<u8>) {
        self.layer_bytes.insert(Self::blob_key(package, path), bytes);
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

/// 一次性把一套图合成出来：按 `(包, seed, 模式)` 挑图，再把缺的层字节从引擎取回来。
///
/// 返回 `(成品, 还缺哪些层)`：缺的层由调用方去取、取回来再调一次
/// （这样 UI 线程不必等网络，取一张画一张）。
pub(crate) fn compose(
    cache: &AvatarCache,
    package: &str,
    seed: &str,
    mode: ColorMode,
    size: u32,
) -> Option<(AvatarImage, Vec<Picked>)> {
    let info = cache.package(package)?;
    let picked = pick_all(package, seed, &info.format, &info.layers, mode)?;
    let missing: Vec<&Picked> = picked.iter().filter(|p| cache.blob(package, &p.path).is_none()).collect();
    if !missing.is_empty() {
        return None;
    }
    let canvas = stack(cache, package, &picked, SOURCE_SIDE)?;
    let scaled = if size == SOURCE_SIDE { canvas } else { resize(&canvas, size) };
    Some((AvatarImage { side: scaled.width(), rgba: Arc::new(scaled) }, picked))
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
        let bytes = cache.blob(package, &layer.path)?;
        let img = image::load_from_memory(bytes).ok()?.to_rgba8();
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

/// 最近邻 + 面积平均的缩小（只缩不放）。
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

/// 取一套图：清单 + 缺的层字节。同步地用 tokio 句柄跑（调用点都在后台任务里）。
pub(crate) async fn fetch_package(
    client: &MediaClient,
    cache: &mut AvatarCache,
    package: &str,
) -> Result<Option<PackageInfo>, nous_engine::media::MediaError> {
    if cache.asked(package) {
        return Ok(cache.package(package).cloned());
    }
    let listing = client.listing(package).await?;
    let info = if listing.declared && !listing.layers.is_empty() {
        Some(PackageInfo {
            format: listing.format.clone(),
            layers: listing.layers.clone(),
            colors: listing.colors.clone(),
        })
    } else {
        None
    };
    cache.set_package(package, info.clone());
    Ok(info)
}

/// 把一套图缺的层取回来（逐层，取到就写缓存）。
pub(crate) async fn fetch_layers(
    client: &MediaClient,
    cache: &mut AvatarCache,
    package: &str,
    picked: &[Picked],
) -> Result<(), nous_engine::media::MediaError> {
    for layer in picked {
        if cache.blob(package, &layer.path).is_some() {
            continue;
        }
        let image = client
            .bytes(package, &layer.layer, layer.color.as_deref(), &layer.path.rsplit('/').next().unwrap_or(""), None)
            .await?;
        cache.set_blob(package, &layer.path, image.bytes);
    }
    Ok(())
}

// ── 设置页 ─────────────────────────────────────────────────────────────

/// 显示的几档尺寸（显示 px, 取源 px）。源 = 显示 × 2（DPR 2）：
/// 会话行 28 → 56、列表/标题栏 40 → 80、设置页预览 128 → 256、大头像 220 → 440。
/// 图层原图 512，所以这几档都不用放大。
pub(crate) const INBOX: (u32, u32) = (28, 56);
pub(crate) const ROW: (u32, u32) = (40, 80);
pub(crate) const PREVIEW: (u32, u32) = (128, 256);
pub(crate) const HERO: (u32, u32) = (220, 440);

/// 挑出「设置页该显示的那一套」：清单齐了就按公式挑，人工挑选改过的层再覆盖上去。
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

/// 做一张成品：挑图 → 叠图 → 缩到 `size`。任何一层没缓存就回 `None`
/// （调用方负责先把字节取回来）。
pub(crate) fn hero_image(
    cache: &AvatarCache,
    package: &str,
    seed: &str,
    mode: ColorMode,
    picks: Option<&[Picked]>,
    size: u32,
) -> Option<RgbaImage> {
    let picked = match picks {
        Some(picked) => picked.to_vec(),
        None => {
            let info = cache.package(package)?;
            pick_all(package, seed, &info.format, &info.layers, mode)?
        }
    };
    if picked.iter().any(|p| cache.blob(package, &p.path).is_none()) {
        return None;
    }
    let canvas = stack(cache, package, &picked, SOURCE_SIDE)?;
    Some(resize(&canvas, size))
}

/// 一个尺寸档的成品图（已缓存就回 `Ok`，在飞就回 `Pending`）。
pub(crate) fn cell(cache: &AvatarCache, key: &AvatarKey) -> AvatarCell {
    cache.finished(key).cloned().unwrap_or(AvatarCell::Pending)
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

    fn stacking_paints_in_array_order() {
        let mut cache = AvatarCache::default();
        cache.set_package(
            "p",
            Some(PackageInfo {
                format: "png".into(),
                layers: vec![layer("body", &[], 1), layer("mouth", &[], 1)],
                colors: vec![],
            }),
        );
        let picked = pick_all("p", "s", "png", &cache.package("p").unwrap().layers, ColorMode::Whole).unwrap();
        cache.set_blob("p", &picked[0].path, solid([255, 0, 0, 255]));
        cache.set_blob("p", &picked[1].path, solid([0, 0, 255, 255]));
        let img = stack(&cache, "p", &picked, 4).unwrap();
        // 后一层不透明 → 整张是后一层的颜色。
        assert_eq!(img.get_pixel(0, 0).0, [0, 0, 255, 255]);
    }

    fn transparent_pixels_do_not_eat_the_layer_below() {
        let mut cache = AvatarCache::default();
        cache.set_package(
            "p",
            Some(PackageInfo {
                format: "png".into(),
                layers: vec![layer("body", &[], 1), layer("mouth", &[], 1)],
                colors: vec![],
            }),
        );
        let picked = pick_all("p", "s", "png", &cache.package("p").unwrap().layers, ColorMode::Whole).unwrap();
        cache.set_blob("p", &picked[0].path, solid([255, 0, 0, 255]));
        cache.set_blob("p", &picked[1].path, solid([0, 0, 0, 0]));
        let img = stack(&cache, "p", &picked, 4).unwrap();
        assert_eq!(img.get_pixel(0, 0).0, [255, 0, 0, 255]);
    }

    fn half_transparent_over_opaque_is_a_blend() {
        let mut cache = AvatarCache::default();
        cache.set_package(
            "p",
            Some(PackageInfo {
                format: "png".into(),
                layers: vec![layer("body", &[], 1), layer("mouth", &[], 1)],
                colors: vec![],
            }),
        );
        let picked = pick_all("p", "s", "png", &cache.package("p").unwrap().layers, ColorMode::Whole).unwrap();
        cache.set_blob("p", &picked[0].path, solid([0, 0, 0, 255]));
        cache.set_blob("p", &picked[1].path, solid([255, 255, 255, 128]));
        let img = stack(&cache, "p", &picked, 4).unwrap();
        let px = img.get_pixel(0, 0).0;
        assert!(px[0] > 120 && px[0] < 135, "半透明白压黑 ≈ 128，实际 {px:?}");
        assert_eq!(px[3], 255);
    }

    fn compose_refuses_until_every_layer_is_cached() {
        let mut cache = AvatarCache::default();
        cache.set_package(
            "p",
            Some(PackageInfo {
                format: "png".into(),
                layers: vec![layer("body", &[], 1)],
                colors: vec![],
            }),
        );
        assert!(compose(&cache, "p", "s", ColorMode::Whole, 8).is_none(), "一层都没缓存");
        let picked = pick_all("p", "s", "png", &cache.package("p").unwrap().layers, ColorMode::Whole).unwrap();
        cache.set_blob("p", &picked[0].path, solid([1, 2, 3, 255]));
        let (img, _) = compose(&cache, "p", "s", ColorMode::Whole, 8).expect("齐了就合成");
        assert_eq!((img.side, img.rgba.width(), img.rgba.height()), (8, 8, 8));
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
        let frame = &render.frames()[0];
        let bytes: &[u8] = frame.as_bytes();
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
        let manual = preview_layers(&cache, "p", "s", ColorMode::Whole, &[(0, 1, Some("blue".into()))]).unwrap();
        assert_eq!((manual[0].index, manual[0].color.as_deref()), (1, Some("blue")));
        assert_eq!(manual[0].path, "body/blue/0001.png");
        assert_eq!(manual[1], auto[1], "没点过的层照公式走");
    }

    fn self_check_runs_the_real_formula() {
        let (passed, total) = self_check();
        assert_eq!(total, 8);
        assert_eq!(passed, total, "金矢量与公式不一致：{} / {}", passed, total);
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
        // 套装 id：存短名（robots），对表时两种写法都认。
        let mut prefs = AvatarPrefs::default();
        prefs.choose_set("robohash-cats");
        let all = vec!["robohash-robots".to_string(), "robohash-cats".to_string()];
        assert_eq!(prefs.set_id(&all), "robohash-cats");
    }

    fn design_string_is_the_copyable_form() {
        let picked = vec![
            Picked { layer: "body".into(), color: Some("pink".into()), index: 2, path: "body/pink/0002.png".into() },
            Picked { layer: "fur".into(), color: None, index: 5, path: "fur/0005.png".into() },
        ];
        assert_eq!(AvatarCache::design("set1", &picked), "set1 body:pink#2 fur:5");
    }

    /// 一条 `#[test]` 入口：GPUI 的 `#[test]` 宏展开很深，一个模块里挂十条就撞上
    /// 默认递归上限（真撞过：`recursion limit reached while expanding #[test]`）。
    /// 十条判据各自是普通函数，这里按名逐个跑 —— 失败信息仍带原来的断言文案。
    // 写全路径：本模块 `use super::*` 把 gpui 的 `test` 宏也带进来了，
    // 它展开又回写 `#[test]`，于是自己展开自己 → 递归上限（真撞过）。
    #[::core::prelude::v1::test]
    fn avatar_units() {
        stacking_paints_in_array_order();
        transparent_pixels_do_not_eat_the_layer_below();
        half_transparent_over_opaque_is_a_blend();
        compose_refuses_until_every_layer_is_cached();
        resize_shrinks_to_the_requested_square();
        render_image_swaps_to_bgra();
        manual_picks_override_only_their_layer();
        self_check_runs_the_real_formula();
        prefs_default_and_round_trip();
        design_string_is_the_copyable_form();
    }
}
