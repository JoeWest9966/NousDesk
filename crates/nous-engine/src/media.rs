//! 元素库包素材（`/v1/elements/{kind}/{id}/media*`）的哑客户端 + 挑图公式 v2。
//!
//! 三层（与 `wire.md`「包素材与挑图公式」逐字对应）：
//!
//! - **清单**：`GET /v1/elements/packages/{id}/media` → 层表与形状数（挑图的输入）。
//! - **取图**：`…/media/{layer}/{name}`（无配色）或 `…/media/{layer}/{color}/{name}`。
//! - **公式**：`pick_all` 逐层挑一张 —— 与引擎 `element-core::media::pick` 同一套金矢量，
//!   两边对不上就是漂移（见本文件 `tests::GOLDEN`）。
//!
//! 公式为什么在客户端而不是引擎端点：头像一屏几十个，一次 GET 拿一套图名就够；
//! 挑图是**纯函数**，进网络只会把「缓存了旧图」和「公式变了」混成同一个 bug。
//!
//! 不在这一层做的：把图层合成成一张图（那是 UI 的事，`nousdesk` 里做，见 `decisions.md`）。

use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use url::Url;

/// 挑图公式版本（与引擎 `PICK_VERSION` 必须相等）。
pub const PICK_VERSION: u32 = 2;

/// 有配色的套怎么配色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorMode {
    /// 整张一个配色（对齐 robohash.org 的 `assemble(color=…)`）。
    Whole,
    /// 每层各自一个配色。
    Layer,
}

/// `GET …/{id}/media` 的回包（只读我们认识的字段，其余原样不动）。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MediaListing {
    pub id: String,
    #[serde(default)]
    pub declared: bool,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub colors: Vec<String>,
    #[serde(default)]
    pub layers: Vec<MediaLayer>,
    #[serde(default)]
    pub consistent: bool,
    #[serde(default)]
    pub items: Vec<MediaItem>,
    #[serde(default)]
    pub pick: MediaPick,
}

/// 一层：名字 + 每组配色的形状数。`shapes.color is None` = 不分配色的套。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MediaLayer {
    pub name: String,
    #[serde(default)]
    pub shapes: Vec<ShapeCount>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ShapeCount {
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub count: u32,
}

/// 清单里的一条（`name` 是相对路径：`mouth/blue/0007.png`）。
#[derive(Debug, Clone, Deserialize)]
pub struct MediaItem {
    pub name: String,
    #[serde(default)]
    pub bytes: usize,
    #[serde(default)]
    pub etag: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MediaPick {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub modes: Vec<String>,
}

/// 挑出来的一层：`path` 与清单里的 `MediaItem::name` 同一形状，直接拼 URL / 当缓存键。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picked {
    pub layer: String,
    pub color: Option<String>,
    pub index: u32,
    pub path: String,
}

