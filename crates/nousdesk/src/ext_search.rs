//! 资源页的**全文搜索**（Desk#70）：客户端拉正文 + etag 缓存 + 混排命中行。
//!
//! 票面/决定：`demo/ext-search/preview.html` 的 **A 混排**，`decisions.md`
//! 「2026-12-05 · 扩展全文搜索」。
//!
//! ## 为什么在客户端
//!
//! 三段的正文来自**既有**端点（`GET /v1/{kind}/files` + `GET /v1/{kind}/file`），
//! 不新开搜索端点：`CLIENT_PATHS` / `dead_paths.rs` 的 `ENGINE_ROUTES` / `routes.json`
//! 一行都不动（全用既有端点）。N 还小（扩展 6~7 条、skills/prompts 几十条），
//! 一趟并发拉回正文就是秒级；词法（空格 AND、大小写、空态文案）改了就发版，不必重编内核。
//!
//! ## 分家
//!
//! 这个文件**只有纯逻辑 + 一个拉取函数**，不画一个像素：
//!
//! | 这里 | `resources.rs` |
//! | --- | --- |
//! | [`tokens`] / [`file_hits`] / [`highlight`] | 列表行下的预览行、详情里的高亮 |
//! | [`BodyIndex`]（缓存 / 进度 / 取消） | 搜索框下面的「读正文… N/M」+ 进度条 + 取消 |
//! | [`merge_rows`]（混排，保持原顺序） | `visible_*` 过滤链尾部 |
//! | [`empty_text`]（空态那句话） | 列表的空态 |
//!
//! 分开的另一个原因：`resources.rs` 有并发票（Desk#67/#68）在改，正文索引放这里，
//! 接线尽量薄，减少冲突面。
//!
//! ## 口径（票面钉死）
//!
//! - 空格 = AND：**每个词都要命中同一行**（不是同一个文件）；大小写不敏感；不默认正则。
//! - 只搜可见条目：调用方传进来的名字来自 `visible_*`，垃圾站 / 被筛掉的不在清单里。
//! - `files` 端点自己跳过的（点开头、>512KB）搜不到 —— 那是引擎侧的同一件事实，不另说一套。
//! - 命中行选**行号最小**的那条；多文件命中时预览第一个文件，其余附在行下。
//! - 取消不是故障：回浏览态、不弹错，下次输入再拉。

use std::collections::HashMap;

use nous_engine::EngineClient;

/// 一条条目（一个扩展 / 一个技能 / 一条提示词）的正文缓存。
///
/// `etag` 是 `file` 端点回的内容 sha256 —— 本来写回时当 `base` 用，这里顺手当缓存锚：
/// 写端点回的新 etag 直接换掉，不主动重校验（写的人就是本页）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitBody {
    pub files: HashMap<String, CachedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedFile {
    pub text: String,
    pub etag: String,
}

/// 一个文件里的一行命中。`line` 从 1 起（跟代码页的行号一致）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineHit {
    pub line: u32,
    pub text: String,
}

/// 一个文件的所有命中行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHits {
    pub path: String,
    pub hits: Vec<LineHit>,
}

/// 一条条目的命中：按「主文件优先、其余按路径」排好的文件列表。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitHits {
    pub files: Vec<FileHits>,
}

