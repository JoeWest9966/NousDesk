//! `#79` / `#156`：agent 面的哑客户端 —— **只做一件事：投递 signal**。
//!
//! ```text
//! POST /v1/tasks/:id/signal   { signal, version?, key, value, schema? }
//!                             → 200 {result: "delivered" | "duplicate"}
//!                               400 {result: "invalid"}      （值不合 schema / 名字带 `/`）
//!                               409 {result: "closed"}       （任务已收场）
//!                               404 {result: "not_found"}    （没这条任务）
//! ```
//!
//! **协议层不算业务**：`duplicate` 不等于「第二次点击被忽略」这件事由 UI 解释；
//! 这里只把引擎的五个结果原样递出去（`SignalResult`），HTTP 状态码也原样带着 ——
//! 不然「404 被当成成功」这种事故会安静地发生（`坑.md` 98 的置顶就是这么坏的）。
//!
//! 审批、steer、reset、compaction、后台任务 abort 都**没有**在这个文件里加方法：
//! `#79` 的边界是「承接契约，不写审批/压缩等业务 UI」，而 `#156` 的 `agent.features`
//! 里它们现在还是 `false`。等引擎那半边落了、`capabilities.agent` 翻成 `true`，
//! 再加方法（一处加，一处登记到 `CLIENT_PATHS`）。

use std::time::Duration;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::urlencoding;

#[derive(Debug, thiserror::Error)]
pub enum SignalError {
    #[error("网络：{0}")]
    Http(#[from] reqwest::Error),
    #[error("URL 拼不起来：{0}")]
    Url(#[from] url::ParseError),
    #[error("引擎 {status}：{message}")]
    Engine {
        status: u16,
        message: String,
        /// 引擎回的 `result`（五值之一）。`None` = 回包里没有（不是这条端点）。
        result: Option<String>,
    },
}

impl SignalError {
    /// 这一条错值不值得原样重发。
    ///
    /// **只有 5xx / 429 / 网络错**值得：`delivered` 已经落地、`duplicate` 是幂等的答案、
    /// `invalid` / `closed` / `not_found` 是「问错了」，再发一次拿同一个答案。
    pub fn retryable(&self) -> bool {
        match self {
            Self::Http(_) => true,
            Self::Url(_) => false,
            Self::Engine { status, .. } => *status >= 500 || *status == 429,
        }
    }
}

/// 引擎对一次 signal 投递的判定（`wire.md` 那张表）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalResult {
    /// 值已落进任务的 memo。
    Delivered,
    /// 同一个 `(signal, key)` 已经投过同一版本 —— 幂等命中，不是失败。
    Duplicate,
    /// 值不合 schema / 名字带 `/` / 版本非正。
    Invalid,
    /// 任务已经收场（终态），不再收 signal。
    Closed,
    /// 没这条任务。
    NotFound,
}

impl SignalResult {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Delivered => "delivered",
            Self::Duplicate => "duplicate",
            Self::Invalid => "invalid",
            Self::Closed => "closed",
            Self::NotFound => "not_found",
        }
    }

    /// 引擎字面量 → 枚举。不认识的值 → `None`（调用方按「引擎说了个我们不懂的话」处理，
    /// 不许猜成 `Delivered`）。
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "delivered" => Some(Self::Delivered),
            "duplicate" => Some(Self::Duplicate),
            "invalid" => Some(Self::Invalid),
            "closed" => Some(Self::Closed),
            "not_found" => Some(Self::NotFound),
            _ => None,
        }
    }

    /// 这次投递算不算「值到了」（`duplicate` 也算：幂等命中说明第一次到了）。
    pub fn accepted(self) -> bool {
        matches!(self, Self::Delivered | Self::Duplicate)
    }
}

/// 一次 signal 投递的回执：判定 + 原始回包。
#[derive(Debug, Clone, Deserialize)]
pub struct SignalReceipt {
    /// 引擎的 `result` 字面量。**不解析成枚举**，因为不认识的值也要能原样显示给日志。
    #[serde(default)]
    pub result: String,
    #[serde(flatten)]
    pub extra: std::collections::HashMap<String, serde_json::Value>,
}

