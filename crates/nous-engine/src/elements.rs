//! 元素库（组 / 包）：`/v1/elements*` 的读写形状。
//!
//! 单独一个模块而不是塞进 `types.rs`：`types.rs` 是各页的 GET 名册，这里是
//! **一份 JSON 一个元素**的读写面 —— 两段（`groups/` / `packages/`）共用一副骨架，
//! 而且带写入回执与幂等锚。变化的节奏跟名册不一样。
//!
//! 端点（引擎 `crates/nous/server/src/elements.rs`）：
//! - `GET /v1/elements`                      → `{ kind, repo, groups[], packages[], resolved }`
//! - `GET /v1/elements/{kind}`               → `{ kind, items[] }`
//! - `GET /v1/elements/{kind}/{id}`          → `{ kind, id, fields, etag }`
//! - `PUT /v1/elements/{kind}/{id}`          → `{ fields, base?, requestId? }`
//! - `POST /v1/elements/{kind}`              → 同 PUT，`id` 从 `fields.id` 取，201
//! - `DELETE /v1/elements/{kind}/{id}`       → `?base=&requestId=`
//! - `POST /v1/elements/push`                → `{ kind, pushed, repo }`
//!
//! **未知字段一律 `flatten` 收着**：引擎以后加字段不能让这边编译不过，也不许
//! `deny_unknown_fields`（AGENTS.md 工程规矩）。

use std::collections::HashMap;

use serde_json::Value;

/// 两段。落到路径上是复数（`groups` / `packages`），跟盘上目录名一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ElementKind {
    Groups,
    Packages,
}

impl ElementKind {
    /// 路径段 / 回包里的 `kind`。单数也收（引擎认 `group` / `package`），这里只发复数。
    pub fn dir(self) -> &'static str {
        match self {
            Self::Groups => "groups",
            Self::Packages => "packages",
        }
    }

    /// 中文名：界面上的段标题。
    pub fn label(self) -> &'static str {
        match self {
            Self::Groups => "组",
            Self::Packages => "包",
        }
    }

    pub fn from_dir(dir: &str) -> Option<Self> {
        match dir {
            "groups" | "group" => Some(Self::Groups),
            "packages" | "package" => Some(Self::Packages),
            _ => None,
        }
    }
}

/// 一条元素。`state == "problem"` 时 `fields` / `etag` 是 `null`，`detail` 给原文。
///
/// 坏 JSON 只标红它自己 —— 同一目录里别的照列（引擎语义，客户端不许「整页红」）。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct Element {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub id: String,
    /// 整份 JSON（含未知字段）。读不出来时是 `null`。
    #[serde(default)]
    pub fields: Option<Value>,
    #[serde(default)]
    pub etag: Option<String>,
    /// `ok` / `problem`；缺省按 `ok`（老引擎/未来形状都不炸）。
    #[serde(default)]
    pub state: String,
    /// 坏文件的一句话（解析错误原文 + 路径）。
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    /// Nous#103：凭证包回包多的那一块 `{state, ckind, host}`（引擎现算，不进 JSON）。
    /// 老引擎 / 非 credential 包 = `None`。
    #[serde(rename = "credential")]
    pub cred: Option<CredentialStatus>,
    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

impl Element {
    /// 这一份是不是读不出来（红行）。
    pub fn broken(&self) -> bool {
        self.state == "problem" || self.fields.is_none()
    }

