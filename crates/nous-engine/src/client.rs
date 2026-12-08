//! `EngineClient`：qrd3wh 的哑 HTTP 客户端。
//!
//! 这一层**不加业务字段、不算状态**。引擎回什么就递什么，错误原样带出来。

use std::time::Duration;

use futures_util::Stream;
use serde::Serialize;
use url::Url;

use crate::capabilities::{Capabilities, ModuleGraph};
use crate::sse::{Frame, SseError};
use crate::urlencoding;
use crate::elements::{
    ElementFile, ElementKind, ElementList, ElementPush, ElementReceipt, Elements,
};
use crate::types::{
    Updates, ArchiveGens, CategoriesResult, ComboChanged, Combos, ConfigPatch, CreateSession, CreatedSession, Device,
    DefaultSet, Dirs, Entries, ExtCategories, ExtRefs, Extensions, Forked, Machines, Models, ModelRef,
    ModuleEnabled, NewPreset, PluginReadme, PresetFile, PresetValidation, Presets, Prompts, ReadReceipt, Renamed, ReorderedPreset,
    ProbeOut, RepoArchive, RepoVariants,
    ResetOutcome, SessionConfig, Sessions, Skills, Submission, Triggers, Unread,
};
use crate::resource::{RepoHistory, RepoPending, RepoStatus, RollbackResult};

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("网络：{0}")]
    Http(#[from] reqwest::Error),
    #[error("URL 拼不起来：{0}")]
    Url(#[from] url::ParseError),
    #[error("引擎 {status}：{message}")]
    Engine {
        status: u16,
        message: String,
        /// 非 2xx 的**原始回包**。`message` 只留 `{error}` 供现有 UI 逐字显示，
        /// 但 409 的磁盘版本等未知字段在这里原样保留（documents 的乐观锁要用）。
        body: Option<String>,
    },
}

impl EngineError {
    /// 这一条错**值不值得原样重发**（Desk#61 静默幂等重试的判据）。
    ///
    /// 变体的分界线是「拿到响应了没有」（`client.rs` 的分诊就是这么分的）：
    /// - [`EngineError::Http`]：连不上 / DNS / 连接被 reset / 客户端超时 ——
    ///   一个字节都没落地，最该重试；
    /// - [`EngineError::Engine`] 且 `status` 是 5xx（反代 502/503/504、引擎自己 500）
    ///   或 429（限流，等一会儿再来）：值得重试；
    /// - 其余一律**不重试**：4xx 是「问错了」（400 参数、401 token、404 没这条会话、
    ///   409 版本不符），重发只会拿到同样的答案；`Url` 是本地配置写错；
    ///   2xx 但 JSON 解不动是协议漂移 —— 这三种再试三次只是把错误拖成三倍等待。
    ///
    /// 重试**循环**不在这层：`client.rs` 一次调用就是一次 HTTP，退避与次数归 UI。
    pub fn retryable(&self) -> bool {
        match self {
            Self::Http(_) => true,
            Self::Url(_) => false,
            Self::Engine { status, .. } => *status >= 500 || *status == 429,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EngineClient {
    http: reqwest::Client,
    /// **SSE 专用**：长连接绝不能挂「总超时」。
    ///
    /// 踩过：SSE 和普通请求共用一个 `timeout(10s)` 的 client，回答超过 10 秒时 reqwest
    /// 直接把响应体掐了，客户端看到的是 `HTTP 流断了：error decoding response body` ——
    /// 长回答必死，而且看起来像「引擎挂了」。这条流只掐「连不上」和「一直不来数据」。
    sse: reqwest::Client,
    /// 引擎地址，保证以 `/` 结尾。**就是配置里那一个地址**，不再 resolve。
    base: Url,
    /// 库维度（Desk#106）：`None` = 旧路径（引擎把它绑 `default`，逐字节等价）；
    /// `Some(db)` = 会话语义那批端点走 `/v1/databases/:db/*`。
    ///
    /// **这是客户端显式状态**，不从响应里猜。全局件（device / capabilities / models /
    /// elements / presets / repos …）即使带了库也不前缀 —— 它们不按库乘。
    db: Option<String>,
}

impl EngineClient {
    /// `host` 直接当 base（路径会补尾斜杠）。token 从 `NOUS_DESK_TOKEN` 或
    /// `~/.config/nousdesk/token` 拿；配置里那颗由 [`Self::with_token`] 传。
    pub fn new(base: &str, timeout: Duration) -> Result<Self, EngineError> {
        Self::with_token(base, timeout, None)
    }

    /// token 注入的**唯一入口**：两个 builder（http + sse）都挂 `default_headers`。
    /// 41 个调用点谁也不许再拼 `Authorization`。
    pub fn with_token(
        base: &str,
        timeout: Duration,
        token: Option<&str>,
    ) -> Result<Self, EngineError> {
        let mut url = Url::parse(base)?;
        if !url.path().ends_with('/') {
            url.set_path(&format!("{}/", url.path()));
        }
        // 顺序必须是 env → 显式（desktop.toml）→ 文件；和配置里的 resolve_token 一致。
        // 这段住在 `auth`，`PinClient` 也走同一份，别在调用点另拼 Bearer。
        let headers = crate::auth::headers(token).map_err(|message| EngineError::Engine {
            status: 400,
            message,
            body: None,
        })?;
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .default_headers(headers.clone())
            .build()?;
        let sse = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            // 空闲读超时：只有「连着但一直没数据」才算坏。有心跳就永远不会触发。
            .read_timeout(Duration::from_secs(180))
            .default_headers(headers)
            .build()?;
        Ok(Self {
            http,
            sse,
            base: url,
            db: None,
        })
    }

    /// 带库维度的副本：克隆两个 reqwest client 与 base，只换库 id。
    ///
    /// `None` = 回到旧路径（`default` 别名）。`Some("default")` 也是显式 scoped ——
    /// 要不要走 scoped 是**调用方的决定**（Desk 侧见 `db_scope::scoped`）。
    pub fn with_scope(&self, db: Option<&str>) -> Self {
        Self {
            http: self.http.clone(),
            sse: self.sse.clone(),
            base: self.base.clone(),
            db: db.map(str::to_string),
        }
    }

    /// 显式库维度的副本（`with_scope(Some(db))` 的短写法）。
    pub fn with_db(&self, db: &str) -> Self {
        self.with_scope(Some(db))
    }

    /// 这个客户端此刻指向哪个库。`None` = 旧路径（default 别名）。
    ///
    /// 发件箱按 `(db, requestId)` 隔离时拿它核对目标库（Desk#106）。
    pub fn db_id(&self) -> Option<&str> {
        self.db.as_deref()
    }

    fn url(&self, path: &str) -> Result<Url, EngineError> {
        // **库维度只在这里落地**。模板仍按 canonical 形状写（`CLIENT_PATHS`），
        // 需要时插一层 `databases/<db>/`；全局件原样不动。
        let path = match self.db.as_deref() {
            Some(db) if crate::scope::is_scoped(path) => {
                crate::scope::checked(path, db).map_err(|message| EngineError::Engine {
                    status: 400,
                    message,
                    body: None,
                })?
            }
            _ => path.to_string(),
        };
        Ok(self.base.join(path.trim_start_matches('/'))?)
    }

    /// 协议层实际会拼出的路径模板（`METHOD`, `v1/...`），白名单自检用。
    /// 这里是唯一维护点：删掉一个客户端方法，对应行从清单里消失。
    /// 模板写 `:id` / `{kind}` 原样，调用方归一化后再比。
    pub fn client_paths_manifest() -> &'static [(&'static str, &'static str)] {
        CLIENT_PATHS
    }

    /// 引擎那句 `{error}` 原样带出来，不包、不美化。
    async fn json<T: serde::de::DeserializeOwned>(
        &self,
        resp: reqwest::Response,
    ) -> Result<T, EngineError> {
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            let message = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_owned))
                .unwrap_or_else(|| text.chars().take(200).collect());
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

    /// `GET /v1/databases`：库清单（全局件，`with_db` 不改这条路径）。
    ///
    /// 旧引擎没有这条端点 → 404；调用方据此把库选择入口灰掉，不从 404 猜语义。
    pub async fn databases(&self) -> Result<crate::types::DatabasesList, EngineError> {
        let resp = self.http.get(self.url("v1/databases")?).send().await?;
        self.json(resp).await
    }

    pub async fn device(&self) -> Result<Device, EngineError> {
        let resp = self.http.get(self.url("v1/device")?).send().await?;
        self.json(resp).await
    }

    /// `GET /v1/_routes`：引擎自报的路由清单。Desk#14 用它做运行时漂移提示，
    /// 拿不到就 `Err`（调用方 fail-open，不阻塞 UI）。
    pub async fn routes(&self) -> Result<crate::RouteSnapshot, EngineError> {
        let resp = self.http.get(self.url("v1/_routes")?).send().await?;
        self.json(resp).await
    }

    /// `GET /v1/capabilities`：功能面的唯一真相。未知字段原样留在类型里。
    pub async fn capabilities(&self) -> Result<Capabilities, EngineError> {
        let resp = self.http.get(self.url("v1/capabilities")?).send().await?;
        self.json(resp).await
    }

    /// `GET /v1/plugins/{name}/readme`：插件的人话文档。
    ///
    /// 404 有两种含义（`unknown_module` / `readme_not_installed`），**不折叠成
    /// `Ok(None)`**：没装文档和「引擎不认识这个名字」是两件事，调用方要分开说。
    pub async fn plugin_readme(&self, name: &str) -> Result<PluginReadme, EngineError> {
        let path = format!("v1/plugins/{name}/readme", name = urlencoding(name));
        let resp = self.http.get(self.url(&path)?).send().await?;
        self.json(resp).await
    }

    /// `GET /v1/modules/graph`：模块级依赖图（只读，构建期内嵌在内核产物里）。
    ///
    /// 老引擎没有这条端点 → axum 的空 404（`EngineError::Engine { status: 404, message:
    /// "" }`），调用方据此把整块关系**不显示**，而不是画一张「谁都不依赖谁」的假图。
    pub async fn module_graph(&self) -> Result<ModuleGraph, EngineError> {
        let resp = self.http.get(self.url("v1/modules/graph")?).send().await?;
        self.json(resp).await
    }

    /// `GET /v1/modules/updates`：模块「当前版本 vs 仓库最新版本」。
    ///
    /// `refresh` 走 `?refresh=1`：让引擎**穿透自己那 6 小时缓存**去拉一次上游。
    /// 老引擎没有这条端点 → axum 的空 404，调用方据此把整块**不显示**（不写「都是最新」）。
    /// 注意：上游拉不到时引擎回 **200 + `available:false`**，不是错误 —— 所以
    /// `Ok` 不等于「拿到了最新版」，要看 `available` / `stale` / `error` 三个字段。
    pub async fn module_updates(&self, refresh: bool) -> Result<Updates, EngineError> {
        let path = if refresh {
            "v1/modules/updates?refresh=1"
        } else {
            "v1/modules/updates"
        };
        let resp = self.http.get(self.url(path)?).send().await?;
        self.json(resp).await
    }

    // ── 建会话那一页要的几份清单 ────────────────────────────────────────
    // 一个端点一个小方法，不聚合：哪一份挂了不该把其它几份一起拖下水。

    /// `POST /v1/modules/{name}/enabled`：模块启停（Nous#95）。
    ///
    /// `request_id` 是幂等锚，必填：重放同一串拿回第一次的回执（`version` 不涨）。
    /// 三种错误要分开：404 且 body 没有 `error` = **端点不存在**（老引擎，UI 退回灰开关）；
    /// 404 `unknown_module` / 422 `module_required` / 400 `missing_request_id` 都是真错误。
    /// 客户端不在这里判语义，只把 `EngineError` 原样交上去（`body` 字段保留原文）。
    pub async fn set_module_enabled(
        &self,
        name: &str,
        enabled: bool,
        request_id: &str,
    ) -> Result<ModuleEnabled, EngineError> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            enabled: bool,
            request_id: &'a str,
        }
        let path = format!("v1/modules/{}/enabled", urlencoding(name));
        let resp = self
            .http
            .post(self.url(&path)?)
            .json(&Body { enabled, request_id })
            .send()
            .await?;
        self.json(resp).await
    }

    /// 模型清单 + 盘上"那只眼"当前指着哪个（`default`）。
    pub async fn models(&self) -> Result<Models, EngineError> {
        let resp = self.http.get(self.url("v1/models")?).send().await?;
        self.json(resp).await
    }

    /// `PUT /v1/default`：把默认模型写回引擎编目（Nous#65）。
    /// 回包里的 `default` 是落盘真相 —— 调用方必须抄它，不抄请求值。
    pub async fn set_default_model(&self, model: &ModelRef) -> Result<DefaultSet, EngineError> {
        let resp = self
            .http
            .put(self.url("v1/default")?)
            .json(model)
            .send()
            .await?;
        self.json(resp).await
    }

    /// 已装技能（仓库版，带 `tracked` / `load.state`）。
    pub async fn skills(&self) -> Result<Skills, EngineError> {
        let resp = self.http.get(self.url("v1/skills")?).send().await?;
        self.json(resp).await
    }

    /// 提示词模板（每轮都带的那份规则）+ 仓库默认值。
    pub async fn prompts(&self) -> Result<Prompts, EngineError> {
        let resp = self.http.get(self.url("v1/prompts")?).send().await?;
        self.json(resp).await
    }

    /// 会话能跑在哪几台机器上。`None` = 本机。
    /// 扩展清单。五类东西混在一份响应里（见 [`Extensions`] 的注释）。
    pub async fn extensions(&self) -> Result<Extensions, EngineError> {
        let resp = self.http.get(self.url("v1/extensions")?).send().await?;
        self.json(resp).await
    }

    /// `GET /v1/extensions/refs?name=<name>`：谁在引用这个扩展（Desk#42）。
    ///
    /// 404（没装 / 已归档 / 老引擎没有这条端点）由调用方让整段消失 ——
    /// 不折叠成空列表，也不画红：空列表是说「没人用」，404 是说「不知道」。
    pub async fn refs(&self, name: &str) -> Result<ExtRefs, EngineError> {
        let mut url = self.url("v1/extensions/refs")?;
        url.query_pairs_mut().append_pair("name", name);
        let resp = self.http.get(url).send().await?;
        self.json(resp).await
    }

    // ── 元素库（组 / 包，一份 JSON 一个元素） ─────────────────────────────

    /// `GET /v1/elements`：两段全量 + 引用解析 + 私库状态。
    ///
    /// 目录不存在也是 200（空表 + `repo.present=false`），不是 404 ——
    /// 客户端不该把「没装配私库」画成「引擎坏了」。
    pub async fn elements(&self) -> Result<Elements, EngineError> {
        let resp = self.http.get(self.url(ELEMENTS)?).send().await?;
        self.json(resp).await
    }

    /// `GET /v1/elements/{kind}`：只扫一段，不解析引用。
    pub async fn element_list(&self, kind: ElementKind) -> Result<ElementList, EngineError> {
        let resp = self
            .http
            .get(self.url(&format!("{ELEMENTS}/{}", kind.dir()))?)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `GET /v1/elements/{kind}/{id}`：整份字段 + 内容指纹（写回时当 `base`）。
    pub async fn element(&self, kind: ElementKind, id: &str) -> Result<ElementFile, EngineError> {
        let resp = self
            .http
            .get(self.url(&element_url(kind, id))?)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `PUT /v1/elements/{kind}/{id}`：写一次提交一次。
    ///
    /// `base` 是 `If-Match`（不符 → 409，不静默覆盖）；`request_id` 是幂等锚
    /// （同一个值重放不会二次提交）。界面必须给 `base`，否则两个人同时改会互相盖掉。
    pub async fn element_put(
        &self,
        kind: ElementKind,
        id: &str,
        fields: &serde_json::Value,
        base: Option<&str>,
        request_id: Option<&str>,
    ) -> Result<ElementReceipt, EngineError> {
        let body = element_body(fields, base, request_id);
        let resp = self
            .http
            .put(self.url(&element_url(kind, id))?)
            .json(&body)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `POST /v1/elements/{kind}`：新建，`id` 从 `fields.id` 取（201）。
    pub async fn element_create(
        &self,
        kind: ElementKind,
        fields: &serde_json::Value,
        request_id: Option<&str>,
    ) -> Result<ElementReceipt, EngineError> {
        let body = element_body(fields, None, request_id);
        let resp = self
            .http
            .post(self.url(&format!("{ELEMENTS}/{}", kind.dir()))?)
            .json(&body)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `DELETE /v1/elements/{kind}/{id}`：删掉并提交（`base` 不符 → 409）。
    pub async fn element_delete(
        &self,
        kind: ElementKind,
        id: &str,
        base: Option<&str>,
        request_id: Option<&str>,
    ) -> Result<ElementReceipt, EngineError> {
        let mut url = self.url(&element_url(kind, id))?;
        {
            let mut q = url.query_pairs_mut();
            if let Some(base) = base.filter(|b| !b.is_empty()) {
                q.append_pair("base", base);
            }
            if let Some(rid) = request_id.filter(|r| !r.trim().is_empty()) {
                q.append_pair("requestId", rid);
            }
        }
        let resp = self.http.delete(url).send().await?;
        self.json(resp).await
    }

    /// `POST /v1/elements/push`：手动补推 —— 不写文件、不制造提交。
    pub async fn elements_push(&self) -> Result<ElementPush, EngineError> {
        let resp = self.http.post(self.url(&format!("{ELEMENTS}/push"))?).send().await?;
        self.json(resp).await
    }

    /// `POST /v1/elements/{kind}/{id}/lock`：上锁 / 解锁。
    ///
    /// 它是**唯一**能改 `locked` 的入口（`PUT` 反向回写 `locked` 会被 400 拒）；
    /// 锁着的时候 `element_put` / `element_delete` 回 423 —— 界面把按钮灰掉只是好看，
    /// 真正拦住的是这一步。
    pub async fn element_lock(
        &self,
        kind: ElementKind,
        id: &str,
        locked: bool,
        base: Option<&str>,
        request_id: Option<&str>,
    ) -> Result<ElementReceipt, EngineError> {
        let body = serde_json::json!({
            "locked": locked,
            "base": base.filter(|b| !b.is_empty()),
            "requestId": request_id.filter(|r| !r.trim().is_empty()),
        });
        let resp = self
            .http
            .post(self.url(&format!("{}/lock", element_url(kind, id)))?)
            .json(&body)
            .send()
            .await?;
        self.json(resp).await
    }

    /// 扩展的类别词表（`GET /v1/extensions/categories`）。
    ///
    /// 类别树要的是「这个仓定义了哪几个类别」，不是从条目里 `category` 凑出来的集合 ——
    /// 一个类别全空的时候，凑出来的树会把那一行悄悄弄丢。
    pub async fn ext_categories(&self) -> Result<ExtCategories, EngineError> {
        let resp = self.http.get(self.url("v1/extensions/categories")?).send().await?;
        self.json(resp).await
    }

    /// 变体绑定表（`GET /v1/repos/extend/variants`，Nous #76）。技能与扩展同一套。
    pub async fn ext_variants(&self) -> Result<RepoVariants, EngineError> {
        let resp = self.http.get(self.url("v1/repos/extend/variants")?).send().await?;
        self.json(resp).await
    }

    /// 归档区（`GET /v1/repos/extend/archive`）：`.archive/` 里的单元名。
    pub async fn ext_archive(&self) -> Result<RepoArchive, EngineError> {
        let resp = self.http.get(self.url("v1/repos/extend/archive")?).send().await?;
        self.json(resp).await
    }

    /// 复制一份扩展（`POST /v1/extensions/duplicate`，Nous #84）。
    ///
    /// 复制的是**源码根里的目录**（`name` → `to`），不是「安装」。所以归档区里的、
    /// 清单不合法的那两种都复制不了 —— 引擎会回 NotFound，原话照登。
    pub async fn ext_duplicate(&self, name: &str, to: &str) -> Result<serde_json::Value, EngineError> {
        let body = serde_json::json!({ "name": name, "to": to });
        let resp = self
            .http
            .post(self.url("v1/extensions/duplicate")?)
            .json(&body)
            .send()
            .await?;
        self.json(resp).await
    }

    /// 跑一次只读扩展探针（`POST /v1/extensions/probe`，Desk#43）。
    ///
    /// 引擎一次回话给全五步，`detail` / 非 2xx 的 `error` 都原文带出来 ——
    /// 客户端不装进度帧、不改写错误文案。
    pub async fn probe(&self, name: &str) -> Result<ProbeOut, EngineError> {
        let body = serde_json::json!({ "name": name });
        let resp = self
            .http
            .post(self.url("v1/extensions/probe")?)
            .json(&body)
            .send()
            .await?;
        self.json(resp).await
    }

    /// 按盘上现状重装注册表（`POST /v1/extensions/reload`）。装 / 卸之后喊一次，
    /// 不用靠「再拉一遍清单」猜装载结果。
    pub async fn ext_reload(&self) -> Result<serde_json::Value, EngineError> {
        let resp = self.http.post(self.url("v1/extensions/reload")?).send().await?;
        self.json(resp).await
    }

    /// 变体的三个动作：`/v1/repos/{repo}/variants/{op}`（解绑 / 发布 / 清理）。
    ///
    /// 变体不是源码根里的一个目录，它是绑定表里的另一棵 worktree —— 所以走仓级路径，
    /// 不走文件面，也不能按名字调 `repo_op`（那是 `{repo}/{op}`，没有 `variants` 这一段）。
    pub async fn variant_op<B: serde::Serialize + ?Sized>(
        &self,
        repo: &str,
        op: &str,
        body: &B,
    ) -> Result<serde_json::Value, EngineError> {
        let base = match repo {
            "skills" => "v1/repos/skills",
            "extend" => "v1/repos/extend",
            other => {
                return Err(EngineError::Engine {
                    status: 400,
                    message: format!("这个私库没有变体：{other}"),
                    body: None,
                });
            }
        };
        let path = match op {
            "bind" => format!("{base}/variants/bind"),
            "branch" => format!("{base}/variants/branch"),
            "unbind" => format!("{base}/variants/unbind"),
            "publish" => format!("{base}/variants/publish"),
            "prune" => format!("{base}/variants/prune"),
            other => {
                return Err(EngineError::Engine {
                    status: 400,
                    message: format!("变体没有这个动作：{other}"),
                    body: None,
                });
            }
        };
        let v = Self::body_json(body)?;
        let url = self.url(&path)?;
        let resp = self.http.post(url).json(&v).send().await?;
        self.json(resp).await
    }

    /// 改一条扩展的类别（`POST /v1/extensions/category`，`{name, category}`）。
    ///
    /// 传 `None` 是**清空**类别，不是「别动」—— 引擎把 `null` 当清空写进清单。
    /// 类别词表的增删改名是另一个端点（`POST /v1/extensions/categories`），这一刀没接。
    pub async fn ext_category(
        &self,
        name: &str,
        category: Option<&str>,
    ) -> Result<serde_json::Value, EngineError> {
        let url = self.url("v1/extensions/category")?;
        let body = serde_json::json!({ "name": name, "category": category });
        let resp = self.http.post(url).json(&body).send().await?;
        self.json(resp).await
    }

    /// 类别**词表**的增 / 改名 / 删：`POST /v1/extensions/categories`。
    ///
    /// 与 `ext_category`（给一条扩展挂类别）不是一件事：那个改 `<name>/nous.json
    /// 的 category`，这个动词表 `categories.json`，`rename` / `remove` 会连带
    /// 改写所有挂着它的清单 —— 所以删词表那一步是不可逆的宽操作。
    pub async fn ext_categories_op(
        &self,
        op: &str,
        name: &str,
        to: Option<&str>,
    ) -> Result<serde_json::Value, EngineError> {
        if !matches!(op, "add" | "rename" | "remove") {
            return Err(EngineError::Engine {
                status: 400,
                message: format!("未知词表操作：{op}"),
                body: None,
            });
        }
        if op == "rename" && to.map(str::trim).filter(|t| !t.is_empty()).is_none() {
            return Err(EngineError::Engine {
                status: 400,
                message: "改名要写新名字".into(),
                body: None,
            });
        }
        let url = self.url("v1/extensions/categories")?;
        let body = serde_json::json!({ "op": op, "name": name, "to": to });
        let resp = self.http.post(url).json(&body).send().await?;
        self.json(resp).await
    }

    /// `GET /v1/extensions/trash`：卸载过、还没真删的那些源码目录。
    pub async fn ext_trash(&self) -> Result<crate::types::TrashList, EngineError> {
        let resp = self.http.get(self.url("v1/extensions/trash")?).send().await?;
        self.json(resp).await
    }

    /// `POST /v1/extensions/trash/purge`：真删垃圾站里的**一份**（按条目，不按名字）。
    pub async fn ext_trash_purge(&self, entry: &str) -> Result<serde_json::Value, EngineError> {
        let url = self.url("v1/extensions/trash/purge")?;
        let body = serde_json::json!({ "entry": entry });
        let resp = self.http.post(url).json(&body).send().await?;
        self.json(resp).await
    }

    /// 私库的**仓级**动作：`/v1/repos/{repo}/{op}`（归档 / 恢复 / 真删）。
    ///
    /// 与 `resource_op`（文件面 `/v1/{kind}/{op}`）是两条路：仓级动作用仓库名
    /// （`skills` / `prompts` / `extend`），文件面用资源名（`extensions` 不是仓库名）。
    pub async fn repo_op<B: serde::Serialize + ?Sized>(
        &self,
        repo: &str,
        op: &str,
        body: &B,
    ) -> Result<serde_json::Value, EngineError> {
        const REPOS: &[&str] = &["presets", "skills", "prompts", "extend"];
        if !REPOS.contains(&repo) {
            return Err(EngineError::Engine {
                status: 400,
                message: format!("未知私库：{repo}"),
                body: None,
            });
        }
        // 前缀按仓写死、动词再判：路径字面量里不留 `{}` / `{repo}` 占位 ——
        // 台账扫描器只会看到一条谁也认不得的模板，等于把审计放空。
        let base = match repo {
            "presets" => "v1/repos/presets",
            "skills" => "v1/repos/skills",
            "prompts" => "v1/repos/prompts",
            "extend" => "v1/repos/extend",
            _ => unreachable!("上面的 REPOS 已经挡过"),
        };
        let path = match op {
            "archive" => format!("{base}/archive"),
            "restore" => format!("{base}/restore"),
            "purge" => format!("{base}/purge"),
            other => {
                return Err(EngineError::Engine {
                    status: 400,
                    message: format!("私库没有这个动作：{other}"),
                    body: None,
                });
            }
        };
        let v = Self::body_json(body)?;
        let url = self.url(&path)?;
        let resp = self.http.post(url).json(&v).send().await?;
        self.json(resp).await
    }

    /// 批量版的 [`Self::repo_op`]：**一个名字一次单条请求**，并发打出去再收回。
    ///
    /// 引擎里没有批量端点（Desk#68 的票面也是这么定的）—— 所谓「批量」就是客户端
    /// 并发 N 次既有端点。所以这里不拼新路径、不造事务：
    ///
    /// - 每条各自一个幂等锚（`<anchor>-<name>`），重放不会互相顶掉。**字段名是
    ///   snake_case `request_id`** —— 内核 `/v1/repos/*` 的 `NameBody` 没有
    ///   `rename_all`，发 `requestId` 会被 serde 静默忽略（锚白带，重放会真的重跑）；
    /// - 成败**逐条**留在返回值里（顺序跟 `names` 一致），由 UI 逐行点名；
    /// - 失败不回滚已成功的那些（单条端点自身幂等，重跑没变的那条即可）；
    /// - 空名单一个请求都不打。
    pub async fn repo_op_many(
        &self,
        repo: &str,
        op: &str,
        names: &[String],
        anchor: &str,
    ) -> Vec<(String, Result<serde_json::Value, EngineError>)> {
        let names = names.to_vec();
        run_many(&names, move |name| {
            let body = serde_json::json!({
                "name": name,
                // snake_case：内核 `NameBody` 只认这个（见本函数注释）。
                "request_id": format!("{anchor}-{name}"),
            });
            let repo = repo.to_string();
            let op = op.to_string();
            let engine = self.clone();
            async move { engine.repo_op(&repo, &op, &body).await }
        })
        .await
    }

    /// 批量改类别（`POST /v1/extensions/category`，一条一次）。
    ///
    /// 与 [`Self::repo_op_many`] 同一套约定：逐条结果、失败不回滚。
    /// **不带锚**：这个端点的 `CategoryBody` 只收 `{name, category}`，塞一个内核不认的
    /// `request_id` 只是把「锚白带」伪装成「有锚」（Desk#68 评审 B3）。类别写入本身是
    /// 幂等的（写同一个值 = 空提交），锚在这里没有要防的重放。
    ///
    /// 已经是目标类别的那几条**不该进 `names`** —— 跳过是调用方的事（省无谓 commit）。
    pub async fn ext_category_many(
        &self,
        names: &[String],
        category: Option<&str>,
        _anchor: &str,
    ) -> Vec<(String, Result<serde_json::Value, EngineError>)> {
        let names = names.to_vec();
        let category = category.map(str::to_string);
        run_many(&names, move |name| {
            let engine = self.clone();
            let category = category.clone();
            async move {
                let body = serde_json::json!({ "name": name, "category": category });
                engine
                    .resource_call(reqwest::Method::POST, "extensions", "category", &[], Some(&body))
                    .await
            }
        })
        .await
    }

    /// 批量从垃圾站恢复（`POST /v1/extensions/install`，一条一次）。
    ///
    /// 跟 [`Self::repo_op_many`] 同一条路（[`run_many`]），锚口径也一致：
    /// `<anchor>-<name>`、snake_case。**不走 `resource_op("extensions", "install")`
    /// 自拼 body** —— 那条路会把锚丢掉，于是三条 restore 里只有两条带锚，
    /// 而「批量」这个词就成了三种口径（Desk#68 评审 B2）。
    pub async fn ext_install_many(
        &self,
        names: &[String],
        anchor: &str,
    ) -> Vec<(String, Result<serde_json::Value, EngineError>)> {
        let names = names.to_vec();
        run_many(&names, move |name| {
            let engine = self.clone();
            let rid = format!("{anchor}-{name}");
            async move { engine.ext_install(&name, Some(&rid)).await }
        })
        .await
    }

    /// `GET /v1/repos/{repo}/status`：这一段私库在本机的 git 状态（分支 / 脏 / 远端）。
    ///
    /// 仓名走 `repo_base`（`skills` / `prompts` / `extend`）。底部仓片用它画
    /// 仓名 / 分支 / 路径条 / 脏点 / ↗（有 remote 才画）。
    pub async fn repo_status(&self, repo: &str) -> Result<RepoStatus, EngineError> {
        let base = repo_base(repo)?;
        let resp = self.http.get(self.url(&format!("{base}/status"))?).send().await?;
        self.json(resp).await
    }

    /// `GET /v1/repos/{repo}/pending`：按顶层单元分组的待提交改动（「N 处待发布」的来源）。
    /// 仓级文件的排除口径在 `resource::pending_unit_count`，这里只取原始回包。
    pub async fn repo_pending(&self, repo: &str) -> Result<RepoPending, EngineError> {
        let base = repo_base(repo)?;
        let resp = self.http.get(self.url(&format!("{base}/pending"))?).send().await?;
        self.json(resp).await
    }

    /// `GET /v1/repos/{repo}/history?name=&limit=`：动过这个目录的提交，新到旧（Desk#67）。
    ///
    /// 名字走 **query**（与 `pending` / `status` 同款拓扑，不做 `/:name/history` 路径段）。
    /// `limit` 是「拉多少条」，不是分页：详情段只要 3 条、整页要全部。
    /// 引擎已排好序，客户端不重排（置顶那套的教训）。
    pub async fn repo_history(
        &self,
        repo: &str,
        name: &str,
        limit: usize,
    ) -> Result<RepoHistory, EngineError> {
        let base = repo_base(repo)?;
        let mut url = self.url(&format!("{base}/history"))?;
        url.query_pairs_mut()
            .append_pair("name", name)
            .append_pair("limit", &limit.to_string());
        let resp = self.http.get(url).send().await?;
        self.json(resp).await
    }

    /// `POST /v1/repos/{repo}/rollback` `{name, hash}`：把这个目录 checkout 回某一版（Desk#67）。
    ///
    /// **停在盘上**：不 commit、不 push、不动 HEAD —— 回滚完要人看一眼再点发布
    /// （decisions 2026-12-05：「自动生效」恰恰是危险的那一半）。
    /// 所以也**没有** `requestId`：checkout 同一版两次结果相同，天然幂等。
    ///
    /// hash 不存在 → 404；同名 unit 正在发布 → 409（Nous#109 的锁）；都不许当成功。
    pub async fn rollback(
        &self,
        repo: &str,
        name: &str,
        hash: &str,
    ) -> Result<RollbackResult, EngineError> {
        let base = repo_base(repo)?;
        let body = serde_json::json!({ "name": name, "hash": hash });
        let resp = self
            .http
            .post(self.url(&format!("{base}/rollback"))?)
            .json(&body)
            .send()
            .await?;
        self.json(resp).await
    }

    pub async fn machines(&self) -> Result<Machines, EngineError> {
        let resp = self.http.get(self.url("v1/machines")?).send().await?;
        self.json(resp).await
    }

    /// 列目录。`path` 为 `None` = 用引擎给的起点（board 的 map 根）。
    ///
    /// 浏览发生在**引擎进程**里，这边只收发路径字符串 —— 以后引擎跑在远程机器上，
    /// 这一页列的就是那台机器的目录。
    /// 列目录。`path` 空 = 起点（引擎的 START_DIRS）；`machine` 空 = 引擎那台机器本身。
    ///
    /// `?machine=` 是远端机器的目录 —— 不给它就是引擎自己那台。
    pub async fn dirs(
        &self,
        path: Option<&str>,
        machine: Option<&str>,
    ) -> Result<Dirs, EngineError> {
        let mut url = self.url("v1/fs/dirs")?;
        if let Some(path) = path.filter(|p| !p.is_empty()) {
            url.query_pairs_mut().append_pair("path", path);
        }
        if let Some(machine) = machine.filter(|m| !m.is_empty()) {
            url.query_pairs_mut().append_pair("machine", machine);
        }
        let resp = self.http.get(url).send().await?;
        self.json(resp).await
    }

    /// 会话树。`parent != null` 的是 fork，显示不显示由 UI 决定，这里全给。
    pub async fn sessions(&self) -> Result<Sessions, EngineError> {
        let resp = self.http.get(self.url("v1/sessions")?).send().await?;
        self.json(resp).await
    }

    /// 历史。**新的在前**，调用方自己翻正。
    ///
    /// 不带 `?limit=` = 引擎的默认页（今天就是上限 1000 条，`wire.md`）。
    /// 需要往回翻的时候用 [`Self::entries_page`]。
    pub async fn entries(&self, id: i64) -> Result<Entries, EngineError> {
        self.entries_page(id, None, None).await
    }

    /// 历史分页（Desk#100）：`GET /v1/sessions/:id/entries?limit=&cursor=`。
    ///
    /// `cursor` 是引擎给的不透明游标（`Entries.next`），**原样回传** —— 不解码、
    /// 不换算页码、不自己造（`wire.md`「`next` 是分页游标」，非法游标是 400）。
    /// `limit` 超 1000 引擎自己截断，不报错。
    pub async fn entries_page(
        &self,
        id: i64,
        limit: Option<usize>,
        cursor: Option<&str>,
    ) -> Result<Entries, EngineError> {
        let mut url = self.url(&format!("v1/sessions/{id}/entries"))?;
        entries_query(&mut url, limit, cursor);
        let resp = self.http.get(url).send().await?;
        self.json(resp).await
    }

    /// 每条会话的未读数，平铺的 map。跟 [`Self::sessions`] 一起拉，别一会拉一个。
    pub async fn unread(&self) -> Result<Unread, EngineError> {
        let resp = self.http.get(self.url("v1/unread")?).send().await?;
        self.json(resp).await
    }

    /// 把这条会话标成读到最新。水位只进不退，引擎那边钉住了。
    ///
    /// 别自己推水位、也别只把「已读」写本地了事 —— 重装客户端不该丢未读。
    pub async fn mark_read(&self, id: i64) -> Result<ReadReceipt, EngineError> {
        let resp = self
            .http
            .post(self.url(&format!("v1/read/{id}"))?)
            .send()
            .await?;
        self.json(resp).await
    }

    /// 从这条会话分叉一条新的。`entry_id` 为 `None` = 从最后一条分叉。
    ///
    /// **body 的键是 `entryId`（驼峰）**，`wire.md`「POST /v1/sessions/:id/fork」写的就是它。
    /// 2026-12-17 之前这里发的是 `entry_id`，引擎当作没给 → 每次都从最后一条分叉
    /// （`at` 永远等于最新 entry），「从这条开分支」整条链路等于不存在。
    ///
    /// 语义：新会话可见的 entry 是 **`id <= at`**（含分叉点这条）；引擎不复制 entry，
    /// 只写 `parent: {conversationId, at}`。会话正忙 → 409（引擎原话照传）。
    pub async fn fork(
        &self,
        id: i64,
        entry_id: Option<i64>,
        name: Option<&str>,
    ) -> Result<Forked, EngineError> {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(rename = "entryId", skip_serializing_if = "Option::is_none")]
            entry_id: Option<i64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            name: Option<&'a str>,
        }
        let resp = self
            .http
            .post(self.url(&format!("v1/sessions/{id}/fork"))?)
            .json(&Body { entry_id, name })
            .send()
            .await?;
        self.json(resp).await
    }

    /// `POST /v1/resources?name=<原文件名>`：裸字节上传（Nous#123 / Desk#73）。
    ///
    /// 名字走 **query**（不做 multipart），用 `append_pair` 做 URL-encode —— 中文、
    /// 空格、`+` / `&` / `#` 都要能原样到引擎。正文一个字节不改，Content-Type 记成
    /// `application/octet-stream`（内核把它存成附件的 mime）。413 / 400 / 503 的
    /// `{error}` 由 [`Self::json`] 原样带出来，不在客户端重试、不静默改名。
    pub async fn resource_upload(
        &self,
        name: &str,
        bytes: &[u8],
    ) -> Result<crate::resource::ResourceRef, EngineError> {
        let mut url = self.url(RESOURCES)?;
        url.query_pairs_mut().append_pair("name", name);
        let resp = self
            .http
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(bytes.to_vec())
            .send()
            .await?;
        self.json(resp).await
    }

    /// `GET /v1/resources/{id}`：附件元数据（回包里 `bytes` / `mime` / `name` 等）。
    /// D4（评审）：这条不再是没有调用点的死代码 —— 用户气泡里的 resource 卡片
    /// 显示原名 / 体积 / mime 就从这里取（失败则退回正文引用里的原名）。
    pub async fn resource_meta(&self, id: &str) -> Result<serde_json::Value, EngineError> {
        let resp = self
            .http
            .get(self.url(&format!("{RESOURCES}/{}", urlencoding(id)))?)
            .send()
            .await?;
        self.json(resp).await
    }

    /// 发一条。`request_id` 是幂等锚，桌面端**必须传**（重发不会答两遍）。
    ///
    /// Desk-A4（#83）：`when_busy` / `on_abort` 按 Nous `SubmissionDraft` 契约透传
    /// （`Some` 才进 body，缺席 = 引擎默认 `queue` / `withdraw`）。协议层保持哑：
    /// 收哪个值、怎么映射是引擎的事（部署引擎收 `queue`/`interrupt`/`followUp`，
    /// `steer`/`reject` 回 400 —— 那由能力门拦在发送之前）。
    pub async fn send_message(
        &self,
        id: i64,
        content: &str,
        request_id: &str,
        when_busy: Option<&str>,
        on_abort: Option<&str>,
    ) -> Result<Submission, EngineError> {
        // **键名必须是 camelCase `requestId`**：内核 `SubmitBody` 是
        // `#[serde(rename_all = "camelCase")]` 且没有 alias，发 `request_id` 会被
        // 当成未知字段**静默丢掉** → 幂等分支根本不进，重发就落两条（Desk#61）。
        // 显式 `rename` 而不是给整份 Body 加 `rename_all`：content 本来就是单个小写词，
        // 显式写出来也免得后人「整理」成 snake。
        #[derive(Serialize)]
        struct Body<'a> {
            content: &'a str,
            #[serde(rename = "requestId")]
            request_id: &'a str,
            #[serde(rename = "whenBusy", skip_serializing_if = "Option::is_none")]
            when_busy: Option<&'a str>,
            #[serde(rename = "onAbort", skip_serializing_if = "Option::is_none")]
            on_abort: Option<&'a str>,
        }
        let resp = self
            .http
            .post(self.url(&format!("v1/sessions/{id}/messages"))?)
            .json(&Body {
                content,
                request_id,
                when_busy,
                on_abort,
            })
            .send()
            .await?;
        self.json(resp).await
    }

    /// 手动重置上下文（Desk-A6 / #85）：`POST /v1/sessions/:id/reset`，
    /// body `{handoff?, requestId}`，回 `{submissionId, entryId, status}`（与 Nous
    /// durable `ResetOutcome` 同形）。
    ///
    /// `handoff: None` = 从零开始；`Some(text)` = 带交接说明起新上下文。后者引擎原样
    /// 写进 `pi.reset` entry 的 `model` —— **Desk 不自己拼摘要**。忙时引擎排进
    /// `pi.inbox`（`status: "queued"`），落地时当前 run 以 `unanswered` + reason
    /// `reset` 结算、排队输入在新 context 里跑（Desk 只转发，语义全在引擎）。
    ///
    /// 入口灰不灰由 `capability.rs` 的 `Feature::Reset` 按 `agent.features.reset`
    /// 拦在发送之前；现在部署引擎还没这个端点（能力 false），点亮归上游接线。
    pub async fn reset_session(
        &self,
        id: i64,
        handoff: Option<&str>,
        request_id: &str,
    ) -> Result<ResetOutcome, EngineError> {
        // 键名 camelCase 同 `send_message`：`requestId` 发 `request_id` 会被
        // 静默丢掉，幂等分支根本不进（Desk#61 同款坑）。
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            handoff: Option<&'a str>,
            #[serde(rename = "requestId")]
            request_id: &'a str,
        }
        let resp = self
            .http
            .post(self.url(&format!("v1/sessions/{id}/reset"))?)
            .json(&Body {
                handoff,
                request_id,
            })
            .send()
            .await?;
        self.json(resp).await
    }

    /// 上下文条目级排除 / 恢复（Desk-A6R1 / #93，内核 Nous#167）：
    /// `POST /v1/sessions/:id/context/exclusions`，body `{action, entryIds, requestId}`，
    /// 回 `{requestId, status, entryId, entryIds}`（[`crate::ContextExclusionsReceipt`]）。
    ///
    /// 一次调用 = 一次提交：引擎要么把整批写进一条 `pi.context-edit` entry，要么一条都不落。
    /// `entry_ids` **原样发**（不排序、不去重 —— 规范顺序是引擎答的），`request_id` 是
    /// 会话级幂等锚：同锚重放回第一次的回执，重试必须带同一个锚。
    ///
    /// 失败**不让这一层翻译**：400 / 404 / 409 的拆包走 [`crate::refusal_of`]（`gaps` 是
    /// 机器可读的缺口表），其余状态原样是 `EngineError::Engine`。首版**忙时 409、不排队**
    /// —— `EngineError::retryable()` 对 409 是 false，别在调用方无条件退避重发。
    ///
    /// 入口灰不灰由 `caps.agent.features.contextExclusions` 决定（Desk 侧那张门在
    /// `capability.rs` 的 `Feature::ContextExclusions`）；今天部署引擎还没有这条端点
    /// （`dead_paths.rs` 记着等票 Nous#167），所以调用点等引擎接线后再接。
    pub async fn set_context_exclusions(
        &self,
        id: i64,
        action: crate::ContextAction,
        entry_ids: &[i64],
        request_id: &str,
    ) -> Result<crate::ContextExclusionsReceipt, EngineError> {
        // 请求体只有一份形状（`ContextExclusionsRequest`）：现场另拼一个 `Body` 会
        // 让「测试断言的那个键名」和「真发出去的键名」变成两份，迟早漂。
        let body = crate::ContextExclusionsRequest::new(action, entry_ids.to_vec(), request_id);
        let resp = self
            .http
            .post(self.url(&format!("v1/sessions/{id}/context/exclusions"))?)
            .json(&body)
            .send()
            .await?;
        self.json(resp).await
    }

    pub async fn abort(&self, id: i64) -> Result<serde_json::Value, EngineError> {
        let resp = self
            .http
            .post(self.url(&format!("v1/sessions/{id}/abort"))?)
            .send()
            .await?;
        self.json(resp).await
    }

    /// 改会话名字：`POST v1/sessions/:id/rename {name}`，回 `{id, name}`。
    ///
    /// 名字是**引擎说了算**的（它 trim、拒空）：回包里的 `name` 才是生效值，
    /// 调用方拿它覆盖本地，别把请求值直接写上去。
    pub async fn rename(&self, id: i64, name: &str) -> Result<Renamed, EngineError> {
        #[derive(Serialize)]
        struct Body<'a> {
            name: &'a str,
        }
        let resp = self
            .http
            .post(self.url(&format!("v1/sessions/{id}/rename"))?)
            .json(&Body { name })
            .send()
            .await?;
        self.json(resp).await
    }

    /// 归档这条会话：复印进归档库 + 写墓碑。回包原样给调用方，不算状态。
    pub async fn archive(&self, id: i64) -> Result<serde_json::Value, EngineError> {
        let resp = self
            .http
            .post(self.url(&format!("v1/sessions/{id}/archive"))?)
            .send()
            .await?;
        self.json(resp).await
    }

    /// 归档库：`GET v1/archive`，按 gen 分组。四态由调用方按引擎给的字段推。
    pub async fn archive_list(&self) -> Result<ArchiveGens, EngineError> {
        let resp = self.http.get(self.url("v1/archive")?).send().await?;
        self.json(resp).await
    }

    /// 打捞：`POST v1/archive/{id}/restore`，body 只有 `{"gen":"..."}` ——
    /// 从哪一份复印件捞回由引擎判，不在这层编业务字段。
    pub async fn restore(&self, id: i64, r#gen: &str) -> Result<serde_json::Value, EngineError> {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(rename = "gen")]
            r#gen: &'a str,
        }
        let resp = self
            .http
            .post(self.url(&format!("v1/archive/{id}/restore"))?)
            .json(&Body { r#gen })
            .send()
            .await?;
        self.json(resp).await
    }

    /// 撕原件：真删会话 + 归档库里的复印件。能不能撕由引擎判，这里只转发。
    pub async fn purge(&self, id: i64) -> Result<serde_json::Value, EngineError> {
        let resp = self
            .http
            .post(self.url(&format!("v1/sessions/{id}/purge"))?)
            .send()
            .await?;
        self.json(resp).await
    }

    pub async fn create(&self, body: &CreateSession) -> Result<CreatedSession, EngineError> {
        let resp = self
            .http
            .post(self.url("v1/sessions")?)
            .json(body)
            .send()
            .await?;
        self.json(resp).await
    }

    /// 改**这条会话**的配置。`skills` / `extensions` 传的是**相对改法**
    /// （`{add:[], remove:[]}` 对象）——**相对改法是调用方的活，引擎只做合并**：
    /// 引擎只把 `add` / `remove` 各自并进当前集合，不读当前值来反推差集。
    /// 发完整数组会被引擎当非对象静默跳过（回包原样、界面弹回，`#77`）。
    ///
    /// 回包是**生效值**，不是请求值 —— 调用方要拿它覆盖本地会话的 `skills`，
    /// 而不是自己把改的值写上去（换了模型，服务端会把档位按新模型重夹）。
    pub async fn config(&self, id: i64, patch: &ConfigPatch) -> Result<SessionConfig, EngineError> {
        let resp = self
            .http
            .post(self.url(&format!("v1/sessions/{id}/config"))?)
            .json(patch)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `GET /v1/presets/{section}`：roster，清单即详情。
    /// 引擎的字段名是 `items`，类型里用 alias 收下；未知字段原样透传。
    pub async fn presets(&self, section: &str) -> Result<Presets, EngineError> {
        let resp = self
            .http
            .get(self.url(&format!("v1/presets/{section}"))?)
            .send()
            .await?;
        self.json(resp).await
    }

    /// 触发器清单（终极模板的「什么时候发起」从这儿挑）。
    pub async fn triggers(&self) -> Result<Triggers, EngineError> {
        let resp = self.http.get(self.url("v1/triggers")?).send().await?;
        self.json(resp).await
    }

    /// `GET /v1/presets/{section}/{name}`：原文 + ETag（version）。
    /// 回包是 `{section, name, version, sha, preset}`，ETag 同时在 header 和 body 里；
    /// 这里把它收成编辑器一直用的 `PresetFile`（`etag` = version 字符串）。
    pub async fn preset_get(
        &self,
        section: &str,
        name: &str,
    ) -> Result<PresetFile, EngineError> {
        let resp = self
            .http
            .get(self.url(&format!("v1/presets/{section}/{name}"))?)
            .send()
            .await?;
        let etag_header = resp
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim_matches('"'))
            .map(str::to_owned);
        let v: serde_json::Value = self.json(resp).await?;
        let version = v
            .get("version")
            .and_then(|n| n.as_u64().or_else(|| n.as_i64().and_then(|i| u64::try_from(i).ok())))
            .map(|n| n.to_string())
            .or(etag_header)
            .unwrap_or_default();
        let preset = v.get("preset").cloned().unwrap_or(serde_json::Value::Null);
        Ok(PresetFile {
            name: name.to_string(),
            path: "preset.json".to_string(),
            text: serde_json::to_string_pretty(&preset).unwrap_or_default() + "\n",
            etag: version,
            extra: v
                .as_object()
                .map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default(),
        })
    }

    /// `POST /v1/presets/{section}/create`：起手式三种（整份 `spec` / `from: "device"` / 空白）。
    ///
    /// 引擎会盖 `v` / `name` / `summary` / `category`，并在落盘前过形状闸（终极模板还过引用闸）。
    /// 回包是 `{ ok, section, name, categories }` —— 客户端只当回执。
    pub async fn preset_create(
        &self,
        section: &str,
        body: &NewPreset,
    ) -> Result<serde_json::Value, EngineError> {
        let resp = self
            .http
            .post(self.url(&format!("v1/presets/{section}/create"))?)
            .json(body)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `POST /v1/presets/{section}/validate`：只读校验，回形状闸 + 引用闸 + `resolved`。
    ///
    /// 体是 `{spec}` —— 编辑器校验的是**还没保存的草稿**，所以不能拿 `?name=` 去读盘上旧值。
    /// 引擎的 `ok` / 老内核的 `valid` 两个键都收（同一个意思，换内核那一下不炸）。
    pub async fn preset_validate(
        &self,
        section: &str,
        spec: &serde_json::Value,
    ) -> Result<PresetValidation, EngineError> {
        let resp = self
            .http
            .post(self.url(&format!("v1/presets/{section}/validate"))?)
            .json(&serde_json::json!({ "spec": spec }))
            .send()
            .await?;
        let v: serde_json::Value = self.json(resp).await?;
        Ok(validation_from(&v))
    }

    /// `PUT /v1/presets/{section}/{name}`：建或覆盖。`body` 是**整份预设**（不含 requestId，
    /// 这里统一补上），`etag` 原样塞进 `If-Match`；`dry_run=1` 只校验不落盘。
    pub async fn preset_put(
        &self,
        section: &str,
        name: &str,
        body: &serde_json::Value,
        request_id: &str,
        etag: Option<&str>,
        dry_run: bool,
    ) -> Result<serde_json::Value, EngineError> {
        let mut url = self.url(&format!("v1/presets/{section}/{name}"))?;
        if dry_run {
            url.query_pairs_mut().append_pair("dry_run", "1");
        }
        let mut body = body.clone();
        if let Some(obj) = body.as_object_mut() {
            obj.insert("requestId".to_string(), serde_json::json!(request_id));
        }
        let mut req = self.http.put(url).json(&body);
        if let Some(etag) = etag.filter(|e| !e.is_empty()) {
            req = req.header(reqwest::header::IF_MATCH, etag);
        }
        self.json(req.send().await?).await
    }

    /// `DELETE /v1/presets/{section}/{name}`：软删（archived），不抹盘上文件。
    pub async fn preset_delete(
        &self,
        section: &str,
        name: &str,
    ) -> Result<(), EngineError> {
        let resp = self
            .http
            .delete(self.url(&format!("v1/presets/{section}/{name}"))?)
            .send()
            .await?;
        if !resp.status().is_success() {
            let _: serde_json::Value = self.json(resp).await?;
        }
        Ok(())
    }

    /// `PATCH /v1/presets/{section}/{name}`：元数据位（archived / name / category / order）。
    /// `body` 是补丁本身，`requestId` 这里统一补。
    pub async fn preset_patch(
        &self,
        section: &str,
        name: &str,
        body: &serde_json::Value,
        request_id: &str,
    ) -> Result<serde_json::Value, EngineError> {
        let mut body = body.clone();
        if let Some(obj) = body.as_object_mut() {
            obj.insert("requestId".to_string(), serde_json::json!(request_id));
        }
        let resp = self
            .http
            .patch(self.url(&format!("v1/presets/{section}/{name}"))?)
            .json(&body)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `POST /v1/presets/{section}/{name}/copy`，body `{name, requestId}`。
    pub async fn preset_copy(
        &self,
        section: &str,
        name: &str,
        to: &str,
        request_id: &str,
    ) -> Result<serde_json::Value, EngineError> {
        #[derive(Serialize)]
        struct Body<'a> {
            name: &'a str,
            request_id: &'a str,
        }
        let resp = self
            .http
            .post(self.url(&format!("v1/presets/{section}/{name}/copy"))?)
            .json(&Body { name: to, request_id })
            .send()
            .await?;
        self.json(resp).await
    }

    /// `PUT /v1/presets/{section}/order`：整段顺序（一次落盘一次提交）。
    pub async fn preset_order(
        &self,
        section: &str,
        order: Vec<String>,
        request_id: &str,
    ) -> Result<ReorderedPreset, EngineError> {
        #[derive(Serialize)]
        struct Body<'a> {
            order: &'a [String],
            request_id: &'a str,
        }
        let resp = self
            .http
            .put(self.url(&format!("v1/presets/{section}/order"))?)
            .json(&Body { order: &order, request_id })
            .send()
            .await?;
        self.json(resp).await
    }

    /// `GET /v1/presets/{section}/categories`：段内类别名册（含零计数类别）。
    pub async fn preset_categories(&self, section: &str) -> Result<CategoriesResult, EngineError> {
        let resp = self
            .http
            .get(self.url(&format!("v1/presets/{section}/categories"))?)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `POST /v1/presets/{section}/categories`：段内类别**词表**的增 / 改名 / 删。
    ///
    /// 与 `PATCH /v1/presets/{section}/{name}` 的 `category` 位不是一件事：那个给一条预设
    /// 挂类别，这个动词表 `categories.json`；`rename` / `remove` 会连带改写所有挂着它的
    /// 预设，所以是宽操作。桌面端三个 op 都接了（新建 / 改名 / 删除），
    /// 拖类别挪层级也走 `rename` —— 引擎按前缀改词表和每条预设的 `category`。
    ///
    /// `request_id` 跟其他写端点一样必带（一次用户动作一个锚）。
    pub async fn preset_categories_op(
        &self,
        section: &str,
        op: &str,
        name: &str,
        to: Option<&str>,
        request_id: &str,
    ) -> Result<CategoriesResult, EngineError> {
        let resp = self
            .http
            .post(self.url(&format!("v1/presets/{section}/categories"))?)
            .json(&serde_json::json!({ "op": op, "name": name, "to": to, "requestId": request_id }))
            .send()
            .await?;
        self.json(resp).await
    }

    /// `GET /v1/presets/{section}/{name}/revisions`：引擎内修订清单。
    pub async fn preset_revisions(
        &self,
        section: &str,
        name: &str,
    ) -> Result<serde_json::Value, EngineError> {
        let resp = self
            .http
            .get(self.url(&format!("v1/presets/{section}/{name}/revisions"))?)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `GET /v1/presets/{section}/{name}/revisions/{n}`：某一版原文。
    pub async fn preset_revision(
        &self,
        section: &str,
        name: &str,
        n: i64,
    ) -> Result<serde_json::Value, EngineError> {
        let resp = self
            .http
            .get(self.url(&format!("v1/presets/{section}/{name}/revisions/{n}"))?)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `POST /v1/presets/{section}/{name}/rollback`，body `{n, requestId}`。
    pub async fn preset_rollback(
        &self,
        section: &str,
        name: &str,
        n: i64,
        request_id: &str,
    ) -> Result<serde_json::Value, EngineError> {
        #[derive(Serialize)]
        struct Body {
            n: i64,
            request_id: String,
        }
        let resp = self
            .http
            .post(self.url(&format!("v1/presets/{section}/{name}/rollback"))?)
            .json(&Body { n, request_id: request_id.to_owned() })
            .send()
            .await?;
        self.json(resp).await
    }

    /// `GET /v1/presets/model`：能引用的模型清单。
    pub async fn preset_models(&self) -> Result<serde_json::Value, EngineError> {
        let resp = self.http.get(self.url("v1/presets/model")?).send().await?;
        self.json(resp).await
    }

    // ── 发布预留（Nous#75，不是 presets 的 12 条之一）───────────────
    //
    // `POST /v1/presets/.../publish` 不存在。发布 = 保存后把路径交给私库 commit，
    // 再单独读私库 git history —— 引擎内 revisions 与私库 git history 是两件事。

    /// `POST /v1/repos/presets/commit`：提交已保存的路径。预留调用点。
    pub async fn preset_repo_commit(
        &self,
        paths: Vec<String>,
        message: &str,
        request_id: &str,
    ) -> Result<serde_json::Value, EngineError> {
        #[derive(Serialize)]
        struct Body<'a> {
            paths: &'a [String],
            message: &'a str,
            request_id: &'a str,
        }
        let resp = self
            .http
            .post(self.url("v1/repos/presets/commit")?)
            .json(&Body { paths: &paths, message, request_id })
            .send()
            .await?;
        self.json(resp).await
    }

    /// `GET /v1/repos/presets/history`：私库 git 历史（与引擎内 revisions 分开显示）。
    pub async fn preset_repo_history(&self) -> Result<serde_json::Value, EngineError> {
        let resp = self
            .http
            .get(self.url("v1/repos/presets/history")?)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `GET /v1/combos/{section}`：一段的组合清单。开着没开、能不能跑都由引擎算好，
    /// 客户端只显示。段与 `presets` 同两个值（`Session-Template` / `Ultimate-Template`）。
    pub async fn combos(&self, section: &str) -> Result<Combos, EngineError> {
        let resp = self
            .http
            .get(self.url(&format!("v1/combos/{section}"))?)
            .send()
            .await?;
        self.json(resp).await
    }

    /// `PATCH /v1/combos/{section}/{name}`：只翻 `enabled` 那一位，不碰别的字段、别的组合。
    ///
    /// 必带 `If-Match`（版本不匹配 → 412）与 `requestId`（幂等锚：重放回第一次回执）。
    /// 回包是**平铺的一条** `Combo`，不是 `{combo:{…}}`。
    pub async fn set_combo_enabled(
        &self,
        section: &str,
        name: &str,
        enabled: bool,
        version: &str,
        request_id: &str,
    ) -> Result<ComboChanged, EngineError> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            enabled: bool,
            request_id: &'a str,
        }
        let resp = self
            .http
            .patch(self.url(&format!("v1/combos/{section}/{name}"))?)
            .header(reqwest::header::IF_MATCH, version)
            .json(&Body { enabled, request_id })
            .send()
            .await?;
        self.json(resp).await
    }

    pub async fn selection(&self) -> Result<serde_json::Value, EngineError> {
        let resp = self.http.get(self.url("v1/selection")?).send().await?;
        self.json(resp).await
    }

    pub async fn set_selection(&self, id: Option<i64>) -> Result<serde_json::Value, EngineError> {
        #[derive(Serialize)]
        struct Body {
            id: Option<i64>,
        }
        let resp = self
            .http
            .post(self.url("v1/selection")?)
            .json(&Body { id })
            .send()
            .await?;
        self.json(resp).await
    }

    /// SSE。拿到的是**带信封**的帧流（`Frame` = 事件体 + `sessionId`/`seq`/`seqFrom`），
    /// 合帧是 UI 层的事。
    ///
    /// 每帧的 `seq` 是**提交序**，跳号不是丢帧（一条提交可以产 0 帧）。唯一认丢帧的方式
    /// 是这条流结束 —— 服务端在慢消费者 `Lagged` 时**关流**（`#156` §3），调用方重连
    /// 拿新 `snapshot`，那是**替换基线**而不是叠加。
    pub async fn events(
        &self,
        id: i64,
    ) -> Result<impl Stream<Item = Result<Frame, SseError>>, EngineError> {
        let resp = self
            .sse
            .get(self.url(&format!("v1/sessions/{id}/events"))?)
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let text = resp.text().await?;
            return Err(EngineError::Engine {
                status,
                message: text.chars().take(200).collect(),
                body: Some(text),
            });
        }
        Ok(crate::sse::parse(resp.bytes_stream()))
    }

    // ── 资源仓写接口 ─────────────────────────────────────────────────────
    //
    // 端点照 qrd3wh 源码（skills-api.js / prompts-api.js / server.js 头注释）。
    // 这一层是哑的：路径白名单 + body 原样转发 + `{error}` 原样带出来，
    // 不校验名字、不算状态、不替引擎决定能不能发布。

    /// 三个资源仓的路径前缀。未知仓在发 HTTP 之前就挡掉 ——
    /// 不让调用点拼出一个引擎不认识的地址还假装成功了。
    fn resource_root(kind: &str) -> Result<&'static str, EngineError> {
        match kind {
            "skills" => Ok("v1/skills"),
            "prompts" => Ok("v1/prompts"),
            "extensions" => Ok("v1/extensions"),
            other => Err(EngineError::Engine {
                status: 400,
                message: format!("未知资源仓：{other}"),
                body: None,
            }),
        }
    }

    /// 资源仓的哑请求：方法 / 路径 / query / body 全由调用方给，回包原样 `Value`。
    /// 具体方法只是这层的一层薄壳，新增端点不用再碰 HTTP。
    pub async fn resource_req(
        &self,
        method: reqwest::Method,
        kind: &str,
        op: &str,
        query: &[(&str, &str)],
        body: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value, EngineError> {
        self.resource_call(method, kind, op, query, body).await
    }

    /// 跟 `resource_req` 同一条路，但直接解析成调用方要的类型。
    async fn resource_call<T: serde::de::DeserializeOwned>(
        &self,
        method: reqwest::Method,
        kind: &str,
        op: &str,
        query: &[(&str, &str)],
        body: Option<&serde_json::Value>,
    ) -> Result<T, EngineError> {
        let root = Self::resource_root(kind)?;
        let mut url = self.url(&format!("{root}/{op}"))?;
        if !query.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(query.iter().copied());
        }
        let mut req = self.http.request(method, url);
        if let Some(body) = body {
            req = req.json(body);
        }
        self.json(req.send().await?).await
    }

    /// 把调用方的 body 结构体转成 JSON。转不出来算调用方的错（400 语义），
    /// 不假装是网络问题。
    fn body_json<B: serde::Serialize + ?Sized>(
        body: &B,
    ) -> Result<serde_json::Value, EngineError> {
        serde_json::to_value(body).map_err(|e| EngineError::Engine {
            status: 400,
            message: format!("请求体序列化不了：{e}"),
            body: None,
        })
    }

    /// `POST /v1/{skills,prompts,extensions}/create`。
    /// 校验（名字 / 必填项）全在引擎，这边一个字都不改 —— 收 `NewSkill` /
    /// `NewPrompt` / `NewExtension`，也收裸 `serde_json::Value`（测试和边角用）。
    pub async fn skill_create<B: serde::Serialize + ?Sized>(
        &self,
        body: &B,
    ) -> Result<serde_json::Value, EngineError> {
        let v = Self::body_json(body)?;
        self.resource_call(reqwest::Method::POST, "skills", "create", &[], Some(&v))
            .await
    }

    pub async fn prompt_create<B: serde::Serialize + ?Sized>(
        &self,
        body: &B,
    ) -> Result<serde_json::Value, EngineError> {
        let v = Self::body_json(body)?;
        self.resource_call(reqwest::Method::POST, "prompts", "create", &[], Some(&v))
            .await
    }

    pub async fn extension_create<B: serde::Serialize + ?Sized>(
        &self,
        body: &B,
    ) -> Result<serde_json::Value, EngineError> {
        let v = Self::body_json(body)?;
        self.resource_call(reqwest::Method::POST, "extensions", "create", &[], Some(&v))
            .await
    }

    /// `PUT /v1/{kind}/file` —— 写一个文件，只落盘不提交。
    pub async fn resource_file_put<B: serde::Serialize + ?Sized>(
        &self,
        kind: &str,
        body: &B,
    ) -> Result<serde_json::Value, EngineError> {
        let v = Self::body_json(body)?;
        self.resource_call(reqwest::Method::PUT, kind, "file", &[], Some(&v))
            .await
    }

    /// `POST /v1/extensions/install`：从私库装回一份（垃圾站恢复走这条，Desk#68）。
    ///
    /// 与 `uninstall` 一样是「对某一条做点什么」，但**锚要能带**：批量恢复每条都要一个
    /// 幂等锚（重放不互相顶掉）。内核的 `NameBody` 现在只认 `name`，多带的 `request_id`
    /// 会被 serde 忽略 —— 形状先对上，内核哪天收锚客户端不用再发一版（同 `坑.md` 2026-12-05）。
    pub async fn ext_install(
        &self,
        name: &str,
        request_id: Option<&str>,
    ) -> Result<serde_json::Value, EngineError> {
        let body = match request_id.filter(|r| !r.trim().is_empty()) {
            Some(rid) => serde_json::json!({ "name": name, "request_id": rid }),
            None => serde_json::json!({ "name": name }),
        };
        self.resource_call(reqwest::Method::POST, "extensions", "install", &[], Some(&body))
            .await
    }

    /// 一次「对某一条做点什么」的写操作：`archive` / `restore` / `purge` /
    /// `install` / `uninstall` / `reload` / `sessions` 那些都是同形状
    /// （`POST /v1/{kind}/{op}`，body `{"name": …}`）。UI 层不用知道动词。
    pub async fn resource_op<B: serde::Serialize + ?Sized>(
        &self,
        kind: &str,
        op: &str,
        body: &B,
    ) -> Result<serde_json::Value, EngineError> {
        let v = Self::body_json(body)?;
        self.resource_call(reqwest::Method::POST, kind, op, &[], Some(&v))
            .await
    }

    /// `PUT /v1/{kind}/file` 的类型化版本：body 是 `SaveFile`（带 `base` 才算并发安全）。
    pub async fn resource_save(
        &self,
        kind: &str,
        body: &crate::resource::SaveFile<'_>,
    ) -> Result<serde_json::Value, EngineError> {
        self.resource_file_put(kind, body).await
    }

    /// `POST /v1/{kind}/publish`。message 省掉就不发这个键（引擎有默认文案）。
    pub async fn resource_publish(
        &self,
        kind: &str,
        message: Option<&str>,
    ) -> Result<serde_json::Value, EngineError> {
        let body = match message {
            Some(m) => serde_json::json!({ "message": m }),
            None => serde_json::json!({}),
        };
        self.resource_req(reqwest::Method::POST, kind, "publish", &[], Some(&body))
            .await
    }

    /// `GET /v1/{kind}/files?name=`。
    pub async fn resource_files(
        &self,
        kind: &str,
        name: &str,
    ) -> Result<serde_json::Value, EngineError> {
        self.resource_req(reqwest::Method::GET, kind, "files", &[("name", name)], None)
            .await
    }

    /// `GET /v1/{kind}/files?name=` —— 类型化。
    pub async fn resource_file_list(
        &self,
        kind: &str,
        name: &str,
    ) -> Result<crate::resource::ResourceFiles, EngineError> {
        self.resource_call(
            reqwest::Method::GET,
            kind,
            "files",
            &[("name", name)],
            None,
        )
        .await
    }

    /// `GET /v1/{kind}/file?name=&path=` —— 类型化（带 `etag`，写回时当 `base`）。
    pub async fn resource_file_read(
        &self,
        kind: &str,
        name: &str,
        path: &str,
    ) -> Result<crate::resource::ResourceFile, EngineError> {
        self.resource_call(
            reqwest::Method::GET,
            kind,
            "file",
            &[("name", name), ("path", path)],
            None,
        )
        .await
    }

    /// `GET /v1/{kind}/file?name=&path=`。
    pub async fn resource_file_get(
        &self,
        kind: &str,
        name: &str,
        path: &str,
    ) -> Result<serde_json::Value, EngineError> {
        self.resource_req(
            reqwest::Method::GET,
            kind,
            "file",
            &[("name", name), ("path", path)],
            None,
        )
        .await
    }
}