impl SignalReceipt {
    pub fn outcome(&self) -> Option<SignalResult> {
        SignalResult::parse(&self.result)
    }
}

/// `POST /v1/tasks/:id/signal` 的哑客户端。
///
/// 和 `PinClient` 同一套：地址就是配置里那一个引擎地址，token 走 `crate::auth`
/// 的**同一处**注入（少了它就是「配置里有 token → signal 401 → 审批永远点不动」）。
#[derive(Debug, Clone)]
pub struct SignalClient {
    http: reqwest::Client,
    base: Url,
    /// 库维度（Desk#106）：信号投给**该库的**任务（每个库一份 Session / driver）。
    /// `None` = 旧路径（default 别名）。
    db: Option<String>,
}

impl SignalClient {
    pub fn with_token(
        base: &str,
        timeout: Duration,
        token: Option<&str>,
    ) -> Result<Self, SignalError> {
        let mut url = Url::parse(base)?;
        if !url.path().ends_with('/') {
            url.set_path(&format!("{}/", url.path()));
        }
        let headers = crate::auth::headers(token).map_err(|message| SignalError::Engine {
            status: 400,
            message,
            result: None,
        })?;
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .default_headers(headers)
            .build()?;
        Ok(Self {
            http,
            base: url,
            db: None,
        })
    }

    /// 带库维度的副本（`None` = 旧路径 / default 别名）。`/v1/tasks/:id/signal` 按库。
    pub fn with_scope(&self, db: Option<&str>) -> Self {
        Self {
            http: self.http.clone(),
            base: self.base.clone(),
            db: db.map(str::to_string),
        }
    }

    pub fn with_db(&self, db: &str) -> Self {
        self.with_scope(Some(db))
    }

    pub fn db_id(&self) -> Option<&str> {
        self.db.as_deref()
    }

    fn url(&self, path: &str) -> Result<Url, SignalError> {
        let path = match self.db.as_deref() {
            Some(db) => crate::scope::checked(path, db).map_err(|message| SignalError::Engine {
                status: 400,
                message,
                result: None,
            })?,
            None => path.to_string(),
        };
        Ok(self.base.join(path.trim_start_matches('/'))?)
    }

    /// 投一个 signal 给一条活任务。
    ///
    /// `version` 缺省 1（引擎的缺省也是 1）；同 `(signal, key)` 重投同一版本回 `duplicate`。
    /// `schema` 给了就由引擎校验 `value` —— 客户端不校验（那是业务规则）。
    pub async fn deliver(
        &self,
        task_id: &str,
        signal: &str,
        key: &str,
        value: serde_json::Value,
        version: Option<i64>,
        schema: Option<serde_json::Value>,
    ) -> Result<SignalReceipt, SignalError> {
        #[derive(Serialize)]
        struct Body<'a> {
            signal: &'a str,
            key: &'a str,
            value: serde_json::Value,
            #[serde(skip_serializing_if = "Option::is_none")]
            version: Option<i64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            schema: Option<serde_json::Value>,
        }
        let url = self.url(&format!("v1/tasks/{}/signal", urlencoding(task_id)))?;
        let resp = self
            .http
            .post(url)
            .json(&Body {
                signal,
                key,
                value,
                version,
                schema,
            })
            .send()
            .await?;
        let status = resp.status().as_u16();
        let text = resp.text().await?;
        if !(200..300).contains(&status) {
            // 错误体是 `{result}` 或 `{error}`（body 本身不合法时才给 `error`）。
            let body: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
            let result = body
                .get("result")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            let message = body
                .get("error")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .or_else(|| result.clone())
                .unwrap_or_else(|| text.chars().take(200).collect());
            return Err(SignalError::Engine {
                status,
                message,
                result,
            });
        }
        serde_json::from_str(&text).map_err(|e| SignalError::Engine {
            status,
            message: format!(
                "回包解不动：{e}：{}",
                text.chars().take(200).collect::<String>()
            ),
            result: None,
        })
    }
}