impl UnitHits {
    /// 这一条一共命中几处（列表行尾那个「N 处命中」）。
    pub fn total(&self) -> usize {
        self.files.iter().map(|f| f.hits.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// 预览行：第一个文件的第一处命中（行号最小的那条）。
    pub fn first(&self) -> Option<(&str, &LineHit)> {
        let f = self.files.first()?;
        let h = f.hits.first()?;
        Some((f.path.as_str(), h))
    }

    /// 除第一个文件外还有哪些文件命中（「还有 K 个文件命中：…」）。
    pub fn more_files(&self) -> Vec<&str> {
        self.files.iter().skip(1).map(|f| f.path.as_str()).collect()
    }
}

/// 除第一个文件外还有哪些文件命中（「还有 K 个文件命中：…」）。
pub fn more_files_text(paths: &[&str]) -> String {
    const SHOWN: usize = 3;
    let head: Vec<&str> = paths.iter().take(SHOWN).copied().collect();
    let mut out = format!("还有 {} 个文件命中：{}", paths.len(), head.join("、"));
    if paths.len() > SHOWN {
        out.push('…');
    }
    out
}

/// 搜索词 → 词表。空格（含全角空格）切词、去空、转小写。
///
/// 空输入 = 没有词：调用方据此判断「未输入」，别拿 `contains("")` 当命中（那会全中）。
pub fn tokens(q: &str) -> Vec<String> {
    q.split_whitespace()
        .filter(|t| !t.is_empty())
        .map(|t| t.to_lowercase())
        .collect()
}

/// 这一行是不是「名字 / 摘要」命中：**每个词都出现在这几栏里**（空格 = AND）。
///
/// 跟正文命中同一套词法 —— 否则「盘满 跳过」在名字里只算「包含整个串」，
/// 用户会看到「正文能搜到、名字搜不到」这种自相矛盾的结果。
pub fn name_hit(parts: &[&str], toks: &[String]) -> bool {
    if toks.is_empty() {
        return false;
    }
    let hay = parts.join(" ").to_lowercase();
    toks.iter().all(|t| hay.contains(t.as_str()))
}

/// 一行是不是命中：**每个词都在这一行里**（空格 = AND）。
fn line_matches(line: &str, toks: &[String]) -> bool {
    let low = line.to_lowercase();
    toks.iter().all(|t| low.contains(t.as_str()))
}

/// 一份正文里的命中行。词表为空 = 没有命中（空查询不该把整份正文都算命中）。
pub fn file_hits(text: &str, toks: &[String]) -> Vec<LineHit> {
    if toks.is_empty() {
        return Vec::new();
    }
    text.lines()
        .enumerate()
        .filter(|(_, line)| line_matches(line, toks))
        .map(|(i, line)| LineHit {
            line: i as u32 + 1,
            text: line.trim_end_matches('\r').to_string(),
        })
        .collect()
}

/// 一条条目的全部命中。文件顺序 = **主文件优先、清单垫后、其余按路径** ——
/// 预览该是 `index.js:12`，不是碰巧 `HashMap` 先吐出来的 `nous.json`。
pub fn unit_hits(body: &UnitBody, toks: &[String]) -> UnitHits {
    let mut paths: Vec<&String> = body.files.keys().collect();
    paths.sort_by_key(|p| (is_meta_file(p), p.as_str().to_string()));
    let files = paths
        .into_iter()
        .filter_map(|path| {
            let hits = file_hits(&body.files[path].text, toks);
            (!hits.is_empty()).then(|| FileHits { path: path.clone(), hits })
        })
        .collect();
    UnitHits { files }
}

/// 清单类文件垫后（跟 `ResourceFiles::ordered` 同一口径，别在客户端再发明一套）。
fn is_meta_file(path: &str) -> bool {
    path.ends_with("nous.json") || path.ends_with(".gitkeep")
}

/// 一次拉取的进度。`done` 数的是**条目**（不是文件）—— 用户看到的是「读正文… 3/7 条」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pull {
    done: usize,
    total: usize,
    generation: u64,
}

/// 一段（技能 / 提示词 / 扩展）的正文索引。
///
/// 每段一份，互不影响：切段不重拉另一段，也不拿另一段的缓存凑数。
#[derive(Debug, Clone, Default)]
pub struct BodyIndex {
    units: HashMap<String, UnitBody>,
    /// 拉过但没拉到的名字（404 / 网络错）。不再反复重拉 —— 每次输入都重试一遍
    /// 等于把 404 变成用户看不见的循环；刷新（`clear`）才重来。
    failed: std::collections::HashSet<String>,
    pulling: Option<Pull>,
    /// 拉取代号：取消 / 重新开始都会涨，旧任务回来对不上就丢掉（不写缓存、不改进度）。
    generation: u64,
}

impl BodyIndex {
    /// 这些可见条目里还缺哪些正文（缺的才拉，已有的吃缓存，拉失败过的不再问）。
    pub fn missing(&self, visible: &[String]) -> Vec<String> {
        visible
            .iter()
            .filter(|n| !self.units.contains_key(*n) && !self.failed.contains(*n))
            .cloned()
            .collect()
    }