/// 批量写操作的**唯一**实现：一个名字一次单条请求，并发打出去再逐条收回。
///
/// Desk#68 的三条批量（归档 / 换类别 / 垃圾站恢复）都走这里 —— 以前三处各拼一遍
/// 「并发 N 次 + join_all」，三份长得像、错起来只错一份（评审 B1）。
///
/// 约定（三条一致，不再各说各的）：
/// - 顺序跟 `names` 一致（`join_all` 保序），UI 逐行点名时不用再对一次名字；
/// - 成败逐条留在返回值里，失败不回滚已成功的那些（单条端点自身幂等）；
/// - 空名单一个请求都不打（`join_all` 对空迭代器不产生任何 future）。
pub(crate) async fn run_many<F, Fut>(
    names: &[String],
    call: F,
) -> Vec<(String, Result<serde_json::Value, EngineError>)>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<serde_json::Value, EngineError>>,
{
    let jobs = names.iter().map(|name| {
        let name = name.clone();
        let fut = call(name.clone());
        async move { (name, fut.await) }
    });
    futures_util::future::join_all(jobs).await
}

/// 私库仓名 → `/v1/repos/…` 的路径前缀。**只在这里写字面量**：
/// 台账扫描器按前缀认账（`v1/repos/skills` 能匹配 `v1/repos/skills/status`）。
fn repo_base(repo: &str) -> Result<&'static str, EngineError> {
    match repo {
        "presets" => Ok("v1/repos/presets"),
        "skills" => Ok("v1/repos/skills"),
        "prompts" => Ok("v1/repos/prompts"),
        "extend" => Ok("v1/repos/extend"),
        other => Err(EngineError::Engine {
            status: 400,
            message: format!("未知私库：{other}"),
            body: None,
        }),
    }
}

