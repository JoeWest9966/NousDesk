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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<SourceVersion>,
    /// #30：订阅时内核顺手取的 owner 头像锚（本地缓存路径或 owner 名）。可选键，
    /// 老客户端忽略；客户端取图仍走 `upstream/avatar`（内核代理，字节缓存）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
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
    /// 加一条订阅时用：只给引擎真正需要的三样，`version` 留空（首拉基线由引擎写）。
    pub fn new(name: impl Into<String>, url: impl Into<String>, branch: Option<&str>, prefix: Option<&str>) -> Self {
        Self {
            name: name.into(),
            url: url.into(),
            branch: branch.filter(|s| !s.trim().is_empty()).map(str::to_string),
            prefix: prefix.filter(|s| !s.trim().is_empty()).map(str::to_string),
            version: None,
            avatar: None,
            extra: HashMap::new(),
        }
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
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CheckCache {
    pub head: String,
    #[serde(default)]
    pub at: String,
}

/// `GET …/upstream` 的整份回包。`errors[]` 是**逐源的**失败，不该让整页打不开。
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

/// `POST …/upstream/{refresh,pin,sync}` 的回包都是 `{head}`（pin 还回 `commit`）。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct HeadReceipt {
    #[serde(default)]
    pub head: Option<String>,
    #[serde(default)]
    pub commit: Option<String>,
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
const PREVIEW_PATH: &str = "v1/repos/skills/upstream/preview";
const PURGE_PATH: &str = "v1/repos/skills/upstream/purge";
const STATES_PATH: &str = "v1/repos/skills/upstream/states";
const AVATAR_PATH: &str = "v1/repos/skills/upstream/avatar";

#[derive(Debug, Clone)]
pub struct UpstreamClient {
    http: reqwest::Client,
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
            .default_headers(headers)
            .build()?;
        Ok(Self { http, base: url })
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

    /// `POST …/upstream/check`：问远端 HEAD（只写检查缓存，不动镜像、不动 `version`）。
    pub async fn check(&self, name: Option<&str>) -> Result<Checks, UpstreamError> {
        let mut body = serde_json::json!({});
        if let Some(name) = name {
            body["name"] = serde_json::Value::String(name.to_string());
        }
        let resp = self
            .http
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

    /// `GET …/upstream/states`：**一次问完所有导入过的技能**。
    /// 列表行的 chip 读它 —— 一条一条打 `files` 的话，39 条技能就是 39 个请求。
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
        let resp = self
            .http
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

    #[test]
    fn 上游的路径表是_16_条且只挂_skills() {
        assert_eq!(UPSTREAM_PATHS.len(), 16);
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
}