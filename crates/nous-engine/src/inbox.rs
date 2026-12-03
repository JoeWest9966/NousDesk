//! `pi.inbox`：会话里**排队等边界**的提交（引擎 spec §6）。
//!
//! 这是 `#79` 承接的 `pi.inbox.items[]` 强类型。形状的真相是引擎侧
//! `crates/Pi/Durable/src/harness/inbox.rs` 的 `InboxState { items: Vec<InboxItem> }`
//! （Nous#150 / D1，已落），不是 faux 场景里那份手写桩。
//!
//! 三条硬规矩：
//!
//! 1. **队列顺序 = 数组顺序**（引擎 `pi.inbox.items[]` 自己就是这个序），
//!    客户端**不许**按 `submission.id` 升序自己重排。steer / followUp、
//!    abort keep / withdraw 之后，id 顺序和真实队列顺序可以不一致 —— 拿 id 排会误判。
//! 2. **item 与 submission 靠 `id` 关联**：`InboxItem` 的 `id` 就是它那条 submission 的 id
//!    （引擎 `InboxItem::id()` 的语义「对应的 submission」）。
//! 3. **未知字段原样留着**（每个结构体 `extra`），**未知 mode 不崩**（落 [`InboxItem::Other`]）。
//!
//! 注意与 faux 场景的差异：`Nous/Server/src/scenarios.rs` 的 `steer-followup` 场景手写了一份
//! `{kind, submissionId, requestId}` 的桩，和本条真实契约（`mode` / `id` / `content`）对不上。
//! 见 `wire.md`「`pi.inbox`」与 `验证.md` 2026-12-03 的「被上游阻塞」那条 —— 以真实契约为准。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::sse::{DocumentValue, SubmissionEntry};

/// `pi.inbox` 文档的 `kind`。
pub const INBOX_KIND: &str = "pi.inbox";

/// `pi.inbox` 的值：一个**有序**的排队项表（数组顺序 = 队列顺序）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InboxState {
    /// 排队项，**按引擎给的顺序**（= 队列顺序）。客户端不重排。
    pub items: Vec<InboxItem>,
    /// 文档值里我们不认识的键，原样留着。
    pub extra: serde_json::Map<String, Value>,
}

/// 一个排队项。引擎侧 `InboxItem` 是 `#[serde(tag = "mode")]` 的内部标签枚举。
#[derive(Clone, Debug, PartialEq)]
pub enum InboxItem {
    /// 插进当前 run 的下一步（postTools 边界）。
    Steer(QueuedInput),
    /// 排到 run 之后（final 边界）。
    FollowUp(QueuedInput),
    /// 一条被动写入（`entry` 是 EntryDraft 原文）。
    Write(QueuedWrite),
    /// 引擎给了一个我们不认识的 `mode`（或形状不合）。原文原样留着，**不崩**。
    Other {
        mode: Option<String>,
        raw: Value,
    },
}

/// steer / followUp 一条排队输入。
#[derive(Clone, Debug, PartialEq)]
pub struct QueuedInput {
    /// 对应的 submission id（引擎 `InboxItem::id()`）。
    pub id: i64,
    /// 用户输入内容（`UserInput`：字符串或段落数组，引擎侧也是 `Value`）。
    pub content: Value,
    /// 被放置 entry 的 `{kind, data}`（可选）。
    pub entry: Option<Value>,
    /// `Some("keep")`：abort 时留着排队；`None` / `Some("withdraw")` = 撤掉。
    pub on_abort: Option<String>,
    /// 不认识的字段。
    pub extra: serde_json::Map<String, Value>,
}

/// 一条被动 write。
#[derive(Clone, Debug, PartialEq)]
pub struct QueuedWrite {
    /// 对应的 submission id。
    pub id: i64,
    /// entry 草稿（EntryDraft 原文）。
    pub entry: Value,
    /// 不认识的字段。
    pub extra: serde_json::Map<String, Value>,
}

/// `queue` 解析后的一项：原文 item + 它关联到的那条 submission（可能缺席）。
#[derive(Debug)]
pub struct QueuedSubmission<'a> {
    pub item: &'a InboxItem,
    pub submission: Option<&'a SubmissionEntry>,
}

impl InboxItem {
    /// 这一项对应的 submission id（`Other` 不保证有）。
    pub fn submission_id(&self) -> Option<i64> {
        match self {
            InboxItem::Steer(input) | InboxItem::FollowUp(input) => Some(input.id),
            InboxItem::Write(write) => Some(write.id),
            InboxItem::Other { .. } => None,
        }
    }

