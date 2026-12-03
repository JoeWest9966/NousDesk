//! `pi.usage`：一条会话自己的花费账本（上游 spec §8.6，Nous#152 / D3 已落）。
//!
//! 形状（字段名照上游 camelCase）：
//!
//! ```json
//! { "models": { "provider/modelId": Usage }, "tools": { "toolName": Usage } }
//! ```
//!
//! - `models` 收 assistant entry 与压缩摘要（后者没有 entry）的 `usage`，按 `provider/modelId` 归桶；
//! - `tools` 收工具结果（含嵌套调用）的 `usage`，按工具名归桶（工具的花费没有模型身份）。
//!
//! **协议层只递事实，不算账单**：每个桶的值是引擎原文（`Value`），累加 /
//! 归桶 / 定价全在引擎与 DataManager 投影里。Desk 不从这一份自己算 token 总数或
//! 费用 —— `/v1/stats/*` 才是用量投影。
//!
//! 三条硬规矩：
//!
//! 1. **桶值是 `Value` 不定长**：provider 可能多给 `imageOutput` 之类计数器，解成定长结构
//!    会静默丢掉没见过的键（上游 `usage.ts` 的 `addUsage` 就是逐键累加）。
//! 2. **桶键是 durable 身份**：`provider/modelId` 与工具名，不是数组下标。
//! 3. **未知字段原样留着**（`extra`），`deny_unknown_fields` 一律不用。

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

/// `pi.usage` 文档的 `kind`（`wire.md` §「首帧 snapshot」的 documents 表）。
pub const USAGE_KIND: &str = "pi.usage";

/// `pi.usage` 文档的值：`{models: {...}, tools: {...}}`。
///
/// 两个桶都是**封闭键名、开放值**：键名只有 `models` / `tools` 两个（上游 spec §8.6），
/// 但每个桶值是引擎原文 —— 认不出的计数器原样留着。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsageDocument {
    /// 按 `provider/modelId` 归桶的模型花费（assistant entry + 压缩摘要）。
    pub models: BTreeMap<String, Value>,
    /// 按工具名归桶的工具花费（工具结果 + 嵌套调用）。
    pub tools: BTreeMap<String, Value>,
    /// 文档值里我们不认识的顶层键，原样留着。
    pub extra: BTreeMap<String, Value>,
}

impl UsageDocument {
    /// 从 `snapshot.documents[]` 里取出这一份（`kind == "pi.usage"`）。
    ///
    /// 没有这份文档（引擎还没记过花费 / 老引擎）→ `None`。**不许**拿空文档冒充「没有」：
    /// 空文档与缺席在这里是同一件事（都是「还没记过账」），但缺席时 `documents` 里
    /// 根本没有这一条 —— 调用方按 `None` 走迁移边界那一路。
    pub fn from_documents(documents: &[crate::sse::DocumentValue]) -> Option<Self> {
        documents
            .iter()
            .find(|document| document.kind == USAGE_KIND)
            .map(|document| Self::from_value(&document.value))
    }

    /// 从文档值解。**值不是对象 → 空文档**（不崩、不猜）。
    ///
    /// 引擎写坏值时这一份退成空 —— 调用方按「没有账」处理，比让整帧解析失败好：
    /// usage 是加法键，缺它不该毁掉快照里别的九件。
    pub fn from_value(value: &Value) -> Self {
        let mut document = Self::default();
        let Some(object) = value.as_object() else {
            return document;
        };
        for (key, bucket) in object {
            match key.as_str() {
                "models" | "tools" => {
                    let map = bucket.as_object().cloned().unwrap_or_default();
                    let target = if key == "models" {
                        &mut document.models
                    } else {
                        &mut document.tools
                    };
                    target.extend(map);
                }
                _ => {
                    document.extra.insert(key.clone(), bucket.clone());
                }
            }
        }
        document
    }

    /// 这份文档有没有任何账（两个桶都空 = 还没记过）。
    pub fn is_empty(&self) -> bool {
        self.models.is_empty() && self.tools.is_empty()
    }

    /// 某个模型桶的 usage（`provider/modelId`）。没有就是 `None`。
    pub fn model(&self, provider_model_id: &str) -> Option<&Value> {
        self.models.get(provider_model_id)
    }

    /// 某个工具桶的 usage（工具名）。没有就是 `None`。
    pub fn tool(&self, name: &str) -> Option<&Value> {
        self.tools.get(name)
    }
}

/// 一条 assistant entry 消息的模型身份：`provider/modelId`。
///
/// 缺 provider / modelId（理论上没有：assistant entry 的消息恒带模型身份）→ `None`，
/// 调用方据此跳过 —— 没有模型身份就无从归桶（上游同一条）。
pub fn model_key(message: &Value) -> Option<String> {
    let provider = message.get("provider").and_then(Value::as_str)?;
    let model = message
        .get("modelId")
        .or_else(|| message.get("model"))?
        .as_str()?;
    Some(format!("{provider}/{model}"))
}