/// 引擎客户端会发的所有路径模板。只列路径字面量，不带 query / body。
/// `Desk#13` 判据 1 的真相源：这里出现、却不在引擎路由也不在白名单的，
/// 就是一条偷偷复活、必打 404 的死调用。
///
/// **只写 canonical（default 别名）形状**（Desk#106）：库维度路径
/// `/v1/databases/:db/*` 由 [`crate::scope::scoped_template`] 从这里派生 ——
/// 引擎 `_routes` 不含 scoped 路由（Nous#177），所以夹具 / 漂移清单里也不该有它们。
///
/// **只有这一张表。** 曾经为 Desk#67 另开过 `EXT_HISTORY_PATHS`（怕扫描器把表里的行
/// 当成「源码里还有一处没进账的调用点」），结果两张表说同一件事：改一张漏一张，
/// 而扫描器其实只按**前缀**认账（`v1/repos/extend` 能覆盖 `…/history` / `…/rollback`），
/// 所以那两条本来就该在这里（Desk#67/#68/#70 评审 A）。
pub const CLIENT_PATHS: &[(&str, &str)] = &[
    ("GET", "v1/databases"),
    ("GET", "v1/device"),
    ("GET", "v1/capabilities"),
    ("GET", "v1/plugins/:name/readme"),
    ("GET", "v1/modules/graph"),
    ("GET", "v1/modules/updates"),
    ("POST", "v1/modules/{name}/enabled"),
    ("GET", "v1/models"),
    ("PUT", "v1/default"),
    ("GET", "v1/skills"),
    ("GET", "v1/prompts"),
    ("POST", "v1/skills/create"),
    ("GET", "v1/skills/files"),
    ("GET", "v1/skills/file"),
    ("PUT", "v1/skills/file"),
    ("POST", "v1/skills/publish"),
    ("POST", "v1/prompts/create"),
    ("GET", "v1/prompts/files"),
    ("GET", "v1/prompts/file"),
    ("PUT", "v1/prompts/file"),
    ("POST", "v1/prompts/publish"),
    ("POST", "v1/extensions/create"),
    ("GET", "v1/extensions/files"),
    ("GET", "v1/extensions/file"),
    ("PUT", "v1/extensions/file"),
    ("POST", "v1/extensions/publish"),
    ("GET", "v1/extensions"),
    ("GET", "v1/extensions/refs"),
    ("GET", "v1/elements"),
    ("GET", "v1/elements/{kind}"),
    ("GET", "v1/elements/{kind}/{id}"),
    ("PUT", "v1/elements/{kind}/{id}"),
    ("POST", "v1/elements/{kind}"),
    ("DELETE", "v1/elements/{kind}/{id}"),
    ("POST", "v1/elements/{kind}/{id}/lock"),
    ("POST", "v1/elements/push"),
    ("GET", "v1/extensions/categories"),
    ("POST", "v1/extensions/categories"),
    ("GET", "v1/extensions/trash"),
    ("POST", "v1/extensions/trash/purge"),
    ("POST", "v1/extensions/reload"),
    ("POST", "v1/extensions/probe"),
    ("POST", "v1/extensions/duplicate"),
    ("POST", "v1/extensions/category"),
    ("GET", "v1/repos/extend/variants"),
    ("GET", "v1/repos/extend/archive"),
    // 底部仓片（Desk#23）：每段的 git 状态 / 待提交单元。
    ("GET", "v1/repos/skills/status"),
    ("GET", "v1/repos/prompts/status"),
    ("GET", "v1/repos/extend/status"),
    ("GET", "v1/repos/skills/pending"),
    ("GET", "v1/repos/prompts/pending"),
    ("GET", "v1/repos/extend/pending"),
    ("GET", "v1/repos/extend/history"),
    ("POST", "v1/repos/extend/rollback"),
    ("POST", "v1/repos/skills/archive"),
    ("POST", "v1/repos/skills/restore"),
    ("POST", "v1/repos/skills/purge"),
    ("POST", "v1/repos/prompts/archive"),
    ("POST", "v1/repos/prompts/restore"),
    ("POST", "v1/repos/prompts/purge"),
    ("POST", "v1/repos/extend/archive"),
    ("POST", "v1/repos/extend/restore"),
    ("POST", "v1/repos/extend/purge"),
    ("POST", "v1/repos/extend/variants/bind"),
    ("POST", "v1/repos/extend/variants/branch"),
    ("POST", "v1/repos/extend/variants/unbind"),
    ("POST", "v1/repos/extend/variants/publish"),
    ("POST", "v1/repos/extend/variants/prune"),
    ("GET", "v1/machines"),
    ("GET", "v1/fs/dirs"),
    ("GET", "v1/sessions"),
    ("POST", "v1/sessions"),
    ("GET", "v1/sessions/:id/entries"),
    ("GET", "v1/unread"),
    // Nous#123 / Desk#73：附件（裸字节上传 + 元数据读）。
    ("POST", "v1/resources"),
    ("GET", "v1/resources/:id"),
    ("POST", "v1/read/:id"),
    ("POST", "v1/sessions/:id/fork"),
    ("POST", "v1/sessions/:id/messages"),
    ("POST", "v1/sessions/:id/abort"),
    ("POST", "v1/sessions/:id/rename"),
    ("POST", "v1/sessions/:id/archive"),
    ("GET", "v1/archive"),
    ("POST", "v1/archive/:id/restore"),
    ("POST", "v1/sessions/:id/purge"),
    ("POST", "v1/sessions/:id/config"),
    ("GET", "v1/presets/{section}"),
    ("GET", "v1/presets/{section}/{name}"),
    ("PUT", "v1/presets/{section}/{name}"),
    ("DELETE", "v1/presets/{section}/{name}"),
    ("PATCH", "v1/presets/{section}/{name}"),
    ("POST", "v1/presets/{section}/{name}/copy"),
    ("PUT", "v1/presets/{section}/order"),
    ("GET", "v1/presets/{section}/categories"),
    ("POST", "v1/presets/{section}/categories"),
    ("POST", "v1/presets/{section}/create"),
    ("POST", "v1/presets/{section}/validate"),
    ("GET", "v1/presets/{section}/{name}/revisions"),
    ("GET", "v1/presets/{section}/{name}/revisions/{n}"),
    ("POST", "v1/presets/{section}/{name}/rollback"),
    ("GET", "v1/presets/model"),
    ("POST", "v1/repos/presets/commit"),
    ("GET", "v1/repos/presets/history"),
    ("GET", "v1/triggers"),
    ("GET", "v1/trigger-projects"),
    ("GET", "v1/trigger-projects/files"),
    ("GET", "v1/trigger-projects/file"),
    ("PUT", "v1/trigger-projects/file"),
    ("POST", "v1/trigger-projects/create"),
    ("POST", "v1/trigger-projects/publish"),
    // Desk#66：清单校验（引擎半边 Nous#115）。草稿进、问题出行号，不落盘不编译。
    ("POST", "v1/trigger-projects/validate"),
    // Desk#40：试跑（引擎半边 Nous#108）。跑工作区那一版、不落盘不提交。
    ("POST", "v1/trigger-projects/test"),
    ("POST", "v1/trigger-projects/archive"),
    ("POST", "v1/trigger-projects/restore"),
    ("POST", "v1/trigger-projects/purge"),
    ("POST", "v1/trigger-projects/category"),
    ("GET", "v1/trigger-projects/order"),
    ("PUT", "v1/trigger-projects/order"),
    ("GET", "v1/trigger-projects/categories"),
    ("POST", "v1/trigger-projects/categories"),
    ("POST", "v1/trigger-projects/sync"),
    // Desk#36：发布历史 + 一键回滚（引擎半边 Nous#107）。
    ("GET", "v1/trigger-projects/history"),
    ("POST", "v1/trigger-projects/rollback"),
    // Desk#69：发布前的引用面（引擎半边 Nous#117）。名字走**路径段**，不是 query。
    ("GET", "v1/trigger-projects/{name}/preflight"),
    ("GET", "v1/combos/{section}"),
    ("PATCH", "v1/combos/{section}/{name}"),
    ("GET", "v1/selection"),
    ("POST", "v1/selection"),
    ("GET", "v1/sessions/:id/events"),
    // #79 / Nous#139（B2）：signal 投递。审批门、park 唤醒都走这一条 ——
    // 客户端**不**在 `Sessions` 模块 enabled 上猜它有没有，`capabilities.agent.features.signals`
    // 才是门（`capability.rs` 的 `Feature::Signals`）。
    ("POST", "v1/tasks/:id/signal"),
];
/// `EngineClient::client_paths_manifest` 的自由函数别名（静态清单用）。
pub fn client_paths() -> &'static [(&'static str, &'static str)] {
    CLIENT_PATHS
}

