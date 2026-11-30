//! 触发器管理面的哑客户端（同一个引擎地址上的 `/v1/trigger-projects`）。
//!
//! **为什么是另一个 client**：触发器的清单 / 文件 / 发布 / 归档形状跟会话面不同，
//! 但地址只有一个（`cfg.host`），不从别处解析第二地址。
//!
//! 这一层不加业务字段、不算状态：清单里 `tracked / dirty / error` 都是 n8qkkj 算好的，
//! 客户端只画；发布是**一个同步长请求**（cargo check → build → index → commit → push），
//! 中间进度拿不到，别在 UI 上假装五步并行。

use std::collections::HashMap;
use std::time::Duration;

use serde::Serialize;
use url::Url;

use crate::EngineError;

/// 触发器参数声明。`type` 是封闭词表：epoch / number / string / text / boolean / select。
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerParam {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub help: Option<String>,
    #[serde(default)]
    pub default: Option<serde_json::Value>,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

impl TriggerParam {
    /// 卡片上那一行字：`label` 没有就退回名字。
    pub fn title(&self) -> &str {
        self.label.as_deref().filter(|s| !s.is_empty()).unwrap_or(&self.name)
    }
}

/// 一个触发器 = 一个目录 = 一个独立 Rust 项目。
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerItem {
    pub name: String,
    pub version: String,
    pub summary: String,
    #[serde(default)]
    pub category: Vec<String>,
    #[serde(default)]
    pub binary: Option<String>,
    #[serde(default)]
    pub params: Vec<TriggerParam>,
    #[serde(default)]
    pub tracked: bool,
    #[serde(default)]
    pub dirty: bool,
    #[serde(default)]
    pub dirty_files: usize,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 触发器仓的状态（n8qkkj 的 `repo` 块）。
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerRepo {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub head: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub ahead: i64,
    #[serde(default)]
    pub behind: i64,
    #[serde(default)]
    pub dirty: bool,
    #[serde(default)]
    pub dirty_count: usize,
}

/// 归档区的一条（`archived.json` 里的记录）。
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchivedTrigger {
    pub name: String,
    #[serde(default)]
    pub at: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub category: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `GET /v1/trigger-projects`。`triggers` 和 `catalog` 是同一个东西（n8qkkj 为兼容留了两份）。
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerList {
    pub triggers: Vec<TriggerItem>,
    #[serde(default)]
    pub repo: Option<TriggerRepo>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub archived: Vec<ArchivedTrigger>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 改类别 / 改词表都回这一份：新的清单 + 新的类别树。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct TriggerCatalog {
    #[serde(default)]
    pub catalog: Vec<TriggerItem>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerFileMeta {
    pub path: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub kind: String,
    /// 相对 HEAD 改过没有。老引擎不认这几个字段 → 全 false，界面照旧显示清单。
    #[serde(default)]
    pub changed: bool,
    #[serde(default)]
    pub added: i64,
    #[serde(default)]
    pub removed: i64,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerFiles {
    pub files: Vec<TriggerFileMeta>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 一个可编辑文件。`base` = HEAD 里那一版，差异视图跟它比；`etag` = 保存时的并发闸。
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerFile {
    pub path: String,
    #[serde(default)]
    pub kind: String,
    pub text: String,
    pub etag: String,
    #[serde(default)]
    pub base: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NewTrigger {
    pub name: String,
    pub summary: String,
    pub category: Vec<String>,
}

/// 发布 / 回滚回执里的一条「谁受影响」（引擎半边 Nous#117）。
///
/// **判定全在引擎**：哪些组合的参数会因为这次发布 / 回滚失效，是引擎拿 combos 回包
/// + 新旧 params schema 比出来的。客户端只渲染，不算 diff、不重排、不翻译 `reason`。
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerAffected {
    /// 组合名（`GET /v1/combos/{section}` 那一行的 `name`）。
    pub combo: String,
    /// 这个组合现在传的 params。引擎给 `null` 就是 `None`（没传参数）。
    #[serde(default)]
    pub params: Option<serde_json::Value>,
    /// 为什么它会坏 —— 引擎算的一句话，原样显示。
    #[serde(default)]
    pub reason: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 发布的结果。`committed=false` = 没有待提交的改动；`pushed=false` = 本地提交了但推送失败。
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerPublish {
    #[serde(default)]
    pub committed: bool,
    #[serde(default)]
    pub pushed: bool,
    #[serde(default)]
    pub push_error: String,
    #[serde(default)]
    pub head: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub ahead: i64,
    /// 「谁受影响」（Nous#117）。**`None` = 引擎没给这个字段**（老引擎 / 117 未落地），
    /// 界面据此**不画**这一节；`Some(vec![])` = 引擎明确说「没人受影响」。两者不许混。
    #[serde(default)]
    pub affected: Option<Vec<TriggerAffected>>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 发布历史的一条（`GET /v1/trigger-projects/history`）。
///
/// `version` 是引擎那份递增的发布号（回滚时按它定位），`commit` 是那一版落的 git 短哈希。
/// 时间 / 摘要是引擎给的原文，客户端不重排、不翻译。
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerHistoryEntry {
    pub version: i64,
    #[serde(default)]
    pub commit: Option<String>,
    #[serde(default)]
    pub time: Option<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `GET /v1/trigger-projects/history?name=`。引擎已按从新到旧排好，客户端**不许**再排一次。
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerHistory {
    #[serde(default)]
    pub history: Vec<TriggerHistoryEntry>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 清单校验回的一条问题（引擎半边 Nous#115 的 `nous_repo::manifest_issues`）。
///
/// `field` 是清单里的位置（`params[1].type`），`problem` 是人话原文，`line` 是它在那份
/// **草稿 JSON 文本**里的行号（1 起）。客户端**不算行号、不改写 `problem`** —— 行内标红
/// 靠 `line`，气泡里的字就是引擎那句话。
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerIssue {
    #[serde(default)]
    pub field: String,
    #[serde(default)]
    pub problem: String,
    /// 1 起。老引擎 / 字段缺席时是 0，界面据此不标行（只留头部计数）。
    #[serde(default)]
    pub line: usize,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `POST /v1/trigger-projects/validate` 的回包：`{ok, issues}`。
///
/// `ok` = `issues` 为空（引擎自己算的那一个布尔），客户端不重算 —— 两边算法分家就会
/// 出现「chip 说没错、引擎发布时拦下」。
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerValidation {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub issues: Vec<TriggerIssue>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

impl TriggerValidation {
    /// 头部 chip 上那个数字：**逐条问题**计数（不是去重后的行数）。
    pub fn count(&self) -> usize {
        self.issues.len()
    }

    /// 这一行要不要标红（`line` 1 起；0 表示引擎没给行号）。
    pub fn line_of(&self, line: usize) -> Option<&TriggerIssue> {
        if line == 0 {
            return None;
        }
        self.issues.iter().find(|issue| issue.line == line)
    }
}

#[derive(Debug, Clone, Serialize)]
struct ValidateBody<'a> {
    name: &'a str,
    manifest: &'a serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
struct SaveBody<'a> {
    name: &'a str,
    path: &'a str,
    text: &'a str,
    base: &'a str,
}

#[derive(Debug, Clone, Serialize)]
struct NameBody<'a> {
    name: &'a str,
}

/// 回滚的请求体。`request_id` 是幂等锚（必填）：重放同一串拿回第一次的回执。
#[derive(Debug, Clone, Serialize)]
struct RollbackBody<'a> {
    name: &'a str,
    #[serde(rename = "toVersion")]
    to_version: i64,
    #[serde(rename = "requestId")]
    request_id: &'a str,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerMutation {
    #[serde(default)]
    pub pushed: bool,
    #[serde(default)]
    pub push_error: String,
    #[serde(default)]
    pub dropped: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 触发器管理块（n8qkkj）。
#[derive(Debug, Clone)]
pub struct TriggerClient {
    http: reqwest::Client,
    /// **长请求专用**（发布 / 回滚）：无总超时。
    ///
    /// 踩过（Desk#41）：发布是同步长请求（cargo check → build → index → commit → push，
    /// 1–3 分钟），原来和清单共用 `timeout(30s)` 的 client —— 30 秒后 reqwest 掐连接，
    /// 界面报「任务挂了」，而引擎还在跑、跑完照样 commit + push。
    /// 这条通道只掐「连不上」（`connect_timeout`）和「一直不来数据」（`read_timeout`），
    /// 引擎那边每一步有自己的 `BUILD_TIMEOUT`（180s），卡死由它先报 422 + `stage`。
    long: reqwest::Client,
    base: Url,
}

impl TriggerClient {
    /// token 只从 `NOUS_DESK_TOKEN` / token 文件拿；配置里那颗由 [`Self::with_token`] 传。
    pub fn new(base: &str, timeout: Duration) -> Result<Self, EngineError> {
        Self::with_token(base, timeout, None)
    }

    /// 和 `EngineClient::with_token` / `PinClient::with_token` 同一个注入点：`crate::auth`，
    /// 不在这里另拼 `Bearer`。**这是第三个 client** —— 前两个各漏过一次（`坑.md` 98、100）。
    pub fn with_token(
        base: &str,
        timeout: Duration,
        token: Option<&str>,
    ) -> Result<Self, EngineError> {
        let mut url = Url::parse(base)?;
        if !url.path().ends_with('/') {
            url.set_path(&format!("{}/", url.path()));
        }
        let headers = crate::auth::headers(token).map_err(|message| EngineError::Engine {
            status: 400,
            message,
            body: None,
        })?;
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .default_headers(headers.clone())
            .build()?;
        let long = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            // 引擎侧 BUILD_TIMEOUT 180s/步 × 2 步 + 余量：这条只管「连接活着但不出数据」。
            .read_timeout(Duration::from_secs(420))
            .default_headers(headers)
            .build()?;
        Ok(Self { http, long, base: url })
    }

    fn url(&self, path: &str) -> Result<Url, EngineError> {
        Ok(self.base.join(path.trim_start_matches('/'))?)
    }

    async fn json<T: serde::de::DeserializeOwned>(
        &self,
        resp: reqwest::Response,
    ) -> Result<T, EngineError> {
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            let value = serde_json::from_str::<serde_json::Value>(&text).ok();
            let stage = value
                .as_ref()
                .and_then(|v| v.get("stage").and_then(|s| s.as_str()))
                .map(str::to_owned);
            let mut message = value
                .as_ref()
                .and_then(|v| v.get("error").and_then(|e| e.as_str()))
                .map(str::to_owned)
                .unwrap_or_else(|| text.chars().take(300).collect());
            if let Some(stage) = stage {
                // 发布失败时 n8qkkj 用 `stage` 说是哪一步，前端要能原样显示。
                message = format!("[{stage}] {message}");
            }
            return Err(EngineError::Engine {
                status: status.as_u16(),
                message,
                body: Some(text),
            });
        }
        serde_json::from_str(&text).map_err(|e| EngineError::Engine {
            status: status.as_u16(),
            message: format!("JSON 不像话：{e}"),
            body: Some(text),
        })
    }

    pub async fn list(&self) -> Result<TriggerList, EngineError> {
        let resp = self.http.get(self.url("v1/trigger-projects")?).send().await?;
        self.json(resp).await
    }

    pub async fn files(&self, name: &str) -> Result<TriggerFiles, EngineError> {
        let resp = self
            .http
            .get(self.url(&format!(
                "v1/trigger-projects/files?name={}",
                urlencoding(name)
            ))?)
            .send()
            .await?;
        self.json(resp).await
    }

    pub async fn file(&self, name: &str, path: &str) -> Result<TriggerFile, EngineError> {
        let resp = self
            .http
            .get(self.url(&format!(
                "v1/trigger-projects/file?name={}&path={}",
                urlencoding(name),
                urlencoding(path)
            ))?)
            .send()
            .await?;
        self.json(resp).await
    }

    pub async fn save(
        &self,
        name: &str,
        path: &str,
        text: &str,
        base: &str,
    ) -> Result<serde_json::Value, EngineError> {
        let resp = self
            .http
            .put(self.url("v1/trigger-projects/file")?)
            .json(&SaveBody { name, path, text, base })
            .send()
            .await?;
        self.json(resp).await
    }

    /// `POST /v1/trigger-projects/validate`：**只读校验**，毫秒级，不落盘、不编译。
    ///
    /// `manifest` 是**草稿**（还没保存的那份），所以不能拿 `?name=` 去读盘上旧值。
    /// 传 [`serde_json::Value::String`] 时引擎按原文算行号 —— 编辑器要行内标红，
    /// 所以 Desk 传原文；客户端**不解析、不算行号**（`wire.md` 的 validate 条目）。
    ///
    /// 老内核没有这条端点 → **404 变 `Err`**：调用方据此静默降级（不标红、不拦保存），
    /// 不许把它折成「清单没问题」。
    pub async fn validate(
        &self,
        name: &str,
        manifest: &serde_json::Value,
    ) -> Result<TriggerValidation, EngineError> {
        let resp = self
            .http
            .post(self.url("v1/trigger-projects/validate")?)
            .json(&ValidateBody { name, manifest })
            .send()
            .await?;
        self.json(resp).await
    }

    pub async fn create(&self, body: &NewTrigger) -> Result<serde_json::Value, EngineError> {
        let resp = self
            .http
            .post(self.url("v1/trigger-projects/create")?)
            .json(body)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `POST /v1/trigger-projects/publish`：**同步长请求**，走 [`Self::long`] 那条无总超时的通道。
    ///
    /// 同名发布互斥（Nous#109）：正在发布中 → **409 + `stage:"lock"`**，不是网络错误。
    pub async fn publish(&self, name: &str) -> Result<TriggerPublish, EngineError> {
        let resp = self
            .long
            .post(self.url("v1/trigger-projects/publish")?)
            .json(&NameBody { name })
            .send()
            .await?;
        self.json(resp).await
    }

    /// 发布历史。名字走 query（和 `files`/`file` 同款），**不**做 `/:name/history` 路径段。
    ///
    /// 项目不存在 → 404（不许当空历史：界面会显示「还没发布过」）。
    pub async fn history(&self, name: &str) -> Result<TriggerHistory, EngineError> {
        let resp = self
            .http
            .get(self.url(&format!(
                "v1/trigger-projects/history?name={}",
                urlencoding(name)
            ))?)
            .send()
            .await?;
        self.json(resp).await
    }

    /// 一键回滚到第 `to_version` 版，回包与 [`publish`](Self::publish) 同形状。
    ///
    /// `request_id` 必填、是幂等锚（语义照 pin：重放同一串回第一次的回执）。
    /// `to_version` 不存在 → 404；该触发器正在发布中 → 409；都不许当成功。
    pub async fn rollback(
        &self,
        name: &str,
        to_version: i64,
        request_id: &str,
    ) -> Result<TriggerPublish, EngineError> {
        // 回滚复用发布那五步，所以超时口径同 `publish`（`wire.md`）：也走长通道。
        let resp = self
            .long
            .post(self.url("v1/trigger-projects/rollback")?)
            .json(&RollbackBody { name, to_version, request_id })
            .send()
            .await?;
        self.json(resp).await
    }

    pub async fn archive(&self, name: &str) -> Result<TriggerMutation, EngineError> {
        let resp = self
            .http
            .post(self.url("v1/trigger-projects/archive")?)
            .json(&NameBody { name })
            .send()
            .await?;
        self.json(resp).await
    }

    pub async fn restore(&self, name: &str) -> Result<TriggerMutation, EngineError> {
        let resp = self
            .http
            .post(self.url("v1/trigger-projects/restore")?)
            .json(&NameBody { name })
            .send()
            .await?;
        self.json(resp).await
    }

    pub async fn purge(&self, name: &str) -> Result<TriggerMutation, EngineError> {
        let resp = self
            .http
            .post(self.url("v1/trigger-projects/purge")?)
            .json(&NameBody { name })
            .send()
            .await?;
        self.json(resp).await
    }

    /// 把某个触发器挂到这几类下面（顺手把新类别写进词表）。
    pub async fn set_category(
        &self,
        name: &str,
        category: &[String],
    ) -> Result<TriggerCatalog, EngineError> {
        let resp = self
            .http
            .post(self.url("v1/trigger-projects/category")?)
            .json(&serde_json::json!({ "name": name, "category": category }))
            .send()
            .await?;
        self.json(resp).await
    }

    /// 盘上的排序表。引擎会把「漏掉的名字」补在后面 —— 拿到的就是生效顺序。
    pub async fn order(&self) -> Result<Vec<String>, EngineError> {
        let resp = self
            .http
            .get(self.url("v1/trigger-projects/order")?)
            .send()
            .await?;
        let value: serde_json::Value = self.json(resp).await?;
        Ok(order_of(&value))
    }

    /// 整段顺序。不认的名字引擎丢掉、漏掉的补在后面，回包就是盘上那份 ——
    /// 客户端拿它校正本地乐观排序（服务端才是真相）。
    pub async fn set_order(&self, order: &[String]) -> Result<Vec<String>, EngineError> {
        let resp = self
            .http
            .put(self.url("v1/trigger-projects/order")?)
            .json(&serde_json::json!({ "order": order }))
            .send()
            .await?;
        let value: serde_json::Value = self.json(resp).await?;
        Ok(order_of(&value))
    }

    /// 词表增改删：`op` = `add` / `rename` / `remove`。
    ///
    /// `rename` / `remove` 会重写每个触发器 `nous.json` 的 `category`（子类一起搬 / 一起摘），
    /// 但**不提交 git** —— 提交要显式调 [`sync`](Self::sync)。
    pub async fn edit_vocab(
        &self,
        op: &str,
        name: &str,
        to: Option<&str>,
    ) -> Result<TriggerCatalog, EngineError> {
        let resp = self
            .http
            .post(self.url("v1/trigger-projects/categories")?)
            .json(&serde_json::json!({ "op": op, "name": name, "to": to }))
            .send()
            .await?;
        self.json(resp).await
    }

    /// 只提交词表 / 清单（不碰 `.rs`）。类别改完由页面调它。
    pub async fn sync(&self) -> Result<TriggerMutation, EngineError> {
        let resp = self
            .http
            .post(self.url("v1/trigger-projects/sync")?)
            .json(&serde_json::json!({}))
            .send()
            .await?;
        self.json(resp).await
    }
}

/// n8qkkj 的 query 参数只收名字 / 路径，自己转一下够用（不引 url 的 form 编码）。
fn urlencoding(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 参数名字转义() {
        assert_eq!(urlencoding("src/main.rs"), "src%2Fmain.rs");
        assert_eq!(urlencoding("nous.json"), "nous.json");
        assert_eq!(urlencoding("a b"), "a%20b");
    }

    #[test]
    fn 清单字段能落下() {
        let raw = serde_json::json!({
            "triggers": [{
                "name": "single-shot", "version": "0.1.0", "summary": "一句话",
                "category": ["时间"], "binary": "single-shot",
                "params": [{ "name": "epoch", "type": "epoch", "label": "什么时候", "required": true }],
                "tracked": true, "dirty": false, "dirtyFiles": 0, "error": ""
            }],
            "repo": { "path": "/opt/Nous-Trigger", "head": "8517477", "branch": "main", "dirty": false },
            "categories": ["时间"], "archived": []
        });
        let list: TriggerList = serde_json::from_value(raw).unwrap();
        assert_eq!(list.triggers[0].name, "single-shot");
        assert_eq!(list.triggers[0].params[0].kind, "epoch");
        assert_eq!(list.repo.unwrap().head.as_deref(), Some("8517477"));
    }

    #[test]
    fn 清单问题能落下() {
        let raw = serde_json::json!({
            "ok": false,
            "issues": [
                { "field": "params[1].type", "problem": "不认识：date", "line": 9 },
                { "field": "summary", "problem": "缺字段或为空：summary" }
            ]
        });
        let got: TriggerValidation = serde_json::from_value(raw).unwrap();
        assert!(!got.ok);
        assert_eq!(got.count(), 2);
        assert_eq!(got.issues[0].field, "params[1].type");
        assert_eq!(got.issues[0].problem, "不认识：date");
        assert_eq!(got.issues[0].line, 9);
        assert_eq!(got.line_of(9).unwrap().field, "params[1].type");
        // 缺 `line` 的老形状不炸：0 = 「引擎没给行号」，不标行。
        assert_eq!(got.issues[1].line, 0);
        assert!(got.line_of(0).is_none());
        assert!(got.line_of(2).is_none());
    }

    #[test]
    fn 校验请求体是驼峰字段() {
        let manifest = serde_json::json!({ "name": "repo-watch" });
        let body = serde_json::to_value(ValidateBody {
            name: "repo-watch",
            manifest: &manifest,
        })
        .unwrap();
        assert_eq!(
            body,
            serde_json::json!({ "name": "repo-watch", "manifest": { "name": "repo-watch" } })
        );
    }

    #[test]
    fn 发布历史能落下() {
        let raw = serde_json::json!({
            "history": [
                { "version": 12, "commit": "a91f3c2", "time": "2026-12-04T14:32:11Z",
                  "summary": "新增 mode 参数", "files": ["src/main.rs"] },
                { "version": 11 }
            ],
            "name": "repo-watch"
        });
        let got: TriggerHistory = serde_json::from_value(raw).unwrap();
        assert_eq!(got.history[0].version, 12);
        assert_eq!(got.history[0].commit.as_deref(), Some("a91f3c2"));
        // 未知字段原样留着透传，不因为多一个 `files` 就整条解析失败。
        assert!(got.history[0].extra.contains_key("files"));
        // 缺字段的老引擎回包不炸：`commit` / `time` 缺省是 None，摘要退化成空串。
        assert_eq!(got.history[1].commit, None);
        assert_eq!(got.history[1].summary, "");
        assert!(got.extra.contains_key("name"));
    }

    #[test]
    fn 回滚请求体是驼峰字段() {
        let body = serde_json::to_value(RollbackBody {
            name: "repo-watch",
            to_version: 11,
            request_id: "rb-0001",
        })
        .unwrap();
        assert_eq!(
            body,
            serde_json::json!({ "name": "repo-watch", "toVersion": 11, "requestId": "rb-0001" })
        );
    }

    #[test]
    fn 发布结果能落下() {
        let raw = serde_json::json!({
            "committed": true, "pushed": false, "pushError": "rejected",
            "head": "8f3a1c2", "branch": "main", "ahead": 3
        });
        let out: TriggerPublish = serde_json::from_value(raw).unwrap();
        assert!(out.committed);
        assert!(!out.pushed);
        assert_eq!(out.push_error, "rejected");
    }
}

fn order_of(value: &serde_json::Value) -> Vec<String> {
    value
        .get("order")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod order_tests {
    use super::order_of;

    #[test]
    fn order_reads_the_array_and_ignores_noise() {
        let value = serde_json::json!({ "order": ["b", "a", 7, null] });
        assert_eq!(order_of(&value), vec!["b".to_string(), "a".to_string()]);
    }

    #[test]
    fn missing_order_is_an_empty_list_not_an_error() {
        assert!(order_of(&serde_json::json!({})).is_empty());
        assert!(order_of(&serde_json::json!(null)).is_empty());
    }
}
