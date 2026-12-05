//! `pi.ext`：扩展的会话级状态文档（#145 / Desk-A9 判据 1、8）。
//!
//! 形状的真相是 Nous #145（CLOSED）：**每会话每扩展一份，key = 扩展名，value =
//! `{ version, state }` 全量值**（不是 delta —— delta 需要宿主可执行的 apply 函数，
//! 那是第二层解释器）。`history: "rewindable"`、`fork: "asOf"`（fork 拿到分叉时刻的
//! 状态）。握手帧携带**已提交** state；schema 不匹配走 `task_too_old` 同构拒绝。
//!
//! 三条与 `pi.inbox` 同款的硬规矩：
//!
//! 1. **全量值**：`state` 是引擎原文（`Value`），客户端**不解释它的业务含义** ——
//!    Desk 不把扩展 state/memo/checkpoint 的编辑面搬进来（Desk-A9 边界）。
//! 2. **未知字段原样留着**（`extra`）；值不是对象时整份当未知保留，**不崩**。
//! 3. **按名字取**：key 是扩展名（与 `pi.agent` 的按名选择同一套语义：存的名字比
//!    代码长寿，扩展卸载后只是「不再得到」，装回即恢复 —— #143 规则 6）。

use serde_json::Value;

use crate::sse::DocumentValue;

/// `pi.ext` 文档的 `kind`。
pub const EXT_KIND: &str = "pi.ext";

/// 一份 `pi.ext` 文档：**扩展名 → 状态**，按引擎给的顺序。
///
/// key 就是扩展名（字符串）；value 是 `{ version, state }` 全量值。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExtDoc {
    /// 扩展名 → 状态。**不重排**：顺序是引擎的（快照里文档的顺序）。
    entries: Vec<(String, ExtState)>,
    /// 文档值里我们不认识的键，原样留着。
    pub extra: serde_json::Map<String, Value>,
}

/// 一条扩展的已提交状态（全量值，不是 delta）。
#[derive(Clone, Debug, PartialEq)]
pub struct ExtState {
    /// 清单 / 握手声明的协议版本（`PROTOCOL` 3 → 4 那次升级就记在这里）。
    pub version: Option<Value>,
    /// 扩展私有状态：引擎原文，客户端**不解释**（Desk-A9 边界：不搬编辑面）。
    pub state: Value,
    /// 这一条里我们不认识的键，原样留着。
    pub extra: serde_json::Map<String, Value>,
}

impl ExtDoc {
    /// 从一份会话文档里取 `pi.ext`（kind 不对返回 `None`；值解析失败返回空文档，不崩）。
    pub fn from_document(document: &DocumentValue) -> Option<ExtDoc> {
        if document.kind != EXT_KIND {
            return None;
        }
        Some(Self::from_value(&document.value))
    }

    /// 从一段 JSON 值解析。**永不失败**：认不出的键进 `extra`，认不出的条目整条
    /// 落 [`ExtState`] 之外的原文（见下），`entries` 缺席 = 空文档。
    pub fn from_value(value: &Value) -> ExtDoc {
        let mut extra = serde_json::Map::new();
        let mut entries = Vec::new();
        match value {
            Value::Object(map) => {
                for (key, val) in map {
                    if let Some(state) = ExtState::from_value(val) {
                        entries.push((key.clone(), state));
                    } else {
                        // key 是扩展名、value 认不动：整份当未知保留（{key: value}），
                        // 不猜、不丢 —— 引擎哪天改形状时这里先看得见。
                        extra.insert(key.clone(), val.clone());
                    }
                }
            }
            // 非对象（理论上不会）：整份当未知保留。
            other => {
                extra.insert(String::from("value"), other.clone());
            }
        }
        ExtDoc { entries, extra }
    }

    /// 全部条目（引擎顺序）。
    pub fn entries(&self) -> &[(String, ExtState)] {
        &self.entries
    }