    /// 需要拉一次吗？可见清单空着就不用（没东西可搜，不算「没拉齐」）。
    pub fn needs_pull(&self, visible: &[String]) -> bool {
        !self.missing(visible).is_empty()
    }

    /// 能不能**断言**「搜过了没有」：缓存里已经有东西、而且不再缺任何一条。
    ///
    /// 清单还没到（可见集合是空的）时不能这么说 —— 那会把「还没读」说成「读过了没有」，
    /// 空态那句「已经扫过 N 条」就成了假话。
    pub fn scanned_all(&self, visible: &[String]) -> bool {
        self.scanned() > 0 && !self.needs_pull(visible)
    }

    /// 这一条拉不到（404 / 网络错）：记下来，别每次都重问。
    pub fn mark_failed(&mut self, name: &str) {
        self.failed.insert(name.to_string());
    }

    /// 开始一趟拉取，返回这一趟的代号（进度 / 取消都认它）。
    pub fn begin_pull(&mut self, total: usize) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.pulling = Some(Pull { done: 0, total, generation: self.generation });
        self.generation
    }

    /// 这一趟还算数吗（取消了 / 又开了新的一趟 = 不算）。
    pub fn is_current(&self, generation: u64) -> bool {
        self.pulling.is_some_and(|p| p.generation == generation) && self.generation == generation
    }

    /// 又读完一条。`done` 只增不减，且不超过 `total`。
    pub fn progress(&mut self, generation: u64, done: usize) {
        if let Some(p) = self.pulling.as_mut()
            && p.generation == generation
        {
            p.done = done.min(p.total);
        }
    }

    /// 这一趟结束（拉齐 / 全部失败都算结束）：进度条消失。
    pub fn end_pull(&mut self) {
        self.pulling = None;
    }

    /// 取消：进度条立刻消失、回浏览态。**不是错误**，不写 `err`，下次输入再拉。
    pub fn cancel_pull(&mut self) {
        self.pulling = None;
        // 涨代号：还在飞的请求回来也对不上，不会把半截缓存写进来。
        self.generation = self.generation.wrapping_add(1);
    }

    /// 搜索框下面那一行：「读正文… 3/7」。没在拉就是 `None`（不画进度条）。
    pub fn progress_text(&self) -> Option<String> {
        let p = self.pulling?;
        Some(format!("读正文… {}/{}", p.done, p.total))
    }

    /// 进度条的填充比例（0..=1）。没在拉 = 0。
    pub fn progress_ratio(&self) -> f32 {
        match self.pulling {
            Some(p) if p.total > 0 => p.done as f32 / p.total as f32,
            _ => 0.0,
        }
    }

    /// 存一条的正文。空正文也存 —— 「拉过但确实没有文件」跟「还没拉」是两件事。
    pub fn put(&mut self, name: String, body: UnitBody) {
        self.units.insert(name, body);
    }

    pub fn cached(&self, name: &str) -> Option<&UnitBody> {
        self.units.get(name)
    }

    /// 已经扫过几条正文（空态那句「已经扫过 N 条」）。
    pub fn scanned(&self) -> usize {
        self.units.len()
    }

    /// 扫过的文件总数（空态那句「M 个文件」）。
    pub fn files_scanned(&self) -> usize {
        self.units.values().map(|b| b.files.len()).sum()
    }

    /// 某一条的命中。没缓存 = `None`（不知道，不是「没有命中」）。
    pub fn hits(&self, name: &str, toks: &[String]) -> Option<UnitHits> {
        self.units.get(name).map(|b| unit_hits(b, toks))
    }

    /// 写回之后顺手改缓存：`etag` 拿到就换掉这一条正文，拿不到就把整条丢掉
    /// （下次搜索重拉 —— 宁多一次 HTTP，也不留一份「可能是旧内容」的索引）。
    pub fn after_write(&mut self, name: &str, path: &str, text: &str, etag: Option<&str>) {
        let Some(etag) = etag else {
            self.units.remove(name);
            return;
        };
        if let Some(unit) = self.units.get_mut(name) {
            unit.files.insert(
                path.to_string(),
                CachedFile { text: text.to_string(), etag: etag.to_string() },
            );
        }
    }

    /// 整段失效（刷新 / 发布之后）：下次输入重拉一遍。
    pub fn clear(&mut self) {
        self.units.clear();
        self.failed.clear();
        self.pulling = None;
        self.generation = self.generation.wrapping_add(1);
    }
}