/// 从一条 assistant entry 的 `model[]` 里取 usage（第一条消息的 usage）。
///
/// entry 的 `model[]` 里 assistant 那条消息带 `usage`；取第一条（内核一条 entry 一条提交，
/// 消息数组第一条就是这次请求）。没有 usage → `None`（老引擎 / provider 没报）。
pub fn entry_usage(entry: &crate::sse::SnapshotEntry) -> Option<Value> {
    entry
        .model
        .first()
        .and_then(|message| message.get("usage").cloned())
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;

    fn usage(input: i64, output: i64, cost: f64) -> Value {
        serde_json::json!({
            "input": input,
            "output": output,
            "cacheRead": 0,
            "cacheWrite": 0,
            "totalTokens": input + output,
            "cost": { "input": cost, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0, "total": cost },
        })
    }

    /// 文档值按 `{models, tools}` 两个桶解；桶值是引擎原文（不定长）。
    #[test]
    fn 文档值按两个桶解_桶值原样留着() {
        let value = serde_json::json!({
            "models": { "fake/m": usage(10, 5, 1.0) },
            "tools": { "read": usage(4, 1, 0.0) },
        });
        let doc = UsageDocument::from_value(&value);
        assert_eq!(doc.models.len(), 1);
        assert_eq!(doc.tools.len(), 1);
        // 桶值原样留着：连没见过的计数器也在。
        assert_eq!(
            doc.models["fake/m"]["totalTokens"],
            serde_json::json!(15)
        );
        assert_eq!(doc.models["fake/m"]["cost"]["total"], serde_json::json!(1.0));
        assert!(doc.models["fake/m"].get("futureCounter").is_none(), "没有就不编");
    }

    /// 桶里多给一个没见过的计数器（`imageOutput` 之类）也要原样留着 —— 解成定长会丢。
    #[test]
    fn 桶值里没见过的计数器原样留着() {
        let value = serde_json::json!({
            "models": { "fake/m": { "input": 1, "output": 1, "imageOutput": 3 } },
        });
        let doc = UsageDocument::from_value(&value);
        assert_eq!(
            doc.models["fake/m"]["imageOutput"],
            serde_json::json!(3),
            "认不出的计数器不许丢"
        );
    }

    /// 未知顶层键进 `extra`，不炸、不丢。
    #[test]
    fn 未知顶层键进_extra() {
        let value = serde_json::json!({
            "models": {}, "tools": {}, "futureField": { "n": 1 }
        });
        let doc = UsageDocument::from_value(&value);
        assert!(doc.is_empty(), "两个桶都空 = 还没记过账");
        assert_eq!(doc.extra["futureField"]["n"], serde_json::json!(1));
    }

    /// 值不是对象（引擎写坏）→ 空文档，不崩、不猜。
    #[test]
    fn 值不是对象退成空文档() {
        let doc = UsageDocument::from_value(&serde_json::json!("oops"));
        assert!(doc.is_empty());
        let doc = UsageDocument::from_value(&serde_json::json!(42));
        assert!(doc.is_empty());
        let doc = UsageDocument::from_value(&serde_json::json!({ "models": "oops" }));
        assert!(doc.is_empty(), "桶不是对象也退成空");
    }

    /// 从 `documents[]` 里按 kind 找；没有这份文档 → `None`（不是空文档）。
    #[test]
    fn 从_documents_里按_kind_找() {
        let documents = vec![
            crate::sse::DocumentValue {
                kind: "pi.live".into(),
                value: serde_json::json!({}),
                ..Default::default()
            },
            crate::sse::DocumentValue {
                kind: USAGE_KIND.into(),
                value: serde_json::json!({ "models": { "fake/m": usage(1, 1, 0.1) } }),
                ..Default::default()
            },
        ];
        let doc = UsageDocument::from_documents(&documents).expect("有 pi.usage");
        assert_eq!(doc.models.len(), 1);

        // 没有这一条 → None（调用方走迁移边界那一路）。
        let only_live = vec![crate::sse::DocumentValue {
            kind: "pi.live".into(),
            value: serde_json::json!({}),
            ..Default::default()
        }];
        assert!(UsageDocument::from_documents(&only_live).is_none());
    }

    /// 模型身份：`provider/modelId`；缺身份 → None（无从归桶）。
    #[test]
    fn 模型身份是_provider_slash_modelId() {
        let message = serde_json::json!({ "provider": "fake", "modelId": "m" });
        assert_eq!(model_key(&message), Some("fake/m".into()));
        // 老形状 `model` 别名也认（上游两个键名都收）。
        let message = serde_json::json!({ "provider": "fake", "model": "m" });
        assert_eq!(model_key(&message), Some("fake/m".into()));
        // 缺 provider / modelId → None（不猜）。
        assert_eq!(model_key(&serde_json::json!({ "modelId": "m" })), None);
        assert_eq!(model_key(&serde_json::json!({ "provider": "fake" })), None);
        assert_eq!(model_key(&serde_json::json!({})), None);
    }

    /// entry 的 usage 取第一条 assistant 消息的；没有 → None。
    #[test]
    fn entry_usage_取第一条消息() {
        let entry = crate::sse::SnapshotEntry {
            id: serde_json::json!(9),
            kind: "pi.assistant".into(),
            model: vec![serde_json::json!({
                "role": "assistant",
                "provider": "fake",
                "modelId": "m",
                "usage": usage(2, 3, 0.5),
            })],
            extra: Default::default(),
        };
        assert_eq!(entry_usage(&entry).and_then(|u| u.get("totalTokens").cloned()), Some(serde_json::json!(5)));
        // 没有 usage → None。
        let bare = crate::sse::SnapshotEntry {
            id: serde_json::json!(10),
            kind: "pi.assistant".into(),
            model: vec![serde_json::json!({ "role": "assistant" })],
            extra: Default::default(),
        };
        assert!(entry_usage(&bare).is_none());
    }
}