    /// 按扩展名取已提交状态。**用名字关联，不用下标**（#143 规则 6：按名解析）。
    pub fn get(&self, name: &str) -> Option<&ExtState> {
        self.entries
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, state)| state)
    }

    /// 引擎声明的协议版本（`PROTOCOL` 3 → 4）。`None` = 这条没声明，**不许猜**。
    pub fn protocol_of(&self, name: &str) -> Option<u32> {
        self.get(name)?
            .version
            .as_ref()
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
    }
}

impl ExtState {
    /// 从一段 JSON 值解析。**永不失败**：`{version, state}` 认不全时能认的认、
    /// 认不出的进 `extra` / `state`。
    fn from_value(value: &Value) -> Option<ExtState> {
        let object = value.as_object()?;
        let mut extra = serde_json::Map::new();
        let mut version = None;
        let mut state = Value::Null;
        for (key, val) in object {
            match key.as_str() {
                "version" => version = Some(val.clone()),
                "state" => state = val.clone(),
                _ => {
                    extra.insert(key.clone(), val.clone());
                }
            }
        }
        Some(ExtState { version, state, extra })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(kind: &str, value: Value) -> DocumentValue {
        DocumentValue {
            kind: kind.to_string(),
            value,
            ..Default::default()
        }
    }

    /// 全量值：`{version, state}` 都在，顺序无关，未知键进 extra。
    #[test]
    fn parses_full_state_value() {
        let doc = ExtDoc::from_value(&serde_json::json!({
            "weather": { "version": 4, "state": { "forecast": "sunny" }, "future": 1 },
            "nous": { "version": 3, "state": "running" },
        }));
        assert_eq!(doc.entries().len(), 2);
        assert_eq!(doc.protocol_of("weather"), Some(4));
        assert_eq!(doc.protocol_of("nous"), Some(3));
        assert_eq!(
            doc.get("weather").unwrap().state,
            serde_json::json!({ "forecast": "sunny" })
        );
        assert_eq!(
            doc.get("weather").unwrap().extra["future"],
            serde_json::json!(1),
            "未知字段原样透传"
        );
        // 按名取：不在就是没有，不拿下标凑。
        assert!(doc.get("missing").is_none());
    }

    /// 值不是对象（引擎改形状）：整份当未知保留，**不崩、不猜**。
    #[test]
    fn non_object_value_is_kept_as_unknown() {
        let doc = ExtDoc::from_value(&serde_json::json!({
            "weather": "oops",
        }));
        assert!(doc.entries().is_empty());
        assert_eq!(doc.extra["weather"], serde_json::json!("oops"));
    }

    /// 从 documents 里按 kind 取：`pi.ext` 才认，别的 kind 一律 `None`。
    #[test]
    fn from_document_only_matches_pi_ext_kind() {
        let value = serde_json::json!({ "weather": { "version": 4, "state": {} } });
        assert_eq!(
            ExtDoc::from_document(&document("pi.ext", value.clone())).unwrap().protocol_of("weather"),
            Some(4)
        );
        assert!(ExtDoc::from_document(&document("pi.agent", value.clone())).is_none());
        assert!(ExtDoc::from_document(&document("pi.inbox", value)).is_none());
    }

    /// `version` 缺席 / 非数字：`None`（= 没声明），**不许折成 0 或 3**。
    #[test]
    fn missing_or_non_numeric_version_is_none() {
        let doc = ExtDoc::from_value(&serde_json::json!({
            "a": { "state": {} },
            "b": { "version": "4", "state": {} },
            "c": { "version": 4.5, "state": {} },
        }));
        assert_eq!(doc.protocol_of("a"), None);
        assert_eq!(doc.protocol_of("b"), None, "字符串版本不猜");
        assert_eq!(doc.protocol_of("c"), None, "浮点版本不猜");
        // state 认不全也能取（version/state 各自独立）。
        assert_eq!(doc.get("a").unwrap().state, serde_json::json!({}));
    }

    /// 空文档（引擎还没有 `pi.ext` 文档 = 这条会话没跑过扩展）：空表，不是 None。
    #[test]
    fn empty_value_gives_empty_doc() {
        let doc = ExtDoc::from_value(&serde_json::json!({}));
        assert!(doc.entries().is_empty());
        assert_eq!(doc.protocol_of("anything"), None);
    }
}
