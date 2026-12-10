//! 上游追踪的哑客户端（内核 `nous_repo` 的 `/v1/repos/skills/upstream*` + `sources`）。
//!
//! 两件事把它和别的仓区分开：
//!
//! 1. **只挂 `skills`**。内核那条 `upstream()` 对不是 skills 的仓直接 400 —— 所以这里的
//!    `REPO` 是常量，不是参数。提示词 / 扩展没有这套，别为它们写出第二份。
//! 2. **一次只做一件事**。`refresh`（拉镜像）/ `pin`（认这一版）/ `sync`（认最新）/
//!    `check`（问远端）是四个端，客户端不许把任何一个悄悄合并进另一个：
//!    「打开页面就顺手刷新」= 用户没同意就联网。
//!
//! 存储（`decisions.md` 2026-12-03）：全部住在技能私库 ——
//! `sources.json` 在仓根、每条的脚标写进它自己的 `nous.json`、镜像在 `data/upstream/`。
//! 客户端**不另存一份订阅表**；这里只做 HTTP 翻译，没有本地状态。

use std::collections::HashMap;
use std::time::Duration;

use serde::Deserialize;
use url::Url;

#[derive(Debug, thiserror::Error)]
pub enum UpstreamError {
    #[error("网络：{0}")]
    Http(#[from] reqwest::Error),
    #[error("URL 拼不起来：{0}")]
    Url(#[from] url::ParseError),
    #[error("内核回 {status}：{message}")]
    Engine { status: u16, message: String },
    /// #104：`POST …/pin` 400 BadTag —— 引擎把现有 tag 清单一起回了，
    /// 确认层就地展示。`message` 是内核那句人话，`tags` 是清单原文。
    #[error("tag 不对：{message}")]
    BadTag {
        message: String,
        tags: Vec<Tag>,
    },
}

#[derive(Debug, Clone, Deserialize)]
pub struct Sources {
    /// `sources.json` 的 `v`。内核写 1；老文件缺这个键时按 1 兜底，不整份失败。
    #[serde(default = "one")]
    pub v: u32,
    #[serde(default)]
    pub sources: Vec<Source>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

fn one() -> u32 {
    1
}

/// 一条订阅。`version` 是「认的 commit」（`sources.json` 里那一行），
/// 它和「镜像 HEAD」「远端 HEAD」是三件事，不许合并成一个「版本」。
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct Source {
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// #104：钉的是哪个门面版本（tag 名）。可选键：老文件没有、新文件没钉 tag 都不写。
    /// 锚仍然是 [`SourceVersion::commit`] —— 上游删 tag / 改指向时锚还在退路就在。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<SourceVersion>,
    /// #30：订阅时内核顺手取的 owner 头像锚（本地缓存路径或 owner 名）。可选键，
    /// 老客户端忽略；客户端取图仍走 `upstream/avatar`（内核代理，字节缓存）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// #103 → Desk#33：这条订阅用的凭证包 id（元素库里 `kind:"credential"` 那种包）。
    /// 缺省 = 匿名（老数据不迁移）。**只发包 id，不收值** —— 值的家在内核的
    /// `data/credentials.json`，订阅页不造第二个填 token 的框。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct SourceVersion {
    pub commit: String,
    #[serde(default)]
    pub at: String,
}

impl Source {
    /// 加一条订阅时用：只给引擎真正需要的四样，`version` 留空（首拉基线由引擎写）。
    /// `credential` 缺省 = 匿名（`None`）；要引用凭证包时用 [`Source::with_credential`]。
    pub fn new(name: impl Into<String>, url: impl Into<String>, branch: Option<&str>, prefix: Option<&str>) -> Self {
        Self {
            name: name.into(),
            url: url.into(),
            branch: branch.filter(|s| !s.trim().is_empty()).map(str::to_string),
            prefix: prefix.filter(|s| !s.trim().is_empty()).map(str::to_string),
            tag: None,
            version: None,
            avatar: None,
            credential: None,
            extra: HashMap::new(),
        }
    }

    /// 引用一个凭证包（`sources.json` 那行落 `credential: <pkg-id>`）。
    /// 空 / 纯空白当匿名（不写这个键）—— 下拉里选「匿名」就是它。
    pub fn with_credential(mut self, pkg: Option<&str>) -> Self {
        self.credential = pkg
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        self
    }
}

/// 概览的一行（`GET …/upstream` 的 `sources[]`）：三个版本 + 两个布尔 + 体积。
#[derive(Debug, Clone, Deserialize)]
pub struct UpstreamStatus {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub prefix: Option<String>,
    /// #30：这条订阅的 owner 头像锚（内核写入，可缺）。客户端不拿它当取图地址
    /// —— 字节一律走 `upstream/avatar`；这里只是「订阅时已落盘」的标记与透传。
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub version: Option<SourceVersion>,
    /// `ready` / `missing`。`missing` = 还没 clone 过（不是错误）。
    #[serde(default)]
    pub mirror: String,
    #[serde(default)]
    pub mirror_head: Option<String>,
    /// 认的 commit（内核把 `version.commit` 摊平成 `pinned`）。
    #[serde(default)]
    pub pinned: Option<String>,
    /// 远端 HEAD ≠ 认的。
    #[serde(default)]
    pub newer: bool,
    /// 镜像 ≠ 认的（refresh 过还没 pin），或镜像工作树脏。
    #[serde(default)]
    pub drift: bool,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub entries: usize,
    #[serde(default)]
    pub check: Option<CheckCache>,
    /// #102：这条订阅的远端是不是已经死了。镜像还在也照常 `dead:true` ——
    /// 死的是「远端更新」，不是本地库存（`tree` / `adopt` 照旧能走）。
    /// 老内核不回这个键 = 没死。
    #[serde(default)]
    pub dead: bool,
    /// `repo-gone` / `auth-failed` / `unreachable` / `moved`。**按字符串透传**：
    /// 内核以后多一档，老客户端只当未知原因显示，不崩、也不猜。
    #[serde(default)]
    pub dead_reason: Option<String>,
    /// #105 → Desk#35：这条订阅上游的协议判定（`MIT` / `Apache-2.0` / `GPL-3.0` / … /
    /// `custom` / `none`）。**按值透传，客户端不猜**：`null`（老数据没判过）和
    /// 缺键（旧内核）都是 `None`，确认层靠「字段有没有」决定显不显示这一行。
    #[serde(default)]
    pub license: Option<String>,
    /// 有协议文件时的文件名（`LICENSE` / `COPYING` / …）；`license:"none"` 时必然是
    /// `None`，没判过也没键。
    #[serde(default)]
    pub license_file: Option<String>,
    /// #104 → Desk#34：门面版本 = 钉的 tag（没 tag / 老内核 → `None`）。**按值透传**，
    /// 胶囊只画它 + `cur_sha`；没这一对键就是「胶囊不显示、一切照旧」。
    #[serde(default)]
    pub cur: Option<String>,
    /// #104：锚 = 钉的 commit（与老字段 `pinned` 同一件事，两边都认）。
    #[serde(default)]
    pub cur_sha: Option<String>,
    /// #104：镜像 tag 清单里最新的那个 tag（没 tag / 没镜像 / 老内核 → `None`）。
    #[serde(default)]
    pub latest: Option<String>,
    #[serde(default)]
    pub latest_sha: Option<String>,
    /// #104：认的这一版后面还有几个 tag（0 = 最新 / 算不出来）。老内核缺键 = 0。
    #[serde(default)]
    pub behind: u64,
    /// #104：钉的 tag 已不在上游 tag 清单里（上游删了 / 改了名）。锚还在。
    #[serde(default)]
    pub tag_orphan: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CheckCache {
    pub head: String,
    #[serde(default)]
    pub at: String,
}

/// `POST /v1/repos/skills/upstream` 系列的 tag 清单（内核 #104）。
#[derive(Debug, Clone, Deserialize)]
pub struct Tag {
    #[serde(default)]
    pub t: String,
    #[serde(default)]
    pub sha: String,
    /// 作者日期（`creatordate:short`，镜像里现查才有；`ls-remote` 不给 → `None`）。
    #[serde(default)]
    pub date: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `GET …/upstream/:id/tags` 的回包：tag 清单 + 镜像状态（没镜像不是错误 → 空数组）。
#[derive(Debug, Clone, Deserialize)]
pub struct TagList {
    #[serde(default)]
    pub mirror: String,
    #[serde(default)]
    pub mirror_head: Option<String>,
    #[serde(default)]
    pub tags: Vec<Tag>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `GET …/upstream/:id/check` 的回包（内核 #104）：轻量探测最新 tag，只查不拉。
/// `unreachable:true` = 出网失败，只影响这一次探测，不在这一条腿上判死。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct VersionCheck {
    #[serde(default)]
    pub latest: Option<String>,
    #[serde(default)]
    pub latest_sha: Option<String>,
    /// 认的这一版后面还有几个 tag（0 = 最新 / 算不出来）。
    #[serde(default)]
    pub behind: u64,
    #[serde(default)]
    pub checked_at: String,
    #[serde(default)]
    pub unreachable: Option<bool>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `POST /v1/repos/skills/upstream` 的整份回包。`errors[]` 是**逐源的**失败，不该让整页打不开。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpstreamOverview {
    #[serde(default)]
    pub sources: Vec<UpstreamStatus>,
    #[serde(default)]
    pub errors: Vec<UpstreamErrorRow>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpstreamErrorRow {
    /// 内核这条键叫 `source`（早先的文档写 `name`）；两个都收，别让逐源错误
    /// 因为键名对不上而丢了名字。
    #[serde(default, alias = "source")]
    pub name: String,
    #[serde(default)]
    pub error: String,
    /// #102：这一次失败属于哪一类（`repo-gone` / `auth-failed` / `unreachable`）。
    /// 老内核没有这个键 —— 缺了 = 原因不明，不等于「没死」。
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TreeItem {
    pub path: String,
    #[serde(default)]
    pub sha: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub size: usize,
}

/// `GET …/upstream/tree?name=&path=` 的回包：清单 + #38/内核#106 的导入历史
/// （老引擎没这个键 = 空历史，确认层少一行，零打扰）。
#[derive(Debug, Clone, Deserialize)]
pub struct Tree {
    #[serde(default)]
    pub items: Vec<TreeItem>,
    /// 这条技能（`path`）的导入历史，最近在前；空数组 = 没导过。
    /// 账本在内核 `data/adopt_history.json`（不进用户技能仓），`removed_at` 补在
    /// purge（真删除）时。**按值透传，客户端不猜**：日期字符串原样交给确认层。
    #[serde(default)]
    pub history: Vec<AdoptHistoryRow>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// tree 回包 `history[]` 的一行（内核 `AdoptRecord` 原样）。
#[derive(Debug, Clone, Deserialize)]
pub struct AdoptHistoryRow {
    #[serde(default)]
    pub skill: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub sha: String,
    #[serde(default)]
    pub adopted_at: String,
    /// 删除（purge）时补；还在仓里就是 `None`。归档不算删。
    #[serde(default)]
    pub removed_at: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `GET …/upstream/file`：单文件正文。
#[derive(Debug, Clone, Deserialize)]
pub struct UpstreamFile {
    pub path: String,
    #[serde(default)]
    pub text: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `GET …/upstream/files` 的一行：`state` 只有 `same` / `diff` / `missing`。
#[derive(Debug, Clone, Deserialize)]
pub struct ComparedFile {
    pub path: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub size: usize,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Compared {
    /// 内核回的是 `{files: [...]}`（`upstream/files` 的 `compare`）。名字照它，
    /// 不在客户端把字段改叫 `items` —— 那会让 wire 和类型对不上，查起来很费劲。
    #[serde(default, alias = "items")]
    pub files: Vec<ComparedFile>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// Desk#75 → 内核#125：`GET …/upstream/diff` 里 ref 的解析结果（`{"ref":…,"sha":…}`）。
/// 内核的键叫 `ref`（Rust 关键字），字段名 `reference` + `rename` —— 不改线上的键。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DiffRef {
    #[serde(default, rename = "ref")]
    pub reference: String,
    #[serde(default)]
    pub sha: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// diff 的总数：`{files, added, deleted}`。**客户端不自己加和** —— 内核给什么用什么，
/// 截断（`truncated`）时 `files` 仍是总数（列出来的才是前 500 条）。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DiffSummary {
    #[serde(default)]
    pub files: usize,
    #[serde(default)]
    pub added: u64,
    #[serde(default)]
    pub deleted: u64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// diff 的一行：`state ∈ added|deleted|modified|renamed`（renamed 带 `from_path`）。
/// 二进制行 `binary:true` 且**不带行数** —— 所以 `added/deleted` 是 `Option`：
/// `None` 是「内核没给（二进制）」，不是页面上要写成 0 的 0。
#[derive(Debug, Clone, Deserialize)]
pub struct DiffFile {
    pub path: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub added: Option<u64>,
    #[serde(default)]
    pub deleted: Option<u64>,
    #[serde(default)]
    pub binary: bool,
    /// 只有 `state:"renamed"` 才有。
    #[serde(default)]
    pub from_path: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `GET …/upstream/diff?name=&from=&to=` 的整份回包（内核只读镜像、不出网）。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DiffReport {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub from: DiffRef,
    #[serde(default)]
    pub to: DiffRef,
    #[serde(default)]
    pub summary: DiffSummary,
    #[serde(default)]
    pub files: Vec<DiffFile>,
    /// 内核截到 500 条时置 true；确认层据此在清单底部加一行「只列了前 500 个改动文件」。
    #[serde(default)]
    pub truncated: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `POST …/upstream/{refresh,pin,sync}` 的回包都是 `{head}`（pin 还回 `commit`）。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct HeadReceipt {
    #[serde(default)]
    pub head: Option<String>,
    #[serde(default)]
    pub commit: Option<String>,
    /// #104：pin 新形状 —— 锚（= commit）。
    #[serde(default)]
    pub pin: Option<String>,
    /// #104：这次钉上的门面 tag（没对上 tag 就没有）。
    #[serde(default)]
    pub tag: Option<String>,
    /// #104：钉版本序号（每次真的钉成功 +1；重放同一 `requestId` 不涨）。
    #[serde(default)]
    pub version: Option<u64>,
    /// #104：这次真的把镜像 checkout 过去了（已在目标 commit 上就是 false）。
    #[serde(default)]
    pub checked_out: Option<bool>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// #104：`BadTag` 错误回包里带的现有 tag 清单（400 时引擎就地回给客户端展示）。
/// 从 `UpstreamError::Engine` 的 `message` 里解不出来 —— 清单在 body 的 `tags` 键里。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct BadTagList {
    #[serde(default)]
    pub tags: Vec<Tag>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `POST …/upstream/check`：逐源的远端 HEAD。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Checks {
    #[serde(default)]
    pub checks: Vec<CheckCache>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `POST …/upstream/preview`：**订之前先看货**。不订阅、不写 `sources.json`、不留镜像。
#[derive(Debug, Clone, Deserialize)]
pub struct Preview {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub head: String,
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub entries: usize,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub homes: Vec<PreviewHome>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PreviewHome {
    #[serde(default)]
    pub home: String,
    #[serde(default)]
    pub files: usize,
    #[serde(default)]
    pub bytes: u64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `POST …/upstream/purge` 的回包：删掉镜像目录之后还剩什么。
/// `removed=false` 也是成功（本来就没镜像），别把它当失败。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PurgeResult {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub removed: bool,
    #[serde(default)]
    pub bytes: u64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `GET …/upstream/states` 的一行：**逐条**技能的上游状态。
///
/// 这是列表行挂 chip 的唯一依据。「源有新提交」不等于「这条变了」——
/// 用户看到 3 个 chip 里 2 个是误报，就不再信任何 chip。
#[derive(Debug, Clone, Deserialize)]
pub struct SkillState {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub path: String,
    /// 本地 vs 镜像里那一版：`same` / `drift` / `unknown`。
    #[serde(default)]
    pub local: String,
    /// 本地 vs 远端最新：`changed` / `same` / `unknown`。
    #[serde(default)]
    pub remote: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct States {
    #[serde(default)]
    pub skills: Vec<SkillState>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `POST …/upstream/adopt`：导入并追踪（写 `upstream` 脚标）。
#[derive(Debug, Clone, Deserialize)]
pub struct AdoptResult {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub foot: Option<String>,
    /// #38/内核#106：正文里按词边界引用的同仓邻居，`present` = 用户仓里已有一条同名
    /// 目录。**只报不代做**，批量导入由客户端逐条走这条腿（引擎没有批量端点）。
    /// `copy` 不扫（`neighbors:[]`）；老引擎没这个键 = 空，不打扰。
    #[serde(default)]
    pub neighbors: Vec<AdoptNeighbor>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// adopt 回包 `neighbors[]` 的一行。
#[derive(Debug, Clone, Deserialize)]
pub struct AdoptNeighbor {
    #[serde(default)]
    pub skill: String,
    #[serde(default)]
    pub present: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 上游只挂这一个仓。写成常量而不是参数：别的仓在引擎里就是 400。
pub const REPO: &str = "skills";

// 路径一个常量一条：字面量就是引擎的路由模板（`dead_paths` 的源码扫描靠它对账），
// 不要把 `/v1/repos/{repo}/...` 拼成两截 —— 那种「模板套模板」扫不出真路径。
const SOURCES_PATH: &str = "v1/repos/skills/sources";
const OVERVIEW_PATH: &str = "v1/repos/skills/upstream";
const UPSTREAM_ROOT: &str = "v1/repos/skills/upstream";
const CHECK_PATH: &str = "v1/repos/skills/upstream/check";
const TREE_PATH: &str = "v1/repos/skills/upstream/tree";
const FILE_PATH: &str = "v1/repos/skills/upstream/file";
const FILES_PATH: &str = "v1/repos/skills/upstream/files";
const DIFF_PATH: &str = "v1/repos/skills/upstream/diff";
const PREVIEW_PATH: &str = "v1/repos/skills/upstream/preview";
const PURGE_PATH: &str = "v1/repos/skills/upstream/purge";
const STATES_PATH: &str = "v1/repos/skills/upstream/states";
const AVATAR_PATH: &str = "v1/repos/skills/upstream/avatar";

#[derive(Debug, Clone)]
pub struct UpstreamClient {
    http: reqwest::Client,
    /// 会碰 git 的那几条（`refresh` / `sync` / `check`）：内核要 clone/fetch/ls-remote，
    /// 私有仓库还要认证，10 秒的读超时根本不够（会先于内核给出结论就断开）。
    slow: reqwest::Client,
    base: Url,
}

impl UpstreamClient {
    pub fn new(base: &str, timeout: Duration) -> Result<Self, UpstreamError> {
        Self::with_token(base, timeout, None)
    }

    /// token 只从 `NOUS_DESK_TOKEN` / token 文件拿；配置里那颗由 `crate::auth` 传。
    pub fn with_token(
        base: &str,
        timeout: Duration,
        token: Option<&str>,
    ) -> Result<Self, UpstreamError> {
        let mut url = Url::parse(base)?;
        if !url.path().ends_with('/') {
            url.set_path(&format!("{}/", url.path()));
        }
        let headers = crate::auth::headers(token).map_err(|message| UpstreamError::Engine {
            status: 400,
            message,
        })?;
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .default_headers(headers.clone())
            .build()?;
        let slow = reqwest::Client::builder()
            .timeout(crate::client::GIT_CALL_TIMEOUT)
            .default_headers(headers)
            .build()?;
        Ok(Self { http, slow, base: url })
    }

    fn url(&self, path: &str) -> Result<Url, UpstreamError> {
        Ok(self.base.join(path.trim_start_matches('/'))?)
    }

    async fn json<T: serde::de::DeserializeOwned>(
        &self,
        resp: reqwest::Response,
    ) -> Result<T, UpstreamError> {
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            // #104：pin 的 400 BadTag 带 `tags` 键（现有清单）—— 挑成专门变体，
            // 确认层靠它就地展示，不用从 `message` 文本里猜。
            // 判据是「body 里真有 `tags` 键」：BadTagList 满是 default 字段，
            // 光解析成功区分不了普通 400（名字不合法那种）。
            let has_tags_key = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| v.get("tags").cloned());
            if status.as_u16() == 400
                && let Some(serde_json::Value::Array(tags)) = has_tags_key
                && !tags.is_empty()
            {
                let list = serde_json::from_str::<BadTagList>(&text).ok();
                if let Some(list) = list {
                    return Err(UpstreamError::BadTag {
                        message: list
                            .tag
                            .map(|t| format!("tag「{t}」不在或不对"))
                            .unwrap_or_else(|| "tag 不对".into()),
                        tags: list.tags,
                    });
                }
            }
            let message = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_owned))
                .unwrap_or_else(|| text.chars().take(200).collect());
            return Err(UpstreamError::Engine {
                status: status.as_u16(),
                message,
            });
        }
        serde_json::from_str(&text).map_err(|e| UpstreamError::Engine {
            status: status.as_u16(),
            message: format!("JSON 不像话：{e}"),
        })
    }

    /// 和 [`Self::json`] 一样，但**不做** pin 的 `BadTag` 挑拣：非 2xx 一律
    /// [`UpstreamError::Engine`]（body 里的 `error` 当人话）。
    /// 用于 `diff` —— 那条腿不就地重选 tag，400 的 tag 清单对确认层没用。
    async fn json_plain<T: serde::de::DeserializeOwned>(
        &self,
        resp: reqwest::Response,
    ) -> Result<T, UpstreamError> {
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            let message = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_owned))
                .unwrap_or_else(|| text.chars().take(200).collect());
            return Err(UpstreamError::Engine {
                status: status.as_u16(),
                message,
            });
        }
        serde_json::from_str(&text).map_err(|e| UpstreamError::Engine {
            status: status.as_u16(),
            message: format!("JSON 不像话：{e}"),
        })
    }

    /// `GET /v1/repos/skills/sources`：订阅表原文（含 `v`）。
    pub async fn sources(&self) -> Result<Sources, UpstreamError> {
        let resp = self
            .http
            .get(self.url(SOURCES_PATH)?)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `POST /v1/repos/skills/sources`：**整份替换**订阅表（内核不做增量合并）。
    ///
    /// 所以调用方必须给全表 —— 只给一条会把其它订阅删掉。这是内核的语义，不是我们的选择。
    pub async fn write_sources(&self, sources: &[Source]) -> Result<Sources, UpstreamError> {
        let body = serde_json::json!({ "sources": sources });
        let resp = self
            .http
            .post(self.url(SOURCES_PATH)?)
            .json(&body)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `GET /v1/repos/skills/upstream`：概览。**只读盘，不联网**（远端 HEAD 靠 `check`）。
    pub async fn overview(&self) -> Result<UpstreamOverview, UpstreamError> {
        let resp = self
            .http
            .get(self.url(OVERVIEW_PATH)?)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `POST …/upstream/refresh`：拉镜像（`clone --depth=1` + 稀疏检出）。显式动作。
    pub async fn refresh(&self, name: &str) -> Result<HeadReceipt, UpstreamError> {
        self.post_head("refresh", serde_json::json!({ "name": name }))
            .await
    }

    /// `POST …/upstream/pin`：认这一版 —— 日常唯一写 `version` 的入口。
    /// `commit` 缺省 = 钉在当前镜像 HEAD。
    pub async fn pin(&self, name: &str, commit: Option<&str>) -> Result<HeadReceipt, UpstreamError> {
        let mut body = serde_json::json!({ "name": name });
        if let Some(commit) = commit {
            body["commit"] = serde_json::Value::String(commit.to_string());
        }
        self.post_head("pin", body).await
    }

    /// #104 → Desk#34：完整 pin —— `pin` 任意 tag/commit + `tag` 门面 + `requestId` 幂等锚。
    /// 内核语义：`pin` 是锚（tag 名也认，镜像里现解）；`tag` 必须在镜像 tag 清单里且
    /// 指向这个 commit，不在 → 400 带现有清单（[`UpstreamError::BadTag`]）。
    pub async fn pin_version(
        &self,
        name: &str,
        pin: Option<&str>,
        tag: Option<&str>,
        request_id: Option<&str>,
    ) -> Result<HeadReceipt, UpstreamError> {
        let mut body = serde_json::json!({ "name": name });
        if let Some(pin) = pin {
            body["pin"] = serde_json::Value::String(pin.to_string());
        }
        if let Some(tag) = tag {
            body["tag"] = serde_json::Value::String(tag.to_string());
        }
        if let Some(rid) = request_id {
            body["requestId"] = serde_json::Value::String(rid.to_string());
        }
        self.post_head("pin", body).await
    }

    /// #104 → Desk#34：`GET …/upstream/:id/tags` —— 镜像里 `git tag` 现查。
    /// 没镜像 / 没 tag → 空数组，不是错误。
    pub async fn tags(&self, name: &str) -> Result<TagList, UpstreamError> {
        let resp = self
            .slow
            .get(self.url(&format!("{UPSTREAM_ROOT}/{name}/tags"))?)
            .send()
            .await?;
        self.json(resp).await
    }

    /// #104 → Desk#34：`GET …/upstream/:id/check` —— 轻量探测最新 tag
    /// （`ls-remote`，只查不拉、不落盘）。出网失败回 `unreachable:true`，不判死。
    pub async fn check_latest(&self, name: &str) -> Result<VersionCheck, UpstreamError> {
        let resp = self
            .slow
            .get(self.url(&format!("{UPSTREAM_ROOT}/{name}/check"))?)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `POST …/upstream/check`：问远端 HEAD（只写检查缓存，不动镜像、不动 `version`）。
    pub async fn check(&self, name: Option<&str>) -> Result<Checks, UpstreamError> {
        let mut body = serde_json::json!({});
        if let Some(name) = name {
            body["name"] = serde_json::Value::String(name.to_string());
        }
        let resp = self
            .slow
            .post(self.url(CHECK_PATH)?)
            .json(&body)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `POST …/upstream/sync`：refresh + 认最新，一步两件事（所以要显式按钮）。
    pub async fn sync(&self, name: &str) -> Result<HeadReceipt, UpstreamError> {
        self.post_head("sync", serde_json::json!({ "name": name }))
            .await
    }

    /// `POST …/upstream/purge`：删镜像目录（`data/upstream/<name>`）。
    /// **不动订阅表、不动已导入技能** —— 名字还在表里才删得掉，所以调用顺序是
    /// 「先 purge，再写表」。源不在表里回 404（和 pin 同款语义）。
    pub async fn purge(&self, name: &str) -> Result<PurgeResult, UpstreamError> {
        let resp = self
            .http
            .post(self.url(PURGE_PATH)?)
            .json(&serde_json::json!({ "name": name }))
            .send()
            .await?;
        self.json(resp).await
    }

    /// `GET …/upstream/tree?name=&path=`：镜像里某个子目录的清单。
    pub async fn tree(&self, name: &str, path: &str) -> Result<Tree, UpstreamError> {
        let resp = self
            .http
            .get(self.url(TREE_PATH)?)
            .query(&[("name", name), ("path", path)])
            .send()
            .await?;
        self.json(resp).await
    }

    /// `GET …/upstream/file?name=&path=`：镜像里一个文件的正文。
    pub async fn file(&self, name: &str, path: &str) -> Result<UpstreamFile, UpstreamError> {
        let resp = self
            .http
            .get(self.url(FILE_PATH)?)
            .query(&[("name", name), ("path", path)])
            .send()
            .await?;
        self.json(resp).await
    }

    /// Desk#75 → 内核#125：`GET …/upstream/diff?name=&from=&to=` —— 两个版本之间的
    /// 文件级增删改 + 行数。**纯只读、不出网**（只读 `data/upstream/<name>/` 那份镜像）。
    /// `to` 缺省 = 镜像当前 HEAD（引擎自己解，客户端不补这个键）。
    ///
    /// 400（ref 解析不出来）/ 404（镜像不在）都走普通 [`UpstreamError::Engine`]
    /// —— 即便 body 里带 tag 清单也不挑成 `BadTag`：那是 pin 的语义，diff 不做就地重选。
    pub async fn diff(
        &self,
        name: &str,
        from: &str,
        to: Option<&str>,
    ) -> Result<DiffReport, UpstreamError> {
        let mut url = self.url(DIFF_PATH)?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("name", name).append_pair("from", from);
            if let Some(to) = to.filter(|t| !t.trim().is_empty()) {
                q.append_pair("to", to);
            }
        }
        let resp = self.http.get(url).send().await?;
        self.json_plain(resp).await
    }

    /// `GET …/upstream/states`：**一次问完所有导入过的技能**。列表行的 chip 读它 ——
    /// 一条一条打 `files` 的话，39 条技能就是 39 个请求。
    pub async fn states(&self) -> Result<States, UpstreamError> {
        let resp = self.http.get(self.url(STATES_PATH)?).send().await?;
        self.json(resp).await
    }

    /// `GET …/upstream/files?name=&path=`：本地这条 vs 上游同一个 home 的逐文件三态。
    pub async fn files(&self, name: &str, path: &str) -> Result<Compared, UpstreamError> {
        let resp = self
            .http
            .get(self.url(FILES_PATH)?)
            .query(&[("name", name), ("path", path)])
            .send()
            .await?;
        self.json(resp).await
    }

    /// `POST …/upstream/preview`：订之前先看货。**不订阅、不写仓、不留盘。**
    pub async fn preview(
        &self,
        url: &str,
        branch: Option<&str>,
        prefix: Option<&str>,
    ) -> Result<Preview, UpstreamError> {
        let mut body = serde_json::json!({ "url": url });
        if let Some(branch) = branch {
            body["branch"] = serde_json::Value::String(branch.to_string());
        }
        if let Some(prefix) = prefix {
            body["prefix"] = serde_json::Value::String(prefix.to_string());
        }
        let resp = self
            .http
            .post(self.url(PREVIEW_PATH)?)
            .json(&body)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `POST …/upstream/copy`：抄一次（写 `copiedFrom`，不写 `upstream` 脚标 —— 以后不比差异）。
    pub async fn copy(
        &self,
        name: &str,
        path: &str,
        to: Option<&str>,
    ) -> Result<AdoptResult, UpstreamError> {
        self.post_result("copy", name, path, to).await
    }

    /// `POST …/upstream/adopt`：导入并追踪（写 `upstream: "<源>/<路径>@<sha>"`）。
    pub async fn adopt(
        &self,
        name: &str,
        path: &str,
        to: Option<&str>,
    ) -> Result<AdoptResult, UpstreamError> {
        self.post_result("adopt", name, path, to).await
    }

    /// `GET …/upstream/avatar?owner=`：内核代理缓存兑底 —— 有缓存回缓存，没有就去
    /// GitHub 取（固定模板 `github.com/<owner>.png`，防 SSRF 在内核侧）。回 `image/png`
    /// 字节流。客户端**不解析**，只搬运：解码不了落首字母方块是 UI 层的事。
    pub async fn avatar(&self, owner: &str) -> Result<Vec<u8>, UpstreamError> {
        let resp = self
            .http
            .get(self.url(AVATAR_PATH)?)
            .query(&[("owner", owner)])
            .send()
            .await?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        if !status.is_success() {
            let message = serde_json::from_slice::<serde_json::Value>(&bytes)
                .ok()
                .and_then(|v| {
                    v.get("error").and_then(|e| e.as_str()).map(str::to_owned)
                })
                .unwrap_or_else(|| {
                    String::from_utf8_lossy(&bytes).chars().take(200).collect()
                });
            return Err(UpstreamError::Engine {
                status: status.as_u16(),
                message,
            });
        }
        Ok(bytes.to_vec())
    }

    async fn post_head(
        &self,
        op: &str,
        body: serde_json::Value,
    ) -> Result<HeadReceipt, UpstreamError> {
        // refresh / sync 都要 clone / fetch：慢客户端。
        let resp = self
            .slow
            .post(self.url(&format!("{UPSTREAM_ROOT}/{op}"))?)
            .json(&body)
            .send()
            .await?;
        self.json(resp).await
    }

    async fn post_result(
        &self,
        op: &str,
        name: &str,
        path: &str,
        to: Option<&str>,
    ) -> Result<AdoptResult, UpstreamError> {
        let mut body = serde_json::json!({ "name": name, "path": path });
        if let Some(to) = to {
            body["to"] = serde_json::Value::String(to.to_string());
        }
        let resp = self
            .http
            .post(self.url(&format!("{UPSTREAM_ROOT}/{op}"))?)
            .json(&body)
            .send()
            .await?;
        self.json(resp).await
    }
}

/// `UpstreamClient` 会发出的路径模板。Desk 的路由自检（`dead_paths.rs`）要把它算进去。
pub const UPSTREAM_PATHS: &[(&str, &str)] = &[
    ("GET", "v1/repos/skills/sources"),
    ("POST", "v1/repos/skills/sources"),
    ("GET", "v1/repos/skills/upstream"),
    ("POST", "v1/repos/skills/upstream/refresh"),
    ("POST", "v1/repos/skills/upstream/pin"),
    ("POST", "v1/repos/skills/upstream/check"),
    ("POST", "v1/repos/skills/upstream/sync"),
    ("GET", "v1/repos/skills/upstream/tree"),
    ("GET", "v1/repos/skills/upstream/file"),
    ("GET", "v1/repos/skills/upstream/files"),
    ("POST", "v1/repos/skills/upstream/preview"),
    ("GET", "v1/repos/skills/upstream/states"),
    ("GET", "v1/repos/skills/upstream/avatar"),
    ("POST", "v1/repos/skills/upstream/copy"),
    ("POST", "v1/repos/skills/upstream/adopt"),
    ("POST", "v1/repos/skills/upstream/purge"),
    // #104 → Desk#34：tags 现查 / 轻量 check（只查不拉）。Desk 只消费不新开。
    ("GET", "v1/repos/skills/upstream/{id}/tags"),
    ("GET", "v1/repos/skills/upstream/{id}/check"),
    // Desk#75 → 内核#125：版本之间的 diff（只读镜像）。Desk 只消费不新开。
    ("GET", "v1/repos/skills/upstream/diff"),
];

pub fn upstream_paths() -> &'static [(&'static str, &'static str)] {
    UPSTREAM_PATHS
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;

    #[test]
    fn 概览缺字段也能解析_errors_是逐源的() {
        let raw = r#"{
            "sources":[{"name":"mattpocock","url":"https://github.com/mattpocock/skills",
                        "branch":"main","prefixed":null,"version":{"commit":"7f3a1c2","at":"2026-11-12"},
                        "mirror":"ready","mirror_head":"7f3a1c2","pinned":"7f3a1c2",
                        "newer":true,"drift":false,"bytes":1200,"entries":8,
                        "check":{"head":"9b04de1","at":"2026-11-28"}}],
            "errors":[{"name":"superpowers","error":"拉不下来"}]
        }"#;
        let parsed: UpstreamOverview = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.sources.len(), 1);
        let row = &parsed.sources[0];
        assert_eq!(row.name, "mattpocock");
        assert_eq!(row.pinned.as_deref(), Some("7f3a1c2"));
        assert!(row.newer && !row.drift);
        assert_eq!(row.entries, 8);
        // 未知字段（`prefixed`）原样透传，不许 deny_unknown_fields。
        assert!(row.extra.contains_key("prefixed"));
        assert_eq!(parsed.errors.len(), 1);
        assert_eq!(parsed.errors[0].name, "superpowers");
    }

    #[test]
    fn 概览没有_sources_键时是空表_不是解析失败() {
        let parsed: UpstreamOverview = serde_json::from_str("{}").unwrap();
        assert!(parsed.sources.is_empty());
        assert!(parsed.errors.is_empty());
    }

    #[test]
    fn sources_json_缺_v_时按_1_兜底() {
        let parsed: Sources = serde_json::from_str(r#"{"sources":[]}"#).unwrap();
        assert_eq!(parsed.v, 1);
    }

    #[test]
    fn 逐文件三态原样读出来() {
        let raw = r#"{"files":[
            {"path":"research/SKILL.md","state":"diff","size":2100},
            {"path":"research/REFERENCE.md","state":"same","size":6400},
            {"path":"research/gone.md","state":"missing","size":0}
        ]}"#;
        let parsed: Compared = serde_json::from_str(raw).unwrap();
        let states: Vec<&str> = parsed.files.iter().map(|i| i.state.as_str()).collect();
        assert_eq!(states, vec!["diff", "same", "missing"]);
    }

    #[test]
    fn 预览回包带_homes_和体积() {
        let raw = r#"{"url":"https://github.com/mattpocock/skills","branch":"main",
            "head":"9b04de1","prefix":"skills","entries":2,"bytes":9000,
            "homes":[{"home":"skills/research","files":2,"bytes":8500},
                     {"home":"skills/tdd","files":1,"bytes":500}]}"#;
        let parsed: Preview = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.entries, 2);
        assert_eq!(parsed.homes[1].home, "skills/tdd");
        assert_eq!(parsed.bytes, 9000);
    }

    /// 路径表白名单：16 条，一条不多一条不少（加端点要改这里，是刻意的摩擦）。
    /// #30：`avatar` 是可选键 —— 有就收、没有就是 `None`，未知键照旧透传。
    #[test]
    fn 头像键有就收_没有就是_none() {
        let with = r#"{"name":"m","url":"https://github.com/m/skills",
            "avatar":"m"}"#;
        let parsed: Source = serde_json::from_str(with).unwrap();
        assert_eq!(parsed.avatar.as_deref(), Some("m"));
        assert!(parsed.extra.is_empty(), "avatar 收进类型后不该再留在 extra 里");

        let without = r#"{"name":"m","url":"https://github.com/m/skills","zzz":1}"#;
        let parsed: Source = serde_json::from_str(without).unwrap();
        assert_eq!(parsed.avatar, None);
        assert!(parsed.extra.contains_key("zzz"));

        let row: UpstreamStatus =
            serde_json::from_str(r#"{"name":"m","url":"https://github.com/m/skills","avatar":"m"}"#)
                .unwrap();
        assert_eq!(row.avatar.as_deref(), Some("m"));
        let old: UpstreamStatus =
            serde_json::from_str(r#"{"name":"m","url":"https://github.com/m/skills"}"#).unwrap();
        assert_eq!(old.avatar, None);
    }

    /// Desk#75：diff 回包的缺键兜底 —— 半份 payload（老内核 / 早期实现）不能整份失败；
    /// `renamed` 的 `from_path` 原样到；二进制行没有 `added/deleted` 就是 `None`。
    #[test]
    fn diff_回包缺字段也不整份失败() {
        let full: DiffReport = serde_json::from_str(
            r#"{"name":"m","from":{"ref":"v2.3.0","sha":"a1"},
                "to":{"ref":"v2.4.0","sha":"d4"},
                "summary":{"files":1,"added":3,"deleted":1},
                "files":[{"path":"now.md","state":"renamed","from_path":"old.md",
                          "added":3,"deleted":1}],
                "truncated":false}"#,
        )
        .unwrap();
        assert_eq!(full.from.reference, "v2.3.0");
        assert_eq!(full.files[0].from_path.as_deref(), Some("old.md"));

        let half: DiffReport =
            serde_json::from_str(r#"{"name":"m","files":[{"path":"x.png","binary":true}]}"#)
                .unwrap();
        assert_eq!(half.summary.files, 0, "缺 summary 当全 0，不让整层打不开");
        assert!(half.from.reference.is_empty() && half.to.sha.is_empty());
        assert!(half.files[0].binary);
        assert_eq!(half.files[0].added, None);
        assert!(!half.truncated);
    }

    #[test]
    fn 上游的路径表是_19_条且只挂_skills() {
        assert_eq!(UPSTREAM_PATHS.len(), 19);
        for (_, path) in UPSTREAM_PATHS {
            assert!(path.starts_with("v1/repos/skills/"), "上游只挂 skills：{path}");
        }
    }

    /// #102：死了的源带 `dead` + `dead_reason`；老内核没这两个键 = 没死。
    #[test]
    fn 死链字段缺了就是没死_不猜() {
        let old = r#"{"sources":[{"name":"old","url":"https://x/y","mirror":"ready"}]}"#;
        let parsed: UpstreamOverview = serde_json::from_str(old).unwrap();
        assert!(!parsed.sources[0].dead);
        assert_eq!(parsed.sources[0].dead_reason, None);

        let dead = r#"{"sources":[{"name":"gone","url":"https://x/y","mirror":"ready",
            "dead":true,"dead_reason":"repo-gone"}]}"#;
        let parsed: UpstreamOverview = serde_json::from_str(dead).unwrap();
        assert!(parsed.sources[0].dead);
        assert_eq!(parsed.sources[0].dead_reason.as_deref(), Some("repo-gone"));
        // 镜像还在照常报 ready —— 死的是远端，不是库存。
        assert_eq!(parsed.sources[0].mirror, "ready");
    }

    /// 内核逐源错误的键是 `source`（#102 起还带 `kind`）；旧的 `name` 也得认。
    #[test]
    fn 逐源错误同时认_source_和_name_并透传_kind() {
        let raw = r#"{"sources":[],"errors":[
            {"source":"gone","error":"404","kind":"repo-gone"},
            {"name":"old","error":"超时"}]}"#;
        let parsed: UpstreamOverview = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.errors[0].name, "gone");
        assert_eq!(parsed.errors[0].kind.as_deref(), Some("repo-gone"));
        assert_eq!(parsed.errors[1].name, "old");
        assert_eq!(parsed.errors[1].kind, None);
    }

    /// purge 回包：`removed=false` 也是成功，不是失败。
    #[test]
    fn purge_回包原样读出来() {
        let parsed: PurgeResult =
            serde_json::from_str(r#"{"ok":true,"name":"gone","removed":true,"bytes":900}"#)
                .unwrap();
        assert!(parsed.ok && parsed.removed);
        assert_eq!(parsed.name, "gone");
        assert_eq!(parsed.bytes, 900);

        let none: PurgeResult =
            serde_json::from_str(r#"{"name":"gone","removed":false,"bytes":0}"#).unwrap();
        assert!(!none.removed);
    }

    /// #38 / 内核#106：tree 回包的 `history`（这条技能的导入历史，最近在前）。
    /// 老引擎没这个键 = 空历史，确认层少一行，一切照旧。
    #[test]
    fn tree_回包的导入历史_缺键就是空() {
        let raw = r#"{"items":[{"path":"demo/SKILL.md","sha":"a1","mode":"100644","size":10}],
            "history":[{"skill":"demo","source":"skills","sha":"a1",
                "adopted_at":"2026-11-02T10:00:00Z","removed_at":"2026-11-20T09:00:00Z"},
                {"skill":"demo","source":"skills","sha":"b2",
                    "adopted_at":"2026-11-28T10:00:00Z","removed_at":null}]}"#;
        let parsed: Tree = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.items.len(), 1);
        assert_eq!(parsed.history.len(), 2);
        assert_eq!(parsed.history[0].source, "skills");
        assert_eq!(parsed.history[0].removed_at.as_deref(), Some("2026-11-20T09:00:00Z"));
        assert_eq!(parsed.history[1].removed_at, None);

        let old: Tree = serde_json::from_str(
            r#"{"items":[{"path":"demo/SKILL.md","sha":"a1","mode":"100644","size":10}]}"#,
        )
        .unwrap();
        assert!(old.history.is_empty(), "老内核没 history 键 = 空历史，不是失败");
    }

    /// #38 / 内核#106：adopt 回包的 `neighbors`（正文引用的同仓邻居，只报不代做）。
    /// `copy` 不扫邻居（`neighbors:[]`）；老引擎没这个键 = 空，不打扰。
    #[test]
    fn adopt_回包的邻居_缺键就是空() {
        let raw = r#"{"name":"demo","files":["SKILL.md"],"foot":"skills/demo@a1",
            "neighbors":[{"skill":"grill","present":false},{"skill":"tdd","present":true}]}"#;
        let parsed: AdoptResult = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.neighbors.len(), 2);
        assert_eq!(parsed.neighbors[0].skill, "grill");
        assert!(!parsed.neighbors[0].present);
        assert!(parsed.neighbors[1].present);

        let old: AdoptResult =
            serde_json::from_str(r#"{"name":"demo","files":["SKILL.md"]}"#).unwrap();
        assert!(old.neighbors.is_empty(), "老内核没 neighbors 键 = 没提示");
    }

    /// #104 → Desk#34：概览行的新版本字段（cur / cur_sha / latest / latest_sha / behind /
    /// tag_orphan）。老内核缺键 = 全部 None/false/0 —— 胶囊不显示，一切照旧。
    #[test]
    fn 概览行的版本字段_缺键就是门面没有() {
        let raw = r#"{"sources":[{"name":"m","url":"https://github.com/m/skills",
            "cur":"v2.3.0","cur_sha":"7f3a1c2","latest":"v2.4.0","latest_sha":"2d8cafe",
            "behind":1,"tag_orphan":false,"zzz":1}]}"#;
        let parsed: UpstreamOverview = serde_json::from_str(raw).unwrap();
        let row = &parsed.sources[0];
        assert_eq!(row.cur.as_deref(), Some("v2.3.0"));
        assert_eq!(row.cur_sha.as_deref(), Some("7f3a1c2"));
        assert_eq!(row.latest.as_deref(), Some("v2.4.0"));
        assert_eq!(row.latest_sha.as_deref(), Some("2d8cafe"));
        assert_eq!(row.behind, 1);
        assert!(!row.tag_orphan);
        // 未知键照旧透传，不 deny_unknown_fields。
        assert!(row.extra.contains_key("zzz"), "zzz 不该被类型吞掉");

        // 老内核：一个版本键都没有 → 胶囊/行尾都不显示。
        let old: UpstreamOverview =
            serde_json::from_str(r#"{"sources":[{"name":"m","url":"https://x"}]}"#).unwrap();
        let row = &old.sources[0];
        assert!(row.cur.is_none() && row.cur_sha.is_none() && row.latest.is_none());
        assert_eq!(row.behind, 0);
        assert!(!row.tag_orphan);

        // tag_orphan = 上游删了 tag：门面降级显示，锚还在。
        let orphan: UpstreamOverview = serde_json::from_str(
            r#"{"sources":[{"name":"m","url":"https://x","cur":"v2.3.0","cur_sha":"7f3a1c2","tag_orphan":true}]}"#,
        )
        .unwrap();
        assert!(orphan.sources[0].tag_orphan);
    }

    /// #104 → Desk#34：`sources.json` 的可选 `tag` 键（门面）。老文件没这个键照常读。
    #[test]
    fn sources_的可选_tag_键_老文件没有也读得动() {
        let with: Source =
            serde_json::from_str(r#"{"name":"m","url":"https://x","tag":"v2.3.0","version":{"commit":"7f3a1c2","at":""}}"#).unwrap();
        assert_eq!(with.tag.as_deref(), Some("v2.3.0"));
        assert_eq!(with.version.as_ref().unwrap().commit, "7f3a1c2");

        let old: Source = serde_json::from_str(r#"{"name":"m","url":"https://x"}"#).unwrap();
        assert_eq!(old.tag, None);
        assert!(old.version.is_none());
    }

    /// #104 → Desk#34：`GET …/upstream/:id/tags` 与 `:id/check` 的回包形状。
    #[test]
    fn tags_与_check_的回包形状() {
        let list: TagList = serde_json::from_str(
            r#"{"mirror":"ready","mirror_head":"2d8cafe",
               "tags":[{"t":"v2.4.0","sha":"2d8cafe","date":"2026-11-28"},
                        {"t":"v2.3.0","sha":"7f3a1c2"}]}"#,
        )
        .unwrap();
        assert_eq!(list.mirror, "ready");
        assert_eq!(list.mirror_head.as_deref(), Some("2d8cafe"));
        assert_eq!(list.tags.len(), 2);
        assert_eq!(list.tags[0].t, "v2.4.0");
        assert_eq!(list.tags[0].date.as_deref(), Some("2026-11-28"));
        assert_eq!(list.tags[1].date, None, "镜像现查才有日期，缺了就是没有");

        // 没镜像不是错误：空数组。
        let missing: TagList =
            serde_json::from_str(r#"{"mirror":"missing","mirror_head":null,"tags":[]}"#).unwrap();
        assert_eq!(missing.mirror, "missing");
        assert!(missing.tags.is_empty());

        let check: VersionCheck = serde_json::from_str(
            r#"{"latest":"v2.4.0","latest_sha":"2d8cafe","behind":1,"checked_at":"2026-11-28T10:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(check.latest.as_deref(), Some("v2.4.0"));
        assert_eq!(check.behind, 1);
        assert_eq!(check.unreachable, None);

        // 出网失败：unreachable:true —— 不在这条腿上判死。
        let down: VersionCheck = serde_json::from_str(
            r#"{"latest":null,"latest_sha":null,"behind":0,"checked_at":"x","unreachable":true}"#,
        )
        .unwrap();
        assert_eq!(down.unreachable, Some(true));
        assert_eq!(down.latest, None);
    }

    /// #104 → Desk#34：pin 新形状回执（pin/tag/version/checked_out）与 400 BadTag。
    #[test]
    fn pin_回执的_104_形状读得出来() {
        let raw = r#"{"ok":true,"name":"m","commit":"2d8cafe","pin":"2d8cafe",
            "tag":"v2.4.0","version":3,"checked_out":true,"requestId":"desk-34-1"}"#;
        let receipt: HeadReceipt = serde_json::from_str(raw).unwrap();
        assert_eq!(receipt.commit.as_deref(), Some("2d8cafe"));
        assert_eq!(receipt.pin.as_deref(), Some("2d8cafe"));
        assert_eq!(receipt.tag.as_deref(), Some("v2.4.0"));
        assert_eq!(receipt.version, Some(3));
        assert_eq!(receipt.checked_out, Some(true));

        // 老形状（只有 head/commit）也照常读 —— refresh/sync 一直用这个形状。
        let old: HeadReceipt = serde_json::from_str(r#"{"head":"2d8cafe"}"#).unwrap();
        assert_eq!(old.head.as_deref(), Some("2d8cafe"));
        assert!(old.tag.is_none() && old.version.is_none());
    }
}
#[cfg(test)]
#[allow(non_snake_case)]
mod credential_source_tests {
    use super::*;

    /// Nous#103 → Desk#33：`sources.json` 那行的可选键 `credential` ——
    /// 收：有就进类型；写：空 / 纯白当匿名（不写这个键，老内核照旧）。
    #[test]
    fn 订阅行的credential键有就收没有就不写() {
        let with = r#"{"name":"genui","url":"https://github.com/acme/genui",
            "credential":"gh-pat-readonly"}"#;
        let s: Source = serde_json::from_str(with).unwrap();
        assert_eq!(s.credential.as_deref(), Some("gh-pat-readonly"));
        assert!(s.extra.is_empty(), "credential 收进类型后不该留在 extra");

        let anon: Source =
            serde_json::from_str(r#"{"name":"x","url":"https://github.com/x/y"}"#).unwrap();
        assert!(anon.credential.is_none());
    }

    /// 建一条带凭证引用的订阅：`with_credential` 只写 id，匿名/空白就是匿名。
    /// 序列化后 `skip_serializing_if` 保证匿名那条不冒出一个 `"credential": null`。
    #[test]
    fn with_credential_写id_空当匿名() {
        let base = Source::new("genui", "https://github.com/acme/genui", Some("main"), None);
        let s = base.clone().with_credential(Some(" gh-pat "));
        assert_eq!(s.credential.as_deref(), Some("gh-pat"), "顺手 trim");
        assert_eq!(s.url, base.url, "别的格一个不动");

        let anon = base.with_credential(Some("   "));
        assert!(anon.credential.is_none());
        let text = serde_json::to_string(&anon).unwrap();
        assert!(!text.contains("credential"), "匿名不写这个键（老内核不认多余键）");
    }
}