    /// `mode` 字面量：`steer` / `followUp` / `write`，认不出来时给原文里的值。
    pub fn mode(&self) -> &str {
        match self {
            InboxItem::Steer(_) => "steer",
            InboxItem::FollowUp(_) => "followUp",
            InboxItem::Write(_) => "write",
            InboxItem::Other { mode, .. } => mode.as_deref().unwrap_or(""),
        }
    }

    /// `onAbort`（只有 steer / followUp 有）。
    pub fn on_abort(&self) -> Option<&str> {
        match self {
            InboxItem::Steer(input) | InboxItem::FollowUp(input) => input.on_abort.as_deref(),
            _ => None,
        }
    }
}

impl InboxState {
    /// 从一份会话文档里取 `pi.inbox`（kind 不对返回 `None`；值解析失败返回空表，不崩）。
    pub fn from_document(document: &DocumentValue) -> Option<InboxState> {
        if document.kind != INBOX_KIND {
            return None;
        }
        Some(Self::from_value(&document.value))
    }

    /// 从一段 JSON 值解析。**永不失败**：认不出的键进 `extra`，认不出的 item 进
    /// [`InboxItem::Other`]，`items` 缺席 = 空表（引擎侧同样 `#[serde(default)]`）。
    pub fn from_value(value: &Value) -> InboxState {
        let mut extra = serde_json::Map::new();
        let mut items = Vec::new();
        match value {
            Value::Object(map) => {
                for (key, val) in map {
                    if key == "items" {
                        if let Some(array) = val.as_array() {
                            items = array.iter().map(InboxItem::from_value).collect();
                        }
                    } else {
                        extra.insert(key.clone(), val.clone());
                    }
                }
            }
            // 非对象（理论上不会）：整份当未知保留。
            other => {
                extra.insert(String::from("value"), other.clone());
            }
        }
        InboxState { items, extra }
    }

    /// 队列顺序：**就是数组顺序**。别按 id 排。
    pub fn queue(&self) -> &[InboxItem] {
        &self.items
    }

    /// 依次解析成（item, submission）对，**保持数组顺序**，按 `id` 关联 submission。
    ///
    /// 这就是「用引擎队列顺序、靠 submission id 关联」的唯一入口 —— UI 不该自己拿
    /// `submissions` 排一遍再猜谁排前面。
    pub fn resolve<'a>(&'a self, submissions: &'a [SubmissionEntry]) -> Vec<QueuedSubmission<'a>> {
        self.items
            .iter()
            .filter_map(|item| {
                let id = item.submission_id()?;
                let submission = submissions.iter().find(|s| s.id == id);
                Some(QueuedSubmission { item, submission })
            })
            .collect()
    }
}

impl InboxItem {
    fn from_value(value: &Value) -> InboxItem {
        let object = match value.as_object() {
            Some(object) => object,
            None => {
                return InboxItem::Other {
                    mode: None,
                    raw: value.clone(),
                }
            }
        };
        let mode = object.get("mode").and_then(Value::as_str);
        match mode {
            Some("steer") | Some("followUp") => match QueuedInput::from_object(object) {
                Some(input) => {
                    if mode == Some("steer") {
                        InboxItem::Steer(input)
                    } else {
                        InboxItem::FollowUp(input)
                    }
                }
                None => InboxItem::Other {
                    mode: mode.map(str::to_string),
                    raw: value.clone(),
                },
            },
            Some("write") => match QueuedWrite::from_object(object) {
                Some(write) => InboxItem::Write(write),
                None => InboxItem::Other {
                    mode: mode.map(str::to_string),
                    raw: value.clone(),
                },
            },
            _ => InboxItem::Other {
                mode: mode.map(str::to_string),
                raw: value.clone(),
            },
        }
    }
}

impl QueuedInput {
    fn from_object(object: &serde_json::Map<String, Value>) -> Option<QueuedInput> {
        let id = object.get("id").and_then(Value::as_i64)?;
        let mut extra = object.clone();
        for known in ["mode", "id", "content", "entry", "onAbort"] {
            extra.remove(known);
        }
        Some(QueuedInput {
            id,
            content: object.get("content").cloned().unwrap_or(Value::Null),
            entry: object.get("entry").cloned(),
            on_abort: object
                .get("onAbort")
                .and_then(Value::as_str)
                .map(str::to_string),
            extra,
        })
    }
}