/// 协议层会打的路径的**库维度形状**（`v1/databases/{db}/...`），给 Desk#107 的路径
/// 登记 / 能力探针对齐用。
///
/// 从五个客户端各自的清单派生（`CLIENT_PATHS` + stats + pin + signal）：不另开一张
/// 手写表，改一处两边一起动。全局件不在内 —— `_routes` 里也不该出现 scoped 路由
/// （引擎 Nous#177 明说它们不进端点集），所以夹具 / 漂移清单都不该加它们。
pub fn scoped_client_paths() -> Vec<(&'static str, String)> {
    CLIENT_PATHS
        .iter()
        .chain(crate::console::STATS_PATHS.iter())
        .chain(crate::pins::PIN_PATHS.iter())
        .chain(crate::agent::SIGNAL_PATHS.iter())
        .filter(|(_, path)| crate::scope::is_scoped(path))
        .map(|(method, path)| (*method, crate::scope::scoped_template(path)))
        .collect()
}

/// `/validate` / `/resolve` 回包 → `PresetValidation`。`ok` 与老内核的 `valid` 同义。
pub fn validation_from(v: &serde_json::Value) -> PresetValidation {
    let arr = |key: &str| {
        v.get(key)
            .and_then(|a| a.as_array())
            .cloned()
            .unwrap_or_default()
    };
    PresetValidation {
        ok: v
            .get("ok")
            .and_then(|b| b.as_bool())
            .or_else(|| v.get("valid").and_then(|b| b.as_bool()))
            .unwrap_or(false),
        errors: arr("errors"),
        warnings: arr("warnings"),
        resolved: v.get("resolved").cloned().filter(|r| !r.is_null()),
        extra: Default::default(),
    }
}