    /// 界面上的名字：`name` → `id` → 空串。**不从 id 编名字**（那是引擎的事）。
    pub fn name(&self) -> &str {
        self.fields
            .as_ref()
            .and_then(|f| f.get("name"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.id)
    }

    /// `desc` 那一行；没有就空。
    pub fn desc(&self) -> Option<&str> {
        self.fields
            .as_ref()
            .and_then(|f| f.get("desc"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    }

    /// 组里引用的包 id（顺序照 JSON，不重排）。
    pub fn packages(&self) -> Vec<&str> {
        self.fields
            .as_ref()
            .and_then(|f| f.get("packages"))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    }

    /// 包的正文（`body`）；组没有正文。
    pub fn body(&self) -> Option<&str> {
        self.fields
            .as_ref()
            .and_then(|f| f.get("body"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    }

    /// 包的 `kind`（`prompt` / `checklist` / …）。界面只把它当标签画，不分支行为。
    pub fn package_kind(&self) -> Option<&str> {
        self.fields
            .as_ref()
            .and_then(|f| f.get("kind"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    }

    /// 凭证包的 `ckind`（`token` / `ssh-key` / `userpass` / `api-key`，Nous#103）。
    /// 非 credential 包 / 没写 → `None`。中文标签的映射在 Desk（`credential_kind_label`），
    /// 这里只透传字面量。
    pub fn ckind(&self) -> Option<&str> {
        self.fields
            .as_ref()
            .and_then(|f| f.get("ckind"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    }

    pub fn tags(&self) -> Vec<&str> {
        self.fields
            .as_ref()
            .and_then(|f| f.get("tags"))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    }

    /// 这一份是不是凭证包（`kind: "credential"`，Nous#103）。字段不齐时不猜：
    /// 引擎没写 `kind` 就是普通包。
    pub fn is_credential(&self) -> bool {
        self.package_kind() == Some("credential")
    }

    /// 凭证包的值那格：**写入照收真值、回读永远打码**（`"***"`）。`None` = 没有
    /// 这个键（没值可打时引擎不出这个键）—— 界面别拿它区分 ready/missing，那由
    /// [`Element::credential`] 说。
    pub fn credential_value(&self) -> Option<&str> {
        self.fields
            .as_ref()
            .and_then(|f| f.get("value"))
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
    }

    /// 引擎现算的凭证状态（回包多的一块，不进元素 JSON）。老引擎没这块 = `None`。
    pub fn credential(&self) -> Option<&CredentialStatus> {
        self.cred.as_ref()
    }

    /// 锁没锁（`locked: true`）。**判定只在引擎**（`/lock` 端点），这边只读 ——
    /// 界面拿它决定“看起来能不能改”，真正的拦截在服务端 423。
    pub fn locked(&self) -> bool {
        self.fields
            .as_ref()
            .and_then(|f| f.get("locked"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }
}

/// 包回包里那块**引擎现算**的凭证状态（Nous#103 → Desk#33）：
/// `{ state: "ready"|"missing", ckind, host }`。
///
/// 只在 `kind:"credential"` 的包上出现，不进元素 JSON（盘上那份永远没有 `state` 键），
/// 老引擎缺这块 = `None`，界面不画状态灯、也不猜（`ready`/`expired` 都是引擎的话）。
#[derive(Debug, Clone, Default, serde::Deserialize, PartialEq)]
pub struct CredentialStatus {
    /// `ready`（值文件里有这一条）/ `missing`（包在、值不在）。
    #[serde(default)]
    pub state: String,
    /// 与包 JSON 里的 `ckind` 同值（引擎顺手摊平，界面行尾标签不用再翻一遍 fields）。
    #[serde(default)]
    pub ckind: Option<String>,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

impl CredentialStatus {
    /// 值文件里有这一条（引擎说 `ready`）。别的值（将来的 `expired` 之类）按非就绪画，
    /// 不猜 —— 状态灯只认引擎给的字面量。
    pub fn is_ready(&self) -> bool {
        self.state == "ready"
    }

    /// 引擎给的就绪档位字面量（`ready` / `missing` / …）。
    pub fn state(&self) -> &str {
        &self.state
    }
}

/// 私库那一块：根路径 + 在不在 + git 三态。
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct ElementRepo {
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub present: bool,
    /// 没装配时的一句话（指到环境变量），界面逐字显示。
    #[serde(default)]
    pub missing: Option<String>,
    #[serde(default)]
    pub head: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub remote: Option<String>,
    #[serde(default)]
    pub dirty: Option<bool>,
    #[serde(default)]
    pub ahead: Option<i64>,
    #[serde(default)]
    pub behind: Option<i64>,
    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

/// 引用解析：`groups[组 id][包 id] = { state: ok|missing }`，外加一句扁平清单。
///
/// 用 `Value` 收着而不是定型成两层 map：`missing` 是 `["组/包", …]`，而 `groups`
/// 的键是动态的 —— 定型只会让「引擎加一层」时这边编译不过。
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct ElementResolved {
    #[serde(default)]
    pub groups: Value,
    #[serde(default)]
    pub missing: Vec<String>,
    /// Nous#103：`["<组>/<包>", …]`，组名（=域）与凭证包 host 不一致的那些。
    #[serde(default)]
    pub mismatched: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

impl ElementResolved {
    /// 这个组里哪些包 id 是断链（界面标红用，顺序照引擎给的 `missing`）。
    pub fn missing_in(&self, group: &str) -> Vec<String> {
        let prefix = format!("{group}/");
        self.missing
            .iter()
            .filter_map(|m| m.strip_prefix(&prefix).map(str::to_string))
            .collect()
    }

    /// 这个组里哪些凭证包被挂在了**组名 ≠ 包 host** 的组里（Nous#103 断链同款：
    /// 引擎判定的 `mismatched`，客户端只消费不自己比对）。
    pub fn mismatched_in(&self, group: &str) -> Vec<String> {
        let prefix = format!("{group}/");
        self.mismatched
            .iter()
            .filter_map(|m| m.strip_prefix(&prefix).map(str::to_string))
            .collect()
    }

    /// 某一组里某个包在不在。
    pub fn state_of(&self, group: &str, pkg: &str) -> Option<&str> {
        self.groups
            .get(group)?
            .get(pkg)?
            .get("state")?
            .as_str()
    }
}

/// `GET /v1/elements` 的回包：两段全量 + 引用解析 + 仓状态。
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct Elements {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub repo: ElementRepo,
    #[serde(default)]
    pub groups: Vec<Element>,
    #[serde(default)]
    pub packages: Vec<Element>,
    #[serde(default)]
    pub resolved: ElementResolved,
    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

impl Elements {
    pub fn section(&self, kind: ElementKind) -> &[Element] {
        match kind {
            ElementKind::Groups => &self.groups,
            ElementKind::Packages => &self.packages,
        }
    }

    /// 按 id 找一条（选中项跨刷新保住用）。
    pub fn find(&self, kind: ElementKind, id: &str) -> Option<&Element> {
        self.section(kind).iter().find(|e| e.id == id)
    }
}

/// `GET /v1/elements/{kind}` 的回包（只齐一段）。
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct ElementList {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub items: Vec<Element>,
    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

/// `GET /v1/elements/{kind}/{id}` 的回包：整份字段 + 内容指纹。
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct ElementFile {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub fields: Value,
    #[serde(default)]
    pub etag: String,
    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

/// 写回执（PUT / POST / DELETE / lock 共用一个形状，删除少了 `created` / `etag`）。
///
/// `commit: None` = 内容与盘上一致，没有制造空提交（不是错误）。
/// `replay: true` = 同一个 `requestId` 的重放，`commit` 也是 `None`，一个字节都没写。
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct ElementReceipt {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub created: bool,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub commit: Option<String>,
    /// `pushed` 是字符串族：`ok` / `failed` / `unknown` / `skipped`。
    #[serde(default)]
    pub pushed: Option<String>,
    #[serde(default)]
    pub refs: Vec<String>,
    #[serde(default)]
    pub replay: bool,
    /// 只 `POST …/lock` 会给：操作之后的状态与“这次真的改了没”。
    #[serde(default)]
    pub locked: Option<bool>,
    #[serde(default)]
    pub changed: Option<bool>,
    /// Nous#103：删除一份 credential 包时值文件里那条有没有一起清掉。
    /// 普通包 / 老引擎没有这个键 = `None`（不当成 false —— “没这回事”和“没删成”是两件事）。
    #[serde(default, rename = "valueRemoved")]
    pub value_removed: Option<bool>,
    /// Nous#103：删除时引擎从技能私库 `sources.json` 数出的引用它的订阅源名。
    /// `None` = 引擎没给（老引擎）；空表 = 确实没人引用。**客户端不自己数** ——
    /// 两份真相一定分叉（`坑.md` 的老规矩）。
    #[serde(default)]
    pub references: Option<Vec<String>>,
    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

impl ElementReceipt {
    /// 给轻提示的一句话：提交了什么、推没推上去。
    pub fn summary(&self, verb: &str) -> String {
        self.summary_with(verb, "内容与盘上一致，没有产生新提交")
    }

    /// 删除的句子。跟 `summary` 只差「没有新提交」那半句 ——
    /// 删除场景下盘上确实变了，拿「内容与盘上一致」解释就是瞎说：
    /// `commit: null` 在这里只可能是「这份本来就没进 git」（未跟踪文件删了不产生改动）。
    pub fn summary_deleted(&self) -> String {
        self.summary_with("已删除", "盘上本来就没这份记录，没有新提交")
    }

    fn summary_with(&self, verb: &str, no_commit: &str) -> String {
        if self.replay {
            return format!("{verb}：同一个 requestId 已提交过，这次没有重复写");
        }
        let Some(commit) = self.commit.as_deref() else {
            return format!("{verb}：{no_commit}");
        };
        let short = commit.get(..7).unwrap_or(commit);
        match self.pushed.as_deref() {
            Some("ok") => format!("{verb} · 提交 {short} · 已推送"),
            Some("failed") => format!("{verb} · 提交 {short} · 推送失败（本地已提交）"),
            _ => format!("{verb} · 提交 {short}"),
        }
    }
}

/// `POST /v1/elements/push` 的回包。
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct ElementPush {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub pushed: Option<String>,
    #[serde(default)]
    pub repo: ElementRepo,
    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

#[cfg(test)]
#[allow(non_snake_case)]
mod credential_tests {
    use super::*;

    /// Nous#103 → Desk#33：一条 credential 包的回包 —— `credential` 块在**顶层**（引擎现算，
    /// 不进元素 JSON），值那格打成 `***`。这两件事都是引擎给的，客户端只透传。
    #[test]
    fn 凭证包的回包带状态块_值打码() {
        let raw = r#"{
            "kind":"packages","id":"gh-pat","etag":"e1","state":"ok",
            "fields":{"id":"gh-pat","name":"只读 PAT","kind":"credential",
                      "host":"github.com","ckind":"token","scope":"contents:read",
                      "value":"***","tags":["team"]},
            "credential":{"state":"ready","ckind":"token","host":"github.com"}
        }"#;
        let e: Element = serde_json::from_str(raw).unwrap();
        assert!(e.is_credential());
        assert_eq!(e.credential_value(), Some("***"), "回读永远是打码哨兵");
        let cred = e.credential().expect("引擎现算的块要能收");
        assert!(cred.is_ready());
        assert_eq!(cred.state(), "ready");
        assert_eq!(cred.ckind.as_deref(), Some("token"));
        assert_eq!(cred.host.as_deref(), Some("github.com"));
    }

    /// 值打不出时引擎**不出 `value` 键**（wire.md）；`credential.state:"missing"` 说缺值。
    /// 老引擎没有 `credential` 块 → `None`：客户端不画状态灯、不猜。
    #[test]
    fn 缺值与老引擎两种缺键都不炸() {
        let missing = r#"{
            "kind":"packages","id":"acme-ci","state":"ok",
            "fields":{"id":"acme-ci","kind":"credential","host":"git.acme.local"},
            "credential":{"state":"missing","ckind":null,"host":null}
        }"#;
        let e: Element = serde_json::from_str(missing).unwrap();
        assert_eq!(e.credential_value(), None, "没值可打就不出这个键");
        assert!(!e.credential().unwrap().is_ready());

        let old = r#"{"kind":"packages","id":"p","state":"ok",
            "fields":{"id":"p","kind":"prompt","body":"…"}}"#;
        let e: Element = serde_json::from_str(old).unwrap();
        assert!(!e.is_credential());
        assert!(e.credential().is_none(), "老引擎没有那一块");
    }

    /// 普通包（`kind:"prompt"`）永远不该被当成凭证 —— 界面靠它分字段集。
    #[test]
    fn 普通包的ckind是空() {
        let p = r#"{"kind":"packages","id":"react-rules","state":"ok",
            "fields":{"id":"react-rules","kind":"prompt","ckind":"token"}}"#;
        let e: Element = serde_json::from_str(p).unwrap();
        assert!(!e.is_credential());
        // ckind 只是透传：普通包写了也不拿它当凭证判定依据。
        assert_eq!(e.ckind(), Some("token"));
    }

    /// 删除回执多出来的两格：`valueRemoved` / `references`（引擎从 sources.json 数）。
    /// 老引擎没有这两个键 → `None` / `None`（客户端「不画」，不猜「没人用」）。
    #[test]
    fn 删除回执带值清理与引用清单() {
        let raw = r#"{"kind":"packages","id":"gh-pat","commit":"c1","pushed":"ok",
            "valueRemoved":true,"references":["genui","acme-skills"]}"#;
        let r: ElementReceipt = serde_json::from_str(raw).unwrap();
        assert_eq!(r.value_removed, Some(true));
        assert_eq!(r.references.as_deref(), Some(&["genui".to_string(), "acme-skills".to_string()][..]));

        let old: ElementReceipt =
            serde_json::from_str(r#"{"kind":"packages","id":"gh-pat"}"#).unwrap();
        assert_eq!(old.value_removed, None);
        assert!(old.references.is_none(), "没有键 = 引擎没给，不是空表");
    }

    /// `resolved.mismatched`：凭证包挂在组名 ≠ host 的组里，引擎判的断链同款。
    /// 客户端只消费（`mismatched_in`）—— 不自己比对组名和 host。
    #[test]
    fn 组名不等于host由引擎判_客户端只消费() {
        let raw = r#"{"groups":{"frontend":{"gh-pat":{"state":"mismatch",
                      "groupHost":"前端","packageHost":"github.com"}}},
            "missing":["frontend/gone"],"mismatched":["frontend/gh-pat"]}"#;
        let r: ElementResolved = serde_json::from_str(raw).unwrap();
        assert_eq!(r.mismatched_in("frontend"), vec!["gh-pat".to_string()]);
        assert_eq!(r.missing_in("frontend"), vec!["gone".to_string()]);
        assert!(r.mismatched_in("other").is_empty());
    }
}
