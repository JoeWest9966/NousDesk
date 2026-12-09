//! 工作空间（盒子）：`/v1/boxes*` 的读写形状。
//!
//! 单独一个模块而不是塞进 `types.rs`：盒子是可写的树（建 / 改 / 搬 / 删 + 资料段），
//! 和名册类的 GET 不是同一种节奏。
//!
//! 端点（引擎 `crates/Nous/Box/src/routes.rs`，契约见内核 `wire.md`）：
//! - `GET /v1/boxes`                 → `{ boxes[], leaves[], count }`
//! - `GET /v1/boxes/{id}`            → 同形，只含子树
//! - `POST /v1/boxes`                → `{ parent?, name, description? }` → `{ box }`
//! - `PATCH /v1/boxes/{id}`          → `{ name?, description?, parent? }` → `{ box }`
//! - `DELETE /v1/boxes/{id}`         → `{ status, id }`
//! - `PUT /v1/boxes/{id}/sections/{name}`    → `{ name?, kind?, body? }` → `{ section }`
//! - `DELETE /v1/boxes/{id}/sections/{name}` → `{ status, boxId, name }`
//!
//! **未知字段��律 `flatten` 收着**：引擎以后加字段不能让这边编译不过，也不许
//! `deny_unknown_fields`（AGENTS.md 工程规矩）。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 一个盒子。`parent` 是父盒子的 id（根为 `null`）—— 层级由这条链决定，深度不限。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoxItem {
    pub id: u64,
    #[serde(default)]
    pub parent: Option<u64>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    /// 根到它自己的长度（根 = 1），引擎现算。
    #[serde(default)]
    pub depth: usize,
    /// 挂在它上面的资料段（`GET /v1/boxes` 的回包里就有，不用再逐条拉）。
    #[serde(default)]
    pub sections: Vec<BoxSection>,
}

impl BoxItem {
    /// 有孩子没有？回包里是平表，父子只看 `parent`。
    pub fn is_leaf<'a>(&self, all: impl IntoIterator<Item = &'a BoxItem>) -> bool {
        !all.into_iter().any(|other| other.parent == Some(self.id))
    }

    /// 面积值：自己 + 全部后代里的资料段数（空盒子按 1，不然它在图上没有面积）。
    pub fn weight(&self, all: &[BoxItem]) -> usize {
        let mut total = 0usize;
        let mut stack = vec![self.id];
        while let Some(id) = stack.pop() {
            if let Some(node) = all.iter().find(|node| node.id == id) {
                total += node.sections.len();
                stack.extend(node.children_ids(all));
            }
        }
        total.max(1)
    }

    /// 直接孩子的 id，按回包顺序。
    pub fn children_ids(&self, all: &[BoxItem]) -> Vec<u64> {
        all.iter()
            .filter(|other| other.parent == Some(self.id))
            .map(|other| other.id)
            .collect()
    }
}

/// 一个盒子里的一段资料：名字在盒子内唯一。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoxSection {
    #[serde(default)]
    pub box_id: u64,
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub updated_at: i64,
}

/// `GET /v1/boxes` 的回包：盒子按 id 升序（平的，客户端自己拼树）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoxTree {
    #[serde(default)]
    pub boxes: Vec<BoxItem>,
    /// Treemap 的原料：只收叶子，`weight` = 段数（最少 1）。
    #[serde(default)]
    pub leaves: Vec<BoxLeaf>,
    #[serde(default)]
    pub count: usize,
}

impl BoxTree {
    /// 根盒子（`parent` 为空的那些），按回包顺序。
    pub fn roots(&self) -> Vec<&BoxItem> {
        self.boxes
            .iter()
            .filter(|node| node.parent.is_none())
            .collect()
    }

    pub fn find(&self, id: u64) -> Option<&BoxItem> {
        self.boxes.iter().find(|node| node.id == id)
    }

    /// 根到它的名字链（不含断链时的空名）。
    pub fn path_of(&self, id: u64) -> Vec<&str> {
        let mut names = Vec::new();
        let mut current = Some(id);
        // 上限 = 节点数：真出现环时最多绕一圈就停，不会死循环。
        for _ in 0..=self.boxes.len() {
            let Some(node) = current.and_then(|id| self.find(id)) else {
                break;
            };
            names.push(node.name.as_str());
            current = node.parent;
        }
        names.reverse();
        names
    }
}

/// `leaves[]` 的一项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoxLeaf {
    pub id: u64,
    /// `工作台 / 前端 / 组件库` 这样的人念路径。
    pub path: String,
    pub weight: usize,
}

/// `POST /v1/boxes` 的请求体：`parent` 任意一级，不给 = 新根。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewBox {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<u64>,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// `PATCH /v1/boxes/{id}`：三态。`None` = 不动；`Some(None)` = 搬到根；`Some(Some(id))` = 搬到他下面。
///
/// serde 默认把 `null` 和「没有这个键」都解成 `None`，所以 `parent` 的编码在这里手写：
/// 缺键不出现、`Some(None)` 写 `null`、`Some(Some(id))` 写数字。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoxEdit {
    pub name: Option<String>,
    pub description: Option<String>,
    pub parent: Option<Option<u64>>,
}