/// 一行在搜索结果里的身份：只有名字 / 摘要命中，还是有正文命中（后者带预览）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowHit {
    /// 名字 / 摘要命中、正文没有 —— 照现状显示，标「名字命中」。
    NameOnly,
    /// 正文命中：行下加预览 + 「N 处命中」。
    Body(UnitHits),
}

/// 混排（A 方案）：**原顺序不动**，只给命中的行挂预览，不命中的行丢掉。
///
/// `base` 是过滤链（`visible_*`）算出来的原顺序，`probe` 回答「这一行名字命中了没 /
/// 正文命中在哪」。两条都不命中的行直接丢掉 —— 搜索就是搜索，不是加一层装饰。
///
/// ## 排序口径（票面钉死，评审 D3）
///
/// **不打乱排序，保持列表原本的顺序** —— 不是「按名字重排」，也不是「正文命中提前」：
///
/// - 技能 / 提示词那两段 `base` 恰好是名字序（`visible_skills` / `visible_prompts`
///   自己 `sort_by(name)`），所以那里看起来像 name 排序；
/// - 扩展那一段的原序是**仓序**（仓库 → 内置 → 变体 → 归档，见 `ext_rows`），
///   不是字母序。在这里再排一次就等于把仓序打乱 —— 那正是票面禁止的。
///
/// 所以这个函数对 `base` 只做「留 / 丢」，一个 `sort` 都没有；要改顺序只能改 `base`
/// 的生产者（`visible_*` / `ext_rows`），不在这里偷偷排。
/// 为什么不把正文命中的排前面：列表顺序是用户认得的，搜一次就重排等于每次搜索都要
/// 重新找位置；预览行已经足够说明「为什么它在」。
pub fn merge_rows<T, F>(base: Vec<T>, probe: F) -> Vec<(T, RowHit)>
where
    F: Fn(&T) -> (bool, Option<UnitHits>),
{
    base.into_iter()
        .filter_map(|row| {
            let (name_hit, body) = probe(&row);
            match body.filter(|h| !h.is_empty()) {
                Some(hits) => Some((row, RowHit::Body(hits))),
                None if name_hit => Some((row, RowHit::NameOnly)),
                None => None,
            }
        })
        .collect()
}

/// 空态那两句话：**「不是没搜」** —— 跟「还没输入」必须长得不一样。
///
/// 返回 `(head, why)`：head 说「哪儿都没有这个词」，why 说「扫过多少」。
pub fn empty_text(q: &str, units: usize, files: usize) -> (String, String) {
    let head = format!("名字、摘要、正文里都没有「{}」", q.trim());
    let why = if units == 0 {
        "不是没搜 —— 这一段没有可搜的条目".to_string()
    } else {
        format!("不是没搜 —— 已经扫过 {units} 条的 {files} 个文件，就是不在这")
    };
    (head, why)
}

/// 把一行按命中词切成「没命中 / 命中」的段，给渲染层拼高亮用。
///
/// 段拼回去**等于原文**（不丢字、不改大小写）。多个词 / 重叠命中合并成一段，
/// 按出现位置排序 —— 高亮是给人看的，不是给词表看的。
pub fn highlight(text: &str, toks: &[String]) -> Vec<(String, bool)> {
    if toks.is_empty() || text.is_empty() {
        return vec![(text.to_string(), false)];
    }
    // 逐字符的小写展开：`to_lowercase` 可能一变多（İ），所以记「这一小段属于哪个原字符」。
    let mut units: Vec<(usize, usize, char)> = Vec::new();
    for (at, ch) in text.char_indices() {
        let end = at + ch.len_utf8();
        for low in ch.to_lowercase() {
            units.push((at, end, low));
        }
    }
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for tok in toks {
        let pat: Vec<char> = tok.chars().flat_map(|c| c.to_lowercase()).collect();
        if pat.is_empty() {
            continue;
        }
        for start in 0..units.len().saturating_sub(pat.len() - 1) {
            let hit = pat
                .iter()
                .enumerate()
                .all(|(k, c)| units.get(start + k).is_some_and(|u| u.2 == *c));
            if hit {
                spans.push((units[start].0, units[start + pat.len() - 1].1));
            }
        }
    }
    if spans.is_empty() {
        return vec![(text.to_string(), false)];
    }
    spans.sort();
    // 合并重叠 / 相接的段：`正则` 与 `则表` 同时命中时不该切成四段。
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (s, e) in spans {
        match merged.last_mut() {
            Some(last) if s <= last.1 => last.1 = last.1.max(e),
            _ => merged.push((s, e)),
        }
    }
    let mut out = Vec::with_capacity(merged.len() * 2 + 1);
    let mut at = 0;
    for (s, e) in merged {
        if s > at {
            out.push((text[at..s].to_string(), false));
        }
        out.push((text[s..e].to_string(), true));
        at = e;
    }
    if at < text.len() {
        out.push((text[at..].to_string(), false));
    }
    out
}