/// 元素库的根路径。**只在这里写一次字面量**：`dead_paths.rs` 的字面量审计
/// 会把源码里的 `v1/...` 与引擎夹具比对，拼在 `format!` 里的半截路径它看不见，
/// 那正是我们要的 —— 模板的真相在 `CLIENT_PATHS` 里，一条不少。
const ELEMENTS: &str = "v1/elements";

/// 附件端点前缀。只在这里写字面量：`dead_paths` 的源码扫描器按前缀认账，
/// 拼在 `format!` 里的半截路径（`v1/resources/{id}`）会被误读成 `v1/resources/{op}`。
const RESOURCES: &str = "v1/resources";

/// 元素库的单条路径。`id` 就是文件名，但仍编码：不对未来形状设限，也防 `/` 穿越。
fn element_url(kind: ElementKind, id: &str) -> String {
    format!("{ELEMENTS}/{}/{}", kind.dir(), urlencoding(id))
}

/// 写请求体：`{ fields, base?, requestId? }`。空值不出现（服务端按缺省处理）。
fn element_body(
    fields: &serde_json::Value,
    base: Option<&str>,
    request_id: Option<&str>,
) -> serde_json::Value {
    let mut body = serde_json::json!({ "fields": fields });
    if let Some(base) = base.filter(|b| !b.is_empty()) {
        body["base"] = serde_json::Value::String(base.to_string());
    }
    if let Some(rid) = request_id.filter(|r| !r.trim().is_empty()) {
        body["requestId"] = serde_json::Value::String(rid.to_string());
    }
    body
}