/// `SignalClient` 会发出的路径模板（`Desk#14` 的路由自检必须把它算进客户端路径表）。
pub const SIGNAL_PATHS: &[(&str, &str)] = &[("POST", "v1/tasks/:id/signal")];

pub fn signal_paths() -> &'static [(&'static str, &'static str)] {
    SIGNAL_PATHS
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;

    #[test]
    fn 五个结果各认各的() {
        for (text, expected) in [
            ("delivered", SignalResult::Delivered),
            ("duplicate", SignalResult::Duplicate),
            ("invalid", SignalResult::Invalid),
            ("closed", SignalResult::Closed),
            ("not_found", SignalResult::NotFound),
        ] {
            assert_eq!(SignalResult::parse(text), Some(expected));
            assert_eq!(expected.as_str(), text);
        }
        // 不认识的值不许猜成 delivered。
        assert_eq!(SignalResult::parse("expired"), None);
        assert_eq!(SignalResult::parse(""), None);
    }

    /// `duplicate` 也是「值到了」：幂等命中说明第一次投进去了。
    #[test]
    fn duplicate_算投递成功() {
        assert!(SignalResult::Delivered.accepted());
        assert!(SignalResult::Duplicate.accepted());
        assert!(!SignalResult::Invalid.accepted());
        assert!(!SignalResult::Closed.accepted());
        assert!(!SignalResult::NotFound.accepted());
    }

    /// 只有 5xx / 429 / 网络错值得重发；`closed` / `not_found` 再发拿同一个答案。
    #[test]
    fn 重试判定只认服务端故障() {
        assert!(
            SignalError::Engine {
                status: 503,
                message: String::new(),
                result: None
            }
            .retryable()
        );
        assert!(
            SignalError::Engine {
                status: 429,
                message: String::new(),
                result: None
            }
            .retryable()
        );
        for status in [400, 401, 404, 409] {
            assert!(
                !SignalError::Engine {
                    status,
                    message: String::new(),
                    result: None
                }
                .retryable(),
                "{status} 不该重试"
            );
        }
    }

    /// 回执的 `result` 原样保留；不认识的也能读出来（只是 `outcome()` 是 None）。
    #[test]
    fn 回执原样保留_不认识的也不炸() {
        let receipt: SignalReceipt =
            serde_json::from_str(r#"{"result":"delivered","extra":1}"#).unwrap();
        assert_eq!(receipt.outcome(), Some(SignalResult::Delivered));
        assert_eq!(receipt.extra["extra"], serde_json::json!(1));
        let odd: SignalReceipt = serde_json::from_str(r#"{"result":"expired"}"#).unwrap();
        assert_eq!(odd.outcome(), None);
        assert_eq!(odd.result, "expired");
    }

    #[test]
    fn 路径模板只这一条() {
        assert_eq!(signal_paths(), &[("POST", "v1/tasks/:id/signal")]);
    }

    /// Desk#106：signal 投给**该库的**任务。带库后路径插一层 `databases/<db>/`，
    /// 否则审批会点进默认库那条同名任务。
    #[test]
    fn signal_paths_are_scoped_by_database() {
        let client =
            SignalClient::with_token("http://192.0.2.7:4789", Duration::from_secs(1), None)
                .expect("不发请求");
        assert_eq!(client.db_id(), None);
        // 路径用 `{}` 拼（源码账本只认匿名模板；写死一个 task id 会被判漏账）。
        let path = format!("v1/tasks/{}/signal", "t-1");
        assert_eq!(
            client.url(&path).unwrap().as_str(),
            "http://192.0.2.7:4789/v1/tasks/t-1/signal"
        );
        let scoped = client.with_db("work");
        assert_eq!(scoped.db_id(), Some("work"));
        assert_eq!(
            scoped.url(&path).unwrap().as_str(),
            "http://192.0.2.7:4789/v1/databases/work/tasks/t-1/signal"
        );
        assert_eq!(client.with_scope(None).db_id(), None);
    }
}