impl Serialize for BoxEdit {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        if let Some(name) = &self.name {
            map.serialize_entry("name", name)?;
        }
        if let Some(description) = &self.description {
            map.serialize_entry("description", description)?;
        }
        match &self.parent {
            None => {}
            Some(None) => map.serialize_entry("parent", &Option::<u64>::None)?,
            Some(Some(id)) => map.serialize_entry("parent", id)?,
        }
        map.end()
    }
}

/// `PUT /v1/boxes/{id}/sections/{name}`：只带改动的字段。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionWrite {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

/// 写单条的三个回包（`{box}` / `{section}` / 删除回执）共用的外壳：
/// 只取我们认识的键，其余原样留在 `extra` 里。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoxReply {
    /// 引擎的键是 `box`（不是 camelCase 的 `boxed`）：字段名描述的是「一个盒子」，
    /// 契约上是 `{box}` / `{section}` 两种外壳。
    #[serde(default, rename = "box")]
    pub boxed: Option<BoxItem>,
    #[serde(default)]
    pub section: Option<BoxSection>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub id: Option<u64>,
    #[serde(default)]
    pub box_id: Option<u64>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(flatten)]
    pub extra: Value,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire() -> BoxTree {
        serde_json::from_str(
            r#"{
              "count": 3,
              "boxes": [
                {"id": 1, "parent": null, "name": "工作台", "description": "", "createdAt": 1, "updatedAt": 1, "depth": 1, "sections": []},
                {"id": 2, "parent": 1, "name": "前端", "description": "", "createdAt": 2, "updatedAt": 2, "depth": 2,
                 "sections": [{"boxId": 2, "name": "笔记", "kind": "", "body": "x", "updatedAt": 3}], "futureField": true},
                {"id": 3, "parent": 2, "name": "组件库", "description": "", "createdAt": 3, "updatedAt": 3, "depth": 3, "sections": []}
              ],
              "leaves": [{"id": 3, "path": "工作台 / 前端 / 组件库", "weight": 1}]
            }"#,
        )
        .expect("引擎的回包形状必须解得动")
    }

    /// 未知字段不许让解析失败（协议哑：新字段原样收着）。
    #[test]
    fn unknown_fields_do_not_break_the_shape() {
        let tree = wire();
        assert_eq!(tree.boxes.len(), 3);
        assert_eq!(tree.leaves[0].path, "工作台 / 前端 / 组件库");
    }

    /// 深度不限：路径就是从根沿 parent 走出来，断链/成环最多绕节点数一圈。
    #[test]
    fn path_follows_parent_to_any_depth() {
        let tree = wire();
        assert_eq!(tree.path_of(3), vec!["工作台", "前端", "组件库"]);
        assert_eq!(tree.path_of(99), Vec::<&str>::new());
    }

    /// 面积值 = 子树里的段数，空盒子按 1。
    #[test]
    fn weight_sums_sections_in_the_subtree_with_a_floor_of_one() {
        let tree = wire();
        assert_eq!(tree.find(1).unwrap().weight(&tree.boxes), 1);
        assert_eq!(tree.find(2).unwrap().weight(&tree.boxes), 1);
        let empty = serde_json::from_str::<BoxTree>(
            r#"{"boxes":[{"id":9,"parent":null,"name":"空"}],"count":1}"#,
        )
        .unwrap();
        assert_eq!(empty.find(9).unwrap().weight(&empty.boxes), 1);
    }

    /// `PATCH` 的三态编码：缺键 ≠ null。
    #[test]
    fn edit_encodes_three_parent_states() {
        let untouched = serde_json::to_string(&BoxEdit::default()).unwrap();
        assert_eq!(untouched, "{}");
        let to_root = serde_json::to_string(&BoxEdit {
            parent: Some(None),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(to_root, r#"{"parent":null}"#);
        let moved = serde_json::to_string(&BoxEdit {
            parent: Some(Some(5)),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(moved, r#"{"parent":5}"#);
        let renamed = serde_json::to_string(&BoxEdit {
            name: Some("新名".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(renamed, r#"{"name":"新名"}"#);
    }

    /// 回包外壳：认识的键解出来，其余留在 extra 里。
    #[test]
    fn replies_keep_unknown_keys_in_extra() {
        let reply: BoxReply =
            serde_json::from_str(r#"{"box":{"id":1,"parent":null,"name":"根"},"nextCursor":"c1"}"#)
                .unwrap();
        assert_eq!(reply.boxed.unwrap().name, "根");
        assert_eq!(reply.extra["nextCursor"], serde_json::json!("c1"));
    }
}