#[cfg(test)]
mod 批量与登记表 {
    use super::*;

    /// Desk#67/#68/#70 评审 A：**只有一张登记表**。曾经另开的 `EXT_HISTORY_PATHS`
    /// 和 `CLIENT_PATHS` 说同一件事 —— 改一张漏一张，注释还写着「manifest 会露两张表」。
    /// 这条哨兵钉死「不许再出现第二张表」：历史 / 回滚两条就在 `CLIENT_PATHS` 里，
    /// 且各只出现一次（重复登记等于台账记两次）。
    #[test]
    fn 登记表只有一张且历史回滚各一条() {
        for (method, path) in [
            ("GET", "v1/repos/extend/history"),
            ("POST", "v1/repos/extend/rollback"),
        ] {
            let hits = CLIENT_PATHS
                .iter()
                .filter(|(m, p)| *m == method && *p == path)
                .count();
            assert_eq!(hits, 1, "{method} {path} 在 CLIENT_PATHS 里该恰好一条，实际 {hits}");
        }
        // `client_paths_manifest()` 就是这张表本身（没有第二份要拼）。
        assert_eq!(client_paths().len(), CLIENT_PATHS.len());
    }

    /// Desk#68 评审 B1/B2：三条批量走同一个 `run_many`，**每条都带锚**，
    /// 且顺序跟名单一致（`join_all` 保序，UI 逐行点名不用再对名字）。
    ///
    /// 这里不碰网络：`run_many` 自己只做「并发 + 保序 + 逐条收结果」，
    /// 请求面在 `crates/nousdesk/tests/ext_batch.rs`。
    #[tokio::test]
    async fn run_many_保序且逐条收结果() {
        let names = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let out = run_many(&names, |name| async move {
            if name == "b" {
                Err(EngineError::Engine {
                    status: 409,
                    message: "正在发布".to_string(),
                    body: None,
                })
            } else {
                Ok(serde_json::json!({ "name": name }))
            }
        })
        .await;
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].0, "a");
        assert!(out[0].1.is_ok());
        assert_eq!(out[1].0, "b", "失败的那条也在原位");
        assert!(out[1].1.is_err());
        assert_eq!(out[2].0, "c");
        assert!(out[2].1.is_ok());
    }

    #[tokio::test]
    async fn run_many_空名单零请求() {
        let out = run_many(&[], |_| async move {
            panic!("空名单不该发出任何一次调用");
            #[allow(unreachable_code)]
            Ok(serde_json::json!({}))
        })
        .await;
        assert!(out.is_empty());
    }
}