/// 拉一段里缺的正文：对每条 `files` → 对列出的小文本文件 `file`，**并发限流 4**。
///
/// `on_done(name, Some(body))` = 读到了；`on_done(name, None)` = 这条读不到（404 / 网络错），
/// 调用方据此 `mark_failed`，下次不再反复问。
///
/// 这是唯一碰网络的地方，也是唯一需要 `EngineClient` 的地方；调用方（`resources.rs`）
/// 负责把结果塞进 [`BodyIndex`]、推进度、以及检查 [`BodyIndex::is_current`]。
pub async fn pull_bodies(
    engine: &EngineClient,
    kind: &str,
    names: &[String],
    mut on_done: impl FnMut(&str, Option<UnitBody>),
) {
    use futures_util::StreamExt as _;

    let bodies = futures_util::stream::iter(names.iter().cloned())
        .map(|name| {
            let engine = engine.clone();
            let kind = kind.to_string();
            async move {
                let list = match engine.resource_file_list(&kind, &name).await {
                    Ok(list) => list,
                    Err(e) => {
                        log::warn!("读正文：{kind}/{name} 列不出文件（{e}）");
                        return (name, None);
                    }
                };
                let paths: Vec<String> = list
                    .ordered()
                    .into_iter()
                    .map(|f| f.path.clone())
                    .collect();
                let mut body = UnitBody::default();
                // 单条内部也限流 4：一条扩展可能有几十个文件。
                let unit_name = name.clone();
                let mut files = futures_util::stream::iter(paths)
                    .map(move |path| {
                        let engine = engine.clone();
                        let (kind, unit_name) = (kind.clone(), unit_name.clone());
                        async move {
                            let f = engine.resource_file_read(&kind, &unit_name, &path).await.ok()?;
                            Some((path, CachedFile { text: f.text, etag: f.etag }))
                        }
                    })
                    .buffer_unordered(4);
                while let Some(Some((path, file))) = files.next().await {
                    body.files.insert(path, file);
                }
                (name, Some(body))
            }
        })
        .buffer_unordered(4);

    futures_util::pin_mut!(bodies);
    while let Some((name, body)) = bodies.next().await {
        on_done(&name, body);
    }
}

#[cfg(test)]
mod tests {
    // 真正的用例在 `ext_search_tests.rs`（跟 `resources_tests.rs` 同一套位置），
    // 这里只钉两件纯数学的事，免得那边漏掉。
    use super::*;

    #[test]
    fn 进度比例夹在零到一之间() {
        let mut idx = BodyIndex::default();
        assert_eq!(idx.progress_ratio(), 0.0);
        let g = idx.begin_pull(4);
        idx.progress(g, 2);
        assert_eq!(idx.progress_ratio(), 0.5);
        idx.progress(g, 99);
        assert_eq!(idx.progress_ratio(), 1.0, "不许超过 total");
    }

    #[test]
    fn 取消之后旧任务写不进缓存() {
        let mut idx = BodyIndex::default();
        let g = idx.begin_pull(3);
        assert!(idx.is_current(g));
        idx.cancel_pull();
        assert!(!idx.is_current(g), "取消后旧的一趟回来对不上代号");
        let g2 = idx.begin_pull(3);
        assert!(idx.is_current(g2));
        assert!(!idx.is_current(g), "新一代也不认旧代号");
    }

    #[test]
    fn 空查询不算命中() {
        assert!(file_hits("任意正文", &[]).is_empty());
    }
}