/// 一张图的字节（`etag` 来自回包头，做条件请求用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaImage {
    pub bytes: Vec<u8>,
    pub etag: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("网络：{0}")]
    Http(#[from] reqwest::Error),
    #[error("URL 拼不出来：{0}")]
    Url(#[from] url::ParseError),
    #[error("内核 {status}：{message}")]
    Engine { status: u16, message: String },
    #[error("JSON 不像话：{0}")]
    Json(#[from] serde_json::Error),
}

/// 挑图公式：`(包 id, seed, 层表, 模式)` → 每层一张图。任何一个输入不成立就回 `None`
/// （**不猜**第一张）—— 与引擎 `media::pick_all` 逐字节一致。
pub fn pick_all(
    package: &str,
    seed: &str,
    format: &str,
    layers: &[MediaLayer],
    mode: ColorMode,
) -> Option<Vec<Picked>> {
    let package = package.trim();
    if package.is_empty() || layers.is_empty() || format.is_empty() {
        return None;
    }
    let avatar = digest(package, seed, None);
    let mut picked = Vec::with_capacity(layers.len());
    for layer in layers {
        let head = digest(package, seed, Some(&layer.name));
        let colors: Vec<&str> = layer.shapes.iter().filter_map(|s| s.color.as_deref()).collect();
        let color = if colors.is_empty() {
            None
        } else {
            let source = match mode {
                ColorMode::Whole => &avatar,
                ColorMode::Layer => &head,
            };
            Some(colors[(slot(source) % colors.len() as u64) as usize].to_string())
        };
        if colors.is_empty() && layer.shapes.len() != 1 {
            return None;
        }
        let count = layer
            .shapes
            .iter()
            .find(|s| s.color.as_deref() == color.as_deref())
            .map(|s| s.count)
            .filter(|count| *count > 0)?;
        let index = (u64::from_be_bytes(head[8..16].try_into().expect("形状槽")) % count as u64) as u32;
        let path = match &color {
            Some(color) => format!("{}/{color}/{index:04}.{format}", layer.name),
            None => format!("{}/{index:04}.{format}", layer.name),
        };
        picked.push(Picked { layer: layer.name.clone(), color, index, path });
    }
    Some(picked)
}

fn digest(package: &str, seed: &str, layer: Option<&str>) -> [u8; 32] {
    let mut material = Vec::with_capacity(package.len() + seed.len() + 2 + layer.map_or(0, str::len));
    material.extend_from_slice(package.as_bytes());
    material.push(0);
    material.extend_from_slice(seed.as_bytes());
    if let Some(layer) = layer {
        material.push(0);
        material.extend_from_slice(layer.as_bytes());
    }
    Sha256::digest(&material).into()
}

fn slot(head: &[u8; 32]) -> u64 {
    u64::from_be_bytes(head[..8].try_into().expect("前 8 字节"))
}

/// 取图的 URL 段（拼 `base` 用）：`v1/elements/packages/{id}/media/{layer}/[{color}/]{name}`。
pub fn media_path(package: &str, layer: &str, color: Option<&str>, name: &str) -> String {
    match color {
        Some(color) => format!("v1/elements/packages/{package}/media/{layer}/{color}/{name}"),
        None => format!("v1/elements/packages/{package}/media/{layer}/{name}"),
    }
}

/// 客户端路径表：三条媒体路由（与 `CLIENT_PATHS` 合流，供路由自检）。
pub const MEDIA_PATHS: &[(&str, &str)] = &[
    ("GET", "v1/elements/packages/{package}/media"),
    ("GET", "v1/elements/packages/{package}/media/{layer}/{name}"),
    ("GET", "v1/elements/packages/{package}/media/{layer}/{color}/{name}"),
];

/// 清单路径：`v1/elements/packages/{id}/media`。
pub fn listing_path(package: &str) -> String {
    format!("v1/elements/packages/{package}/media")
}

/// 往引擎取素材。与 `PinClient` 同一个 token 注入点（`crate::auth`），不自己拼 `Bearer`。
#[derive(Debug, Clone)]
pub struct MediaClient {
    http: reqwest::Client,
    base: Url,
}

impl MediaClient {
    pub fn new(base: Url, token: Option<&str>) -> Result<Self, MediaError> {
        let headers = crate::auth::headers(token).map_err(|message| MediaError::Engine {
            status: 400,
            message,
        })?;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .default_headers(headers)
            .build()?;
        Ok(Self { http, base })
    }

    fn url(&self, path: &str) -> Result<Url, MediaError> {
        Ok(self.base.join(path)?)
    }

    /// 一个包的素材清单（挑图的输入）。
    pub async fn listing(&self, package: &str) -> Result<MediaListing, MediaError> {
        let response = self.http.get(self.url(&listing_path(package))?).send().await?;
        let status = response.status();
        let text = response.text().await?;
        if !status.is_success() {
            return Err(MediaError::Engine { status: status.as_u16(), message: text.chars().take(200).collect() });
        }
        Ok(serde_json::from_str(&text)?)
    }

    /// 一张图的字节。`If-None-Match` 命中时回 `(空字节, 旧 etag)` —— 调用方拿它当「没变」。
    pub async fn bytes(
        &self,
        package: &str,
        layer: &str,
        color: Option<&str>,
        name: &str,
        etag: Option<&str>,
    ) -> Result<MediaImage, MediaError> {
        let mut request = self.http.get(self.url(&media_path(package, layer, color, name))?);
        if let Some(etag) = etag {
            request = request.header("if-none-match", etag);
        }
        let response = request.send().await?;
        let status = response.status();
        let etag = response
            .headers()
            .get("etag")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        if status == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(MediaImage { bytes: Vec::new(), etag });
        }
        let bytes = response.bytes().await?.to_vec();
        if !status.is_success() {
            return Err(MediaError::Engine {
                status: status.as_u16(),
                message: String::from_utf8_lossy(&bytes).chars().take(200).collect(),
            });
        }
        Ok(MediaImage { bytes, etag })
    }
}

/// 金矢量：`(包 id, seed, 模式, 层名, 配色表, 形状数) -> (配色, 形状序号)`。
///
/// 与引擎 `element-core::media::pick::GOLDEN` 逐条相等（改一条两边都得改）。
/// 生成命令见 `crates/Element/Core/src/media.rs` 的同名常量。
pub const GOLDEN: [(&str, &str, ColorMode, &str, &[&str], u32, Option<&str>, u32); 8] = [
    ("robohash-robots", "sess-1", ColorMode::Whole, "body", ROBOTS_COLORS, 10, Some("red"), 2),
    ("robohash-robots", "sess-1", ColorMode::Layer, "body", ROBOTS_COLORS, 10, Some("blue"), 2),
    ("robohash-robots", "sess-2", ColorMode::Whole, "mouth", ROBOTS_COLORS, 10, Some("blue"), 4),
    ("robohash-robots", "会话-中文", ColorMode::Layer, "eyes", ROBOTS_COLORS, 10, Some("pink"), 9),
    ("robohash-cats", "sess-1", ColorMode::Whole, "fur", &[], 10, None, 6),
    ("robohash-cats", "sess-1", ColorMode::Whole, "eyes", &[], 15, None, 9),
    ("robohash-humans", "sess-1", ColorMode::Whole, "top", &[], 365, None, 348),
    ("robohash-robots", "sess-1", ColorMode::Whole, "body", ROBOTS_COLORS, 1, Some("red"), 0),
];

/// set1 的十个配色（与元素仓的包 JSON 逐字一致）。
pub const ROBOTS_COLORS: &[&str] =
    &["blue", "brown", "green", "grey", "orange", "pink", "purple", "red", "white", "yellow"];

/// 金矢量（给 UI 的自检徽章用）：与公式实现共用同一份 `GOLDEN`。
pub fn golden_vectors() -> &'static [(&'static str, &'static str, ColorMode, &'static str, &'static [&'static str], u32, Option<&'static str>, u32)] {
    &GOLDEN
}