/// `entries` 的分页查询串。**只做 URL-encode**：`cursor` 是引擎的不透明串，
/// 这里不解码、不改写、不补默认值（`wire.md`「GET /v1/sessions/:id/entries」）。
fn entries_query(url: &mut Url, limit: Option<usize>, cursor: Option<&str>) {
    if limit.is_none() && cursor.is_none() {
        return;
    }
    let mut query = url.query_pairs_mut();
    if let Some(limit) = limit {
        query.append_pair("limit", &limit.to_string());
    }
    if let Some(cursor) = cursor {
        query.append_pair("cursor", cursor);
    }
}

#[cfg(test)]
mod tests {
    use super::{EngineClient, EngineError, entries_query};
    use std::time::Duration;
    use url::Url;

    fn client() -> EngineClient {
        EngineClient::with_token("http://192.0.2.7:4789", Duration::from_secs(1), None)
            .expect("客户端建得起来，不发请求")
    }

    fn url_of(client: &EngineClient, path: &str) -> String {
        client.url(path).expect("路径拼得起来").to_string()
    }

    /// 造一条 `Engine{status}`（message/body 对判定没影响）。
    fn engine(status: u16) -> EngineError {
        EngineError::Engine {
            status,
            message: String::new(),
            body: None,
        }
    }