impl QueuedWrite {
    fn from_object(object: &serde_json::Map<String, Value>) -> Option<QueuedWrite> {
        let id = object.get("id").and_then(Value::as_i64)?;
        let entry = object.get("entry").cloned()?;
        let mut extra = object.clone();
        for known in ["mode", "id", "entry"] {
            extra.remove(known);
        }
        Some(QueuedWrite { id, entry, extra })
    }
}

impl Serialize for InboxState {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(self.extra.len() + 1))?;
        map.serialize_entry("items", &self.items)?;
        for (key, value) in &self.extra {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl Serialize for InboxItem {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        match self {
            InboxItem::Steer(input) => input.serialize_tagged("steer", serializer),
            InboxItem::FollowUp(input) => input.serialize_tagged("followUp", serializer),
            InboxItem::Write(write) => {
                let mut map = serializer.serialize_map(Some(write.extra.len() + 3))?;
                map.serialize_entry("mode", "write")?;
                map.serialize_entry("id", &write.id)?;
                map.serialize_entry("entry", &write.entry)?;
                for (key, value) in &write.extra {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
            InboxItem::Other { raw, .. } => raw.serialize(serializer),
        }
    }
}

impl QueuedInput {
    fn serialize_tagged<S: serde::Serializer>(
        &self,
        mode: &str,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(self.extra.len() + 5))?;
        map.serialize_entry("mode", mode)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("content", &self.content)?;
        if let Some(entry) = &self.entry {
            map.serialize_entry("entry", entry)?;
        }
        if let Some(on_abort) = &self.on_abort {
            map.serialize_entry("onAbort", on_abort)?;
        }
        for (key, value) in &self.extra {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn submission(id: i64, status: &str) -> SubmissionEntry {
        SubmissionEntry {
            id,
            status: Some(status.to_string()),
            ..Default::default()
        }
    }

    /// 真实契约形状（`harness/inbox.rs::InboxItem`）能解析：`mode` / `id` / `content` / `onAbort`。
    #[test]
    fn parses_the_real_inbox_item_shape() {
        let value = json!({
            "items": [
                { "mode": "steer", "id": 51, "content": "插一句", "onAbort": "keep" },
                { "mode": "followUp", "id": 52, "content": [{"type": "text", "text": "追问"}] },
                { "mode": "write", "id": 53, "entry": { "kind": "pi.system", "data": {} } }
            ]
        });
        let inbox = InboxState::from_value(&value);
        assert_eq!(inbox.items.len(), 3);
        assert_eq!(inbox.items[0].mode(), "steer");
        assert_eq!(inbox.items[0].submission_id(), Some(51));
        assert_eq!(inbox.items[0].on_abort(), Some("keep"));
        assert_eq!(inbox.items[1].mode(), "followUp");
        assert_eq!(inbox.items[1].submission_id(), Some(52));
        assert_eq!(inbox.items[1].on_abort(), None);
        assert_eq!(inbox.items[2].mode(), "write");
        assert_eq!(inbox.items[2].submission_id(), Some(53));
    }

    /// **队列顺序 = 数组顺序**，不是 id 升序。
    ///
    /// 构造一份「数组顺序」与「id 升序」相反的 inbox：followUp(52) 排在 steer(51) 前面。
    /// 如果有人按 id 排，就会得到 [51, 52]；按引擎给的顺序必须是 [52, 51]。
    #[test]
    fn queue_order_is_array_order_not_id_order() {
        let value = json!({
            "items": [
                { "mode": "followUp", "id": 52, "content": "second" },
                { "mode": "steer", "id": 51, "content": "first" }
            ]
        });
        let inbox = InboxState::from_value(&value);
        let queue: Vec<i64> = inbox.items.iter().filter_map(|i| i.submission_id()).collect();
        assert_eq!(queue, vec![52, 51], "按数组顺序，不是 id 升序 [51, 52]");

        // 关联 submission：即便 submissions 是 id 升序给的，队列顺序仍以 inbox 数组为准。
        let submissions = vec![submission(51, "queued"), submission(52, "queued")];
        let resolved: Vec<i64> = inbox
            .resolve(&submissions)
            .iter()
            .map(|entry| entry.item.submission_id().unwrap())
            .collect();
        assert_eq!(resolved, vec![52, 51]);
    }

    /// abort「keep」的项留在队列里、靠 id 关联到正确 submission（不是靠下标）。
    #[test]
    fn resolves_each_item_to_its_submission_by_id_without_index_math() {
        let value = json!({
            "items": [
                { "mode": "steer", "id": 60, "content": "a", "onAbort": "keep" },
                { "mode": "followUp", "id": 61, "content": "b" }
            ]
        });
        let inbox = InboxState::from_value(&value);
        // submissions 故意乱序给，且缺 60 的细节少一点 id 顺序 —— 靠 id 找，不靠位置。
        let submissions = vec![submission(61, "queued"), submission(60, "placed")];
        let resolved = inbox.resolve(&submissions);
        assert_eq!(resolved.len(), 2);
        assert_eq!(resolved[0].item.submission_id(), Some(60));
        assert_eq!(resolved[0].submission.unwrap().status.as_deref(), Some("placed"));
        assert_eq!(resolved[1].item.submission_id(), Some(61));
        assert_eq!(resolved[1].submission.unwrap().status.as_deref(), Some("queued"));
    }

    /// 未知字段透传：item 上的 `futureField` 进 `extra`、且序列化能带回去。
    #[test]
    fn unknown_fields_are_passed_through() {
        let value = json!({
            "items": [
                { "mode": "steer", "id": 51, "content": "x", "futureField": {"a": 1} }
            ],
            "topLevelFuture": 7
        });
        let inbox = InboxState::from_value(&value);
        assert_eq!(inbox.extra.get("topLevelFuture"), Some(&json!(7)));
        let InboxItem::Steer(input) = &inbox.items[0] else {
            panic!("该是 steer");
        };
        assert_eq!(input.extra.get("futureField"), Some(&json!({"a": 1})));

        // 序列化能把未知字段带回去（不是解析一次就丢了）。
        let round = serde_json::to_value(&inbox).unwrap();
        assert_eq!(round["topLevelFuture"], json!(7));
        assert_eq!(round["items"][0]["futureField"], json!({"a": 1}));
        // 已知字段也在。
        assert_eq!(round["items"][0]["mode"], json!("steer"));
        assert_eq!(round["items"][0]["id"], json!(51));
    }

    /// 未知 mode **不崩**，原文原样留在 `Other`。
    #[test]
    fn unknown_mode_does_not_crash_and_keeps_payload() {
        let value = json!({
            "items": [
                { "mode": "telepathy", "id": 99, "content": "??" },
                { "mode": "steer", "id": 51, "content": "ok" }
            ]
        });
        let inbox = InboxState::from_value(&value);
        assert_eq!(inbox.items.len(), 2);
        assert_eq!(inbox.items[0].mode(), "telepathy");
        assert!(matches!(inbox.items[0], InboxItem::Other { .. }));
        match &inbox.items[0] {
            InboxItem::Other { raw, .. } => assert_eq!(raw["id"], json!(99)),
            _ => unreachable!(),
        }
        // 后面认识的照常解析。
        assert_eq!(inbox.items[1].mode(), "steer");
    }

    /// `items` 缺席 = 空表（引擎侧 `#[serde(default)]`），不是错误。
    #[test]
    fn missing_items_is_empty_not_error() {
        let inbox = InboxState::from_value(&json!({}));
        assert!(inbox.items.is_empty());
        let inbox = InboxState::from_value(&json!(null));
        assert!(inbox.items.is_empty());
    }

    /// 缺 `id` 的 steer 项落 `Other`（不崩、不产出半条），后面的项照常。
    #[test]
    fn malformed_item_falls_back_to_other() {
        let value = json!({
            "items": [
                { "mode": "steer", "content": "no id" },
                { "mode": "followUp", "id": 52, "content": "ok" }
            ]
        });
        let inbox = InboxState::from_value(&value);
        assert!(matches!(inbox.items[0], InboxItem::Other { .. }));
        assert_eq!(inbox.items[1].submission_id(), Some(52));
    }

    /// 只认 `kind == pi.inbox` 的文档。
    #[test]
    fn from_document_checks_kind() {
        let inbox = DocumentValue {
            kind: "pi.inbox".into(),
            value: json!({"items": [{"mode": "steer", "id": 1, "content": "x"}]}),
            ..Default::default()
        };
        assert_eq!(InboxState::from_document(&inbox).unwrap().items.len(), 1);
        let other = DocumentValue {
            kind: "pi.live".into(),
            value: json!({}),
            ..Default::default()
        };
        assert!(InboxState::from_document(&other).is_none());
    }
}