#[cfg(test)]
mod tests {
    use super::*;


    fn layer(name: &str, colors: &[&str], count: u32) -> MediaLayer {
        MediaLayer {
            name: name.to_string(),
            shapes: if colors.is_empty() {
                vec![ShapeCount { color: None, count }]
            } else {
                colors.iter().map(|c| ShapeCount { color: Some((*c).to_string()), count }).collect()
            },
        }
    }

    #[test]
    fn the_pick_formula_matches_the_engine_golden_vectors() {
        for (package, seed, mode, layer_name, colors, count, color, index) in GOLDEN {
            let layers = [layer(layer_name, colors, count)];
            let picked = pick_all(package, seed, "png", &layers, mode).expect("挑得出");
            assert_eq!(picked.len(), 1);
            assert_eq!(picked[0].index, index, "{package}/{seed}/{mode:?}/{layer_name}");
            assert_eq!(picked[0].color.as_deref(), color);
            let path = match picked[0].color.as_deref() {
                Some(color) => format!("{layer_name}/{color}/{index:04}.png"),
                None => format!("{layer_name}/{index:04}.png"),
            };
            assert_eq!(picked[0].path, path);
        }
    }

    #[test]
    fn switching_the_color_mode_keeps_the_shape() {
        let layers = [layer("mouth", ROBOTS_COLORS, 10)];
        let whole = pick_all("robohash-robots", "sess-1", "png", &layers, ColorMode::Whole).unwrap();
        let per_layer = pick_all("robohash-robots", "sess-1", "png", &layers, ColorMode::Layer).unwrap();
        assert_eq!(whole[0].index, per_layer[0].index, "形状槽只认 H_layer[8..16]");
        assert_ne!(whole[0].color, per_layer[0].color, "整张同色与逐层配色是两口取值");
    }

    #[test]
    fn pick_is_stable_and_refuses_impossible_inputs() {
        let layers = [layer("body", ROBOTS_COLORS, 10), layer("mouth", ROBOTS_COLORS, 10)];
        let once = pick_all("robohash-robots", "sess-1", "png", &layers, ColorMode::Whole);
        for _ in 0..8 {
            assert_eq!(pick_all("robohash-robots", "sess-1", "png", &layers, ColorMode::Whole), once);
        }
        assert_eq!(pick_all("", "sess-1", "png", &layers, ColorMode::Whole), None);
        assert_eq!(pick_all("robohash-robots", "sess-1", "png", &[], ColorMode::Whole), None);
        assert_eq!(pick_all("robohash-robots", "sess-1", "", &layers, ColorMode::Whole), None);
        let empty = [layer("body", &[], 0)];
        assert_eq!(pick_all("robohash-robots", "sess-1", "png", &empty, ColorMode::Whole), None);
    }

    #[test]
    fn media_urls_are_one_shape() {
        assert_eq!(listing_path("robohash-robots"), "v1/elements/packages/robohash-robots/media");
        assert_eq!(
            media_path("robohash-robots", "mouth", Some("blue"), "0007.png"),
            "v1/elements/packages/robohash-robots/media/mouth/blue/0007.png"
        );
        assert_eq!(
            media_path("robohash-cats", "fur", None, "0003.png"),
            "v1/elements/packages/robohash-cats/media/fur/0003.png"
        );
    }
}