    /// Desk#104：库清单是**全局件**，即使客户端带库也不加 `/databases/<db>`；
    /// 回包按 `DatabaseRow` 收，未知字段原样留下。
    #[test]
    fn databases_list_is_global_and_parses_rows() {
        let global = client().with_db("work");
        assert_eq!(
            url_of(&global, "v1/databases"),
            "http://192.0.2.7:4789/v1/databases"
        );
        let list: crate::types::DatabasesList = serde_json::from_str(
            r#"{"databases":[{"id":"default","displayName":"默认","sessions":3,
                "tasks":0,"liveSessions":0,"liveTasks":0,"busy":false,"size":4096,
                "createdAt":1,"version":2,"newField":"kept"}]}"#,
        )
        .expect("库清单要能解析");
        assert_eq!(list.databases.len(), 1);
        assert_eq!(list.databases[0].id, "default");
        assert_eq!(list.databases[0].display_name, "默认");
        assert!(!list.databases[0].busy);
        assert_eq!(
            list.databases[0].extra["newField"],
            serde_json::json!("kept"),
            "未知字段原样留着"
        );
    }

    /// Desk#61：5xx 与 429 该重试；其余 4xx / 2xx-解不动 不重试。
    #[test]
    fn retryable_covers_every_engine_status_class() {
        for status in [500, 502, 503, 504, 599] {
            assert!(engine(status).retryable(), "{status} 该重试");
        }
        assert!(engine(429).retryable(), "429 限流该重试（等一会儿再来）");
        for status in [200, 400, 401, 403, 404, 409, 422, 499] {
            assert!(!engine(status).retryable(), "{status} 不该重试");
        }
    }

    /// 地址拼不起来是本地配置写错：重发三次也不会自己好。
    #[test]
    fn url_error_is_not_retryable() {
        let err = EngineError::Url(Url::parse("").unwrap_err());
        assert!(!err.retryable(), "{err}");
    }

    fn entries_url() -> Url {
        Url::parse("http://192.0.2.7:4789/v1/sessions/7/entries").unwrap()
    }

    /// Desk#100：分页参数只做 URL-encode。**游标是引擎给的不透明串**，
    /// 客户端一个字节都不解释、不加（非法游标由引擎回 400，见 `wire.md`）。
    #[test]
    fn entries_query_keeps_cursor_verbatim() {
        let mut url = entries_url();
        entries_query(&mut url, Some(100), Some("d3f"));
        assert_eq!(url.query(), Some("limit=100&cursor=d3f"));

        // 特殊字节照样带过去（encode，不丢、不改写）。
        let mut url = entries_url();
        entries_query(&mut url, None, Some("d1/a b"));
        assert_eq!(url.query(), Some("cursor=d1%2Fa+b"));

        // 首屏不带任何参数 = 引擎的默认页，别自己编一个 limit 上去。
        let mut url = entries_url();
        entries_query(&mut url, None, None);
        assert_eq!(url.query(), None);
        assert_eq!(url.as_str(), "http://192.0.2.7:4789/v1/sessions/7/entries");
    }

    // ── 库维度（Desk#106）────────────────────────────────────────────

    /// 不带库 = 旧路径（引擎绑 `default`，逐字节等价）—— **不双写**。
    #[test]
    fn without_a_database_the_paths_are_the_old_aliases() {
        let c = client();
        assert_eq!(c.db_id(), None);
        assert_eq!(url_of(&c, "v1/sessions"), "http://192.0.2.7:4789/v1/sessions");
        assert_eq!(
            url_of(&c, "v1/sessions/7/events"),
            "http://192.0.2.7:4789/v1/sessions/7/events"
        );
    }

    /// 会话面那批端点插一层 `databases/<db>/`：列表 / 历史 / 流 / 发消息 / 附件 /
    /// 归档 / 统计 / 收件箱 / 触发器全按库。
    #[test]
    fn a_database_scopes_every_conversation_endpoint() {
        let c = client().with_db("work");
        for (path, want) in [
            ("v1/sessions", "v1/databases/work/sessions"),
            ("v1/sessions/7/entries", "v1/databases/work/sessions/7/entries"),
            ("v1/sessions/7/events", "v1/databases/work/sessions/7/events"),
            (
                "v1/sessions/7/messages",
                "v1/databases/work/sessions/7/messages",
            ),
            ("v1/unread", "v1/databases/work/unread"),
            ("v1/read/7", "v1/databases/work/read/7"),
            ("v1/resources/abc", "v1/databases/work/resources/abc"),
            ("v1/archive", "v1/databases/work/archive"),
            ("v1/stats/usage", "v1/databases/work/stats/usage"),
            ("v1/tasks/t-1/signal", "v1/databases/work/tasks/t-1/signal"),
            ("v1/triggers", "v1/databases/work/triggers"),
            (
                "v1/trigger-projects/files",
                "v1/databases/work/trigger-projects/files",
            ),
        ] {
            assert_eq!(
                url_of(&c, path),
                format!("http://192.0.2.7:4789/{want}"),
                "{path}"
            );
        }
    }

    /// 全局件不按库乘：带了库也不前缀（前缀了只会 404）。
    #[test]
    fn global_endpoints_stay_global_even_on_a_scoped_client() {
        let c = client().with_db("work");
        for path in [
            "v1/device",
            "v1/capabilities",
            "v1/models",
            "v1/default",
            "v1/elements",
            "v1/presets/skills",
            "v1/repos/skills/status",
            "v1/extensions",
            "v1/machines",
            "v1/fs/dirs",
            "v1/combos/skills",
            "v1/plugins/skills/readme",
            "v1/modules/graph",
        ] {
            assert_eq!(
                url_of(&c, path),
                format!("http://192.0.2.7:4789/{path}"),
                "{path} 是全局件"
            );
        }
    }

    /// query 原样留在末尾；`None` 回到别名路径。
    #[test]
    fn scoping_keeps_queries_and_none_goes_back_to_the_alias() {
        let scoped = client().with_db("db-1");
        assert_eq!(
            url_of(&scoped, "v1/stats/usage?group_by=day"),
            "http://192.0.2.7:4789/v1/databases/db-1/stats/usage?group_by=day"
        );
        let alias = scoped.with_scope(None);
        assert_eq!(alias.db_id(), None);
        assert_eq!(
            url_of(&alias, "v1/sessions"),
            "http://192.0.2.7:4789/v1/sessions"
        );
    }

    /// 路径清单只有一张：scoped 形状由 canonical 模板派生，全局件不在内。
    /// Desk#107 的路径登记读这个函数，不再手写第二张表。
    #[test]
    fn the_scoped_manifest_is_derived_from_the_canonical_one() {
        let scoped = super::scoped_client_paths();
        assert!(scoped
            .iter()
            .any(|(_, p)| p == "v1/databases/{db}/sessions"));
        assert!(scoped
            .iter()
            .any(|(_, p)| p == "v1/databases/{db}/sessions/:id/events"));
        assert!(scoped.iter().any(|(_, p)| p == "v1/databases/{db}/stats/usage"));
        assert!(
            scoped.iter().all(|(_, p)| p.contains("/{db}/")),
            "派生出来的一律带 {{db}}"
        );
        assert!(
            !scoped.iter().any(|(_, p)| p.contains("device")),
            "全局件不该进 scoped 清单"
        );
    }

    /// 每条 canonical 路径都得能分类：要么是会话语义的 scoped 家族，要么是全局件。
    /// 这条哨兵防「新加一条会话端点却忘了归进 `SCOPED_FAMILIES`」——那会静默落回 default。
    #[test]
    fn every_canonical_path_is_classified() {
        let global_roots = [
            "device",
            "capabilities",
            "plugins",
            "modules",
            "models",
            "default",
            "skills",
            "prompts",
            "extensions",
            "elements",
            "repos",
            "machines",
            "fs",
            "combos",
            "presets",
            "databases",
        ];
        for (_, path) in super::CLIENT_PATHS {
            let root = path.trim_start_matches("v1/").split('/').next().unwrap();
            assert!(
                crate::scope::is_scoped(path) || global_roots.contains(&root),
                "{path} 没归进 scoped 家族，也不是已知的全局件"
            );
        }
    }
}
