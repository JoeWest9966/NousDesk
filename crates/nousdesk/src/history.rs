//! Desk-A10（#89）：历史 / 目录 / 导出 / 搜索 / 列表摘要对**新增 entry 类型**的一致口径。
//!
//! 上游 `pi-durable` 的公开 entry 有七种（`crates/Pi/Durable/src/session/entries.rs`
//! 的 `ALL`）：`pi.user` / `pi.assistant` / `pi.system` / `pi.tool-result` /
//! `pi.reset` / `pi.compaction` / `pi.context-edit`（#93 的审计记录，不是边界）。
//! 其余东西（`pi.live` 的 checkpoint、`pi.memo`、
//! `pi.signal`、`pi.usage`、`pi.ext`、`pi.inbox`、`pi.agent`）是**文档 / 任务 record**，
//! 不是 entry —— 它们不该被当成聊天正文，也不该在导出里冒充一条消息。
//!
//! 这一层只做纯函数：
//!
//! | 这里 | 消费方 |
//! | --- | --- |
//! | [`merge`] / [`replace`] | `app.rs` 历史对账（`entry_appended`、分页 GET、乐观气泡） |
//! | [`classify`] / [`is_internal`] | 目录、导出、渲染、搜索 |
//! | [`list_preview`] | 左栏第二行 + 会话搜索的预览栏 |
//! | [`tool_fact`] | 导出 / 工具卡对账（callId / isError / 嵌套） |
//! | [`follow_bottom`] | 滚动锚：新条目只在你本来就在底部时跟随 |
//!
//! **不重算引擎的状态**：去重身份只用 durable `entry.id`，未知字段原样留在
//! `Entry.extra` 里透传（`wire.md`「未知字段用 Value 收着」）。

use std::collections::{HashMap, HashSet};

use nous_engine::types::{Entry, SessionLast};

use crate::preview::plain;

/// entry 的语义类别。**未知 kind 落 [`Kind::Unknown`]** —— 将来新增的公开 entry
/// 按「未知但公开」原样展示（协议是哑的），不静默丢。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    User,
    Assistant,
    Tool,
    System,
    Reset,
    Compaction,
    /// 文档 / 任务 record 冒进 entries 的形状（见模块头）。不是聊天消息。
    Internal,
    /// 上下文条目级排除的审计记录（`pi.context-edit`，Desk-A6R2 / #94）。
    ///
    /// 它是**公开 entry**（永远出现在 `items[]` 里、`?system=1` 也过不掉），但正文
    /// 恒为空（没有 `model`）：聊天区不画它，目录不占轮，导出只留一行审计标记。
    /// 真正的灰态是**目标条目上的投影字段**，不是这条记录本身。
    ContextEdit,
    /// 公开但客户端还不认识的 entry kind。
    Unknown,
}

impl Kind {
    /// 算不算一条「聊天里该出现的事实」。内部 record 与审计记录都不算。
    pub fn is_chat(self) -> bool {
        !matches!(self, Self::Internal | Self::ContextEdit)
    }

    /// 是不是上下文边界（reset / compaction）。两者语义不同，画法也不同。
    pub fn boundary(self) -> Option<BoundaryKind> {
        match self {
            Self::Reset => Some(BoundaryKind::Reset),
            Self::Compaction => Some(BoundaryKind::Compaction),
            _ => None,
        }
    }
}

/// 上下文边界种类。`pi.reset` 开新上下文；`pi.compaction` 只压缩旧上下文，
/// 旧 entry 仍在库里（`wire.md` Reset / Handoff + Compaction 两节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundaryKind {
    Reset,
    Compaction,
}

impl BoundaryKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Reset => "新上下文",
            Self::Compaction => "上下文已压缩",
        }
    }
}

/// 这些 kind 是**文档 / 任务 record**，不是 entry（上游 `entries.rs` 的 `ALL` 有七种，
/// 第七种 `pi.context-edit` 不在这里）。
///
/// 名字放在这里而不是散在 UI 里：目录、导出、渲染、搜索要一起认同一张单子。
/// 将来上游真出了一条新公开 entry，它不会命中这张单子，自然落 [`Kind::Unknown`]。
const INTERNAL_KINDS: &[&str] = &[
    "pi.live",
    "pi.memo",
    "pi.signal",
    "pi.usage",
    "pi.ext",
    "pi.inbox",
    "pi.agent",
    "pi.checkpoint",
];

/// 内部 record 的判定。**不按前缀乱猜**：只认契约里的名字，公开 entry 不受牵连。
pub fn is_internal(kind: &str) -> bool {
    INTERNAL_KINDS.contains(&kind)
}

/// kind → 语义类别。
pub fn classify(kind: &str) -> Kind {
    match kind {
        "pi.user" => Kind::User,
        "pi.assistant" => Kind::Assistant,
        "pi.tool-result" => Kind::Tool,
        "pi.system" => Kind::System,
        "pi.reset" => Kind::Reset,
        "pi.compaction" => Kind::Compaction,
        CONTEXT_EDIT_KIND => Kind::ContextEdit,
        other if is_internal(other) => Kind::Internal,
        _ => Kind::Unknown,
    }
}

/// 上下文条目级排除的审计 kind（`POST /v1/sessions/:id/context/exclusions` 写的
/// 那条 record）。**它自己不是灰态**：灰态只看目标条目的投影字段。
pub const CONTEXT_EDIT_KIND: &str = "pi.context-edit";

/// 本机记的「这条目标最后被哪条审计（`pi.context-edit`）决定过」—— **水位，不是灰态**。
///
/// 引擎投影只在**被排除**时给 `contextExcludedBy`；restore 之后它变回 `null`，
/// 于是「14 号 restore 已经是最后一次」这件事在引擎投影里没有痕迹。这个键就是补这
/// 一格：迟到的旧 `omit` 帧（`live.rs` 去重窗口 2048 帧以外）拿 `12 < 14` 判不过，
/// 不会把刚恢复的条目重新灰化（评审 SP-5）。
///
/// 它**不参与渲染**（灰态只看 `contextExcluded`），也会被下一份快照 / 分页 GET
/// 整条覆盖 —— 引擎永远是权威面。
pub const AUDITED_BY: &str = "contextAuditedBy";

/// 「这条目标最后被哪条审计决定过」：引擎投影（`contextExcludedBy`）与本机水位取大。
fn audited_by(entry: &Entry) -> Option<i64> {
    let projected = entry.context_excluded_by();
    let local = entry
        .extra
        .get(AUDITED_BY)
        .and_then(serde_json::Value::as_i64);
    match (projected, local) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// 把一条 `pi.context-edit` 的 `edits` 落到本机历史里的目标条目上（Desk-A6R2 / #94）。
///
/// 这是判据 1 的落点：`entry_appended` 发的是**库里的原始 record**，带完整
/// `edits`（`[{action:"omit"|"replace", target, messages?}]`）—— 一帧就能把灰态
/// 画对，**不再为灰态发第二次 `GET /v1/entries`**。16ms 合帧纪律不受影响：
/// 这帧走的是既有的 `entry_appended` 通道（不进 `message_update` 的合帧）。
///
/// 四条不变量（改这里之前先读）：
///
/// 1. **不存第二份排除表**：写的就是引擎那对投影键（`contextExcluded` /
///    `contextExcludedBy`），不是另一张 `excluded_ids`。重连快照按 durable id
///    覆盖（`merge`，不是整份替换）时，投影键与本地水位一起被换掉。
/// 2. **快照（投影面）优先**：带 `contextExcluded` 键的审计条目 = 引擎已经算过投影
///    （`/v1/entries` 与首帧 `snapshot.entries` 同一份），这里**不**再拿 `edits` 推一遍。
///    只有 `entry_appended` 的原始 record 没有投影键，才需要本地这一层。
/// 3. **latest-wins 按审计 entry id**：目标已经被一条更新的审计决定就不回头；
///    同一条审计重放不改任何字节。比的是「最后一条落到这条目标上的审计 id」
///    （`audited_by`）：被排除时它就是 `contextExcludedBy`，restore 之后
///    `contextExcludedBy` 回 `null`，那个水位**留在**本机的 [`AUDITED_BY`] 键上 ——
///    否则一条迟到的旧 `omit` 帧（`live.rs` 的去重窗口只有 2048 帧）会把刚
///    restore 的条目重新灰化（评审 SP-5）。
///    本机这一格不是第二份排除状态：`contextExcluded` 仍然是唯一灰态，快照 /
///    `GET …/entries` 一到就把它连同水位一起盖掉（引擎说了算）。
/// 4. 目标不在本机已加载的历史里 → 只留审计 entry，不猜、不造条目。下一份快照 /
///    分页 GET 会带引擎算好的投影（重连 / fork 后自动恢复）。
///
/// 返回**真正改了几条**目标条目（单测 / 日志用；调用方不做业务判断）。
pub fn project_context_edit(entries: &mut [Entry], edit: &Entry) -> usize {
    if edit.kind != CONTEXT_EDIT_KIND {
        return 0;
    }
    // 不变量 2：带投影键 = 权威面，别用本地推导盖它。
    if edit.extra.contains_key("contextExcluded") {
        return 0;
    }
    // 没有数字 id 就不可能有 latest-wins 的顺序 —— 不猜。
    let Some(edit_id) = edit.id.as_i64() else {
        return 0;
    };
    let Some(edits) = edit
        .extra
        .get("edits")
        .and_then(serde_json::Value::as_array)
    else {
        return 0;
    };
    let mut changed = 0;
    for item in edits {
        let Some(target) = item.get("target") else {
            continue;
        };
        let excluded = match item
            .get("action")
            .and_then(serde_json::Value::as_str)
        {
            Some("omit") => true,
            // restore：正文由引擎从库里读回来，客户端不回传、不重写目标正文。
            Some("replace") => false,
            // 协议是哑的：不认识的 action 不动灰态（将来加动作先改这里 + wire.md）。
            _ => continue,
        };
        let Some(entry) = entries.iter_mut().find(|entry| &entry.id == target) else {
            continue;
        };
        // 不变量 3：更新的审计已经决定了这一条 / 这条审计已经落过 —— 不动。
        // 水位也含 restore：`contextExcludedBy` 回 null 之后，本机的 `AUDITED_BY`
        // 还在，迟到的旧 `omit` 帧进不来。
        if audited_by(entry).is_some_and(|prev| prev >= edit_id) {
            continue;
        }
        let wanted = (excluded, excluded.then_some(edit_id));
        let same_projection = (entry.context_excluded(), entry.context_excluded_by()) == wanted;
        let same_watermark = entry
            .extra
            .get(AUDITED_BY)
            .and_then(serde_json::Value::as_i64)
            == Some(edit_id);
        if same_projection && same_watermark {
            continue;
        }
        entry
            .extra
            .insert("contextExcluded".into(), serde_json::Value::Bool(excluded));
        entry.extra.insert(
            "contextExcludedBy".into(),
            match wanted.1 {
                Some(id) => serde_json::Value::from(id),
                // 与引擎投影同形状：没被排除时这个键是 `null`，不是缺席。
                None => serde_json::Value::Null,
            },
        );
        // 水位（不变量 3）：restore 之后也留着，挡住迟到的旧 omit 帧。
        entry
            .extra
            .insert(AUDITED_BY.into(), serde_json::Value::from(edit_id));
        changed += 1;
    }
    changed
}

/// durable 身份：`entry.id` 非 null 才有。**乐观气泡（id=null）没有身份**，
/// 永远按「本地待对账」处理。
pub fn key(entry: &Entry) -> Option<String> {
    if entry.id.is_null() {
        None
    } else {
        Some(match &entry.id {
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        })
    }
}

/// 两条 entry 的载荷是不是一样（`Entry` 没实现 `PartialEq`，我们只比它带的字段）。
fn same_entry(left: &Entry, right: &Entry) -> bool {
    left.id == right.id
        && left.kind == right.kind
        && left.text == right.text
        && left.parent == right.parent
        && left.extra == right.extra
}

/// 历史顺序：有数字 id 的按 id 升序（引擎的 `EntryId` 全局单调），
/// 没有身份的乐观气泡永远排最后。非数字 id 按字符串兜底，不 panic。
pub fn entry_order(left: &Entry, right: &Entry) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (left.id.as_i64(), right.id.as_i64()) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// 一次合并的结果（日志 / 测试用；调用方不用它做业务判断）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MergeReport {
    /// 以前没见过的 durable entry。
    pub added: usize,
    /// 同一个 id 被新内容替换（SSE 重放 / 分页与新数据重叠）。
    pub replaced: usize,
    /// 被真实条目对账掉的乐观气泡（同正文的本机用户消息）。
    pub optimistic_dropped: usize,
}

/// 把增量条目并进历史。**按 durable id 幂等**：
///
/// - 已存在同 id：就地把内容换成新的（同一份提交重放不会长第二条）；
/// - 不存在：按 id 插到正确位置（分页 prepend / 别的客户端写入都走这一条）；
/// - 真实 `pi.user` 到了、而本地还挂着同正文的乐观气泡（`id=null`）：撤气泡，
///   屏幕上只留引擎那条 —— 这是「自己发的那句」被 `entry_appended` 对账的路径。
///
/// `incoming` 按时间顺序给（旧的在前；分页取回来的页要先翻正）。
pub fn merge(entries: &mut Vec<Entry>, incoming: &[Entry]) -> MergeReport {
    let mut report = MergeReport::default();
    for entry in incoming {
        if entry.kind == "pi.user" {
            report.optimistic_dropped += drop_matching_optimistic(entries, entry);
        }
        match key(entry) {
            Some(id) => {
                if let Some(slot) = entries
                    .iter_mut()
                    .find(|existing| key(existing).as_deref() == Some(id.as_str()))
                {
                    if entry.text.is_some() || !same_entry(slot, entry) {
                        *slot = entry.clone();
                        report.replaced += 1;
                    }
                } else {
                    let at = entries
                        .iter()
                        .position(|existing| entry_order(existing, entry).is_gt())
                        .unwrap_or(entries.len());
                    entries.insert(at, entry.clone());
                    report.added += 1;
                }
            }
            // 没有身份的条目（乐观气泡 / 引擎还没给 id）：按到达顺序追加，
            // 但同样的内容不重复堆（历史重拉 + 本机重插会碰在这里）。
            None => {
                if !entries
                    .iter()
                    .any(|existing| key(existing).is_none() && same_entry(existing, entry))
                {
                    entries.push(entry.clone());
                    report.added += 1;
                }
            }
        }
    }
    // Desk-A6R2（#94）：审计记录的 `edits` 落到**同批 / 已在场**的目标条目上。
    // 放在整批并完之后 —— 目标可能在这批里比审计记录先到 / 后到，顺序不该决定灰态。
    for entry in incoming
        .iter()
        .filter(|entry| entry.kind == CONTEXT_EDIT_KIND)
    {
        project_context_edit(entries, entry);
    }
    report
}

/// 历史整份替换（`GET /v1/sessions/:id/entries` 回来了）。**先翻正再调这里**。
///
/// 乐观气泡只补「引擎还没接管」的那些：
/// - `placed` 是这一轮 run 已经收下的 submission id（`pi.live.run.inputs`）——
///   它们的用户 entry 已经在历史里，不补；
/// - 历史里已经有一条同正文的真实 `pi.user`：也不补（宁可少一条本地气泡，
///   不要屏幕上并排两条一模一样的话）。
pub fn replace(
    incoming: &[Entry],
    optimistic: &[(i64, String)],
    placed: &HashSet<i64>,
) -> Vec<Entry> {
    let mut out = dedupe(incoming);
    for (submission, text) in optimistic {
        if placed.contains(submission) {
            continue;
        }
        if out.iter().any(|entry| {
            entry.kind == "pi.user"
                && !entry.id.is_null()
                && entry.text.as_deref() == Some(text.as_str())
        }) {
            continue;
        }
        if out
            .iter()
            .any(|entry| entry.kind == "pi.user" && entry.id.is_null())
        {
            continue;
        }
        out.push(Entry {
            id: serde_json::Value::Null,
            kind: "pi.user".into(),
            text: Some(text.clone()),
            parent: None,
            extra: Default::default(),
        });
    }
    out
}

/// 按 durable id 去重（后出现的覆盖先出现的，位置留在第一次出现处）。
/// `id=null` 的本地条目彼此不同（同正文也只留一条，由 [`replace`] 控制）。
pub fn dedupe(entries: &[Entry]) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::with_capacity(entries.len());
    let mut at: HashMap<String, usize> = HashMap::new();
    for entry in entries {
        match key(entry) {
            Some(id) => match at.get(&id) {
                Some(slot) => out[*slot] = entry.clone(),
                None => {
                    at.insert(id, out.len());
                    out.push(entry.clone());
                }
            },
            None => {
                if !out
                    .iter()
                    .any(|existing| key(existing).is_none() && same_entry(existing, entry))
                {
                    out.push(entry.clone());
                }
            }
        }
    }
    out
}

/// 真实用户消息到了：撤掉**一条**同正文的乐观气泡（只认 `id=null` 的本机形状）。
///
/// 一条真实 entry 只对一条本机气泡；同一句话真发过两次时，第二条真实 entry 到时
/// 再撤第二条（一次全撤会让屏幕上短暂少一条用户消息）。
fn drop_matching_optimistic(entries: &mut Vec<Entry>, real: &Entry) -> usize {
    let Some(text) = real.text.as_deref() else {
        return 0;
    };
    let Some(at) = entries.iter().rposition(|entry| {
        entry.id.is_null() && entry.kind == "pi.user" && entry.text.as_deref() == Some(text)
    }) else {
        return 0;
    };
    entries.remove(at);
    1
}

/// 左栏第二行的摘要 / 会话搜索的预览栏。**同一个来源**，两处不许各写一套。
///
/// 内部 record 返回空串 —— 调用方退回元信息那行（`#id · 模型 · 目录`），
/// 不把 checkpoint / memo 的载荷当聊天摘要。未知公开 kind 原样展示。
pub fn list_preview(last: Option<&SessionLast>) -> String {
    let Some(last) = last else {
        return String::new();
    };
    entry_preview(&last.kind, last.text.as_deref().unwrap_or(""))
}

/// 一条 entry 的「人话摘要」。左栏第二行、搜索预览、聊天里的系统 / 压缩条目
/// 共用这一份口径 —— 内部 record 空串，未知公开 kind 原样展示。
pub fn entry_preview(kind: &str, text: &str) -> String {
    let flat = flat_preview(text);
    match classify(kind) {
        Kind::Internal => String::new(),
        Kind::User | Kind::Assistant | Kind::Unknown => flat,
        Kind::Tool => {
            if flat.is_empty() {
                "工具调用".into()
            } else {
                format!("工具输出 · {flat}")
            }
        }
        Kind::System => "系统提示已更新".into(),
        Kind::Reset => {
            if flat.is_empty() {
                "上下文已重置".into()
            } else {
                format!("上下文已重置 · {flat}")
            }
        }
        Kind::Compaction => {
            if flat.is_empty() {
                "上下文已压缩".into()
            } else {
                format!("上下文已压缩 · {flat}")
            }
        }
        // 审计记录正文恒为空（没有 `model`）；左栏第二行给一句人话，
        // 别让「上一次操作是排除」的会话在列表里显得什么都没发生。
        Kind::ContextEdit => "上下文条目有调整".into(),
    }
}

/// 压缩摘要正文：去掉 `<summary>` 壳、摘掉 markdown 记号，留多行（最多 600 字）。
///
/// 和 [`entry_preview`] 的差别：那边是**目录/列表**用的单行预览，这边是聊天区
/// 摘要卡里给人读的正文 —— 该换行就换行，只是别把记号（`**` / `#` / 围栏）摊在
/// 卡上。上限 600 字：摘要再长也不该把聊天区顶成一面墙（原文照旧留在导出里）。
pub fn summary_plain(text: &str) -> String {
    let body = text.replace("<summary>", " ").replace("</summary>", " ");
    let plain = plain(&body);
    plain.trim().chars().take(600).collect()
}

/// `epoch ms → HH:MM`（本地时区）。读不出来给 `--:--`，不编一个时刻。
pub fn clock_hm(epoch_ms: i64) -> String {
    use chrono::TimeZone as _;
    chrono::Local
        .timestamp_millis_opt(epoch_ms)
        .single()
        .map(|at| at.format("%H:%M").to_string())
        .unwrap_or_else(|| "--:--".to_string())
}

/// 去掉摘要的 `<summary>…</summary>` 壳（压缩摘要正文长这样），再压成一行。
fn flat_preview(text: &str) -> String {
    let text = text.replace("<summary>", " ").replace("</summary>", " ");
    let plain = plain(&text);
    flat_one_line(&plain)
}

/// 压成一行、去掉多余空白、最多 160 字（跟 `session_nav::one_line` 同一口径）。
fn flat_one_line(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect()
}

/// 一条 `pi.tool-result` 的 durable 事实。嵌套调用（`callId` 含 `/`）也有，
/// **但它们不是普通 entry**：目录只数真实结果 entry，导出按结果 entry 折叠，
/// 不凭 `live.nestedTools` 伪造一条历史消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolFact {
    pub call_id: Option<String>,
    pub name: Option<String>,
    pub is_error: bool,
    pub duration_ms: Option<i64>,
    pub nested: bool,
}

/// 从 `pi.tool-result` 的 `model[0]` 读工具身份（引擎 `tool_result_entry` 的落库形状）。
pub fn tool_fact(entry: &Entry) -> Option<ToolFact> {
    if classify(&entry.kind) != Kind::Tool {
        return None;
    }
    let model = entry.extra.get("model")?.as_array()?.first()?.as_object()?;
    let call_id = model
        .get("toolCallId")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    Some(ToolFact {
        nested: call_id.as_deref().is_some_and(|id| id.contains('/')),
        name: model
            .get("toolName")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        is_error: model
            .get("isError")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        duration_ms: model.get("durationMs").and_then(serde_json::Value::as_i64),
        call_id,
    })
}

/// assistant entry 里 `toolCall` 块的实参：callId → arguments。
///
/// Desk-A2（#81）历史重建用：结果 entry 只有身份与结果，模型当时要什么参数
/// 在 assistant 的 `content[].toolCall` 里（`beforeTool` 改写后的实参只有 live 有，
/// 历史不编一份）。同一 callId 只取第一次出现的。
pub fn tool_arguments(entries: &[Entry]) -> std::collections::HashMap<String, serde_json::Value> {
    let mut out = std::collections::HashMap::new();
    for entry in entries {
        if classify(&entry.kind) != Kind::Assistant {
            continue;
        }
        let Some(model) = entry.extra.get("model").and_then(serde_json::Value::as_array) else {
            continue;
        };
        for message in model {
            let Some(blocks) = message.get("content").and_then(serde_json::Value::as_array) else {
                continue;
            };
            for block in blocks {
                if block.get("type").and_then(serde_json::Value::as_str) != Some("toolCall") {
                    continue;
                }
                let Some(id) = block.get("id").and_then(serde_json::Value::as_str) else {
                    continue;
                };
                if let Some(args) = block.get("arguments") {
                    out.entry(id.to_string()).or_insert_with(|| args.clone());
                }
            }
        }
    }
    out
}

/// Desk fork：这条会话从父会话分出来的话，**继承段** = 父会话里 `id <= at` 的 entry
/// （含分叉点这条，实测引擎 `entryId:139797 → at:139797`）。
///
/// 引擎 0.1.50 的 `GET /v1/sessions/:id/entries` 与首帧快照的 `entries[]` 都**不返回**
/// 子会话的父链历史（只存 `parent:{id, at}`，不复制 entry），所以这一段由客户端
/// 拉父会话再截断 —— 不编造、不把父会话的 entry 写回本地（`decisions.md` 2026-12-17）。
///
/// 入参 = 引擎给的那份**新的在前**，出口翻成**老的在前**（跟 `entries` 同一个方向）。
pub fn inherited_upto(entries: &[Entry], at: i64) -> Vec<Entry> {
    let mut kept: Vec<Entry> = entries
        .iter()
        .filter(|entry| entry.id.as_i64().is_some_and(|id| id <= at))
        .cloned()
        .collect();
    kept.sort_by_key(|entry| entry.id.as_i64().unwrap_or(i64::MIN));
    kept
}

/// Desk-A2（#81）：把历史切成「轮」，每轮带上它的工具调用。
///
/// 一轮 = 一条 `pi.user` 起到下一条 `pi.user` 之前（engine 的对话形状）。
/// 返回 `(user 下标, 该轮工具调用)`；工具调用为空的轮不出卡。
pub fn rounds_with_tools(entries: &[Entry]) -> Vec<(usize, Vec<crate::live::ToolRun>)> {
    let mut out: Vec<(usize, Vec<crate::live::ToolRun>)> = Vec::new();
    let mut start: Option<usize> = None;
    for (index, entry) in entries.iter().enumerate() {
        if classify(&entry.kind) == Kind::User {
            if let Some(at) = start {
                let runs = crate::live::history_runs(&entries[at..index]);
                if !runs.is_empty() {
                    out.push((at, runs));
                }
            }
            start = Some(index);
        }
    }
    if let Some(at) = start {
        let runs = crate::live::history_runs(&entries[at..]);
        if !runs.is_empty() {
            out.push((at, runs));
        }
    }
    out
}

/// entry 自己的时刻（`model[].timestamp`，epoch ms）。`GET /v1/entries` 不投影时间，
/// 只有快照与 `entry_appended` 的原始 record 带 —— 有就补进目录的 `times` 表，
/// 没有就不编日期（归「更早」）。
pub fn entry_time(entry: &Entry) -> Option<i64> {
    entry
        .extra
        .get("model")?
        .as_array()?
        .iter()
        .filter_map(|message| message.get("timestamp").and_then(serde_json::Value::as_i64))
        .next()
}

/// 列表 / 正文里的条目够不够「有话说」：空正文不画（坑.md 7），内部 record 不画。
pub fn chat_visible(entry: &Entry) -> bool {
    classify(&entry.kind).is_chat()
        && entry
            .text
            .as_deref()
            .map(|text| !text.trim().is_empty())
            .unwrap_or(false)
}

/// 当前滚动位置是不是贴着底。**只有贴底才跟随新内容**；用户翻旧账时
/// 分页 prepend、重连快照、压缩边界都不许把他甩到底部。
///
/// 参数是 gpui 的 `offset.y`（负值）/ `max_offset.y`（负值）/ 视口高度。
pub fn follow_bottom(offset_y: f32, max_offset_y: f32, viewport_h: f32) -> bool {
    -offset_y + viewport_h >= -max_offset_y - 4.0
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use serde_json::json;

    fn e(id: serde_json::Value, kind: &str, text: &str) -> Entry {
        Entry {
            id,
            kind: kind.into(),
            text: (!text.is_empty()).then(|| text.into()),
            parent: None,
            extra: Default::default(),
        }
    }

    /// 2026-12-18 真机 bug 的判据：主视图按 KEEP 硬切会落在最后一轮**中间**，
    /// 那片里没有 `pi.user` → `rounds_with_tools` 返回空 → 整轮的卡凭空消失。
    /// 从「最后一轮起点」切，卡必须在。
    #[test]
    fn 从最后一轮起点切_卡还在_切在轮中间就没有() {
        let entries = vec![
            e(json!(1), "pi.user", "第一句"),
            tool(2, "call_a", "bash", false),
            e(json!(3), "pi.user", "第二句"),
            tool(4, "call_b", "bash", false),
            tool(5, "call_c", "read", false),
        ];
        let from = crate::session_nav::active_floor(&entries).expect("有用户消息");
        assert_eq!(from, 2);
        let rounds = rounds_with_tools(&entries[from..]);
        assert_eq!(rounds.len(), 1, "最后一轮整轮在场就必须有一张卡");
        assert_eq!(rounds[0].1.len(), 2);

        // 切在轮中间（用户消息被切掉）：这就是旧行为，卡没了。钉住它，
        // 免得以后又把主视图裁剪写成「按条数硬切」。
        assert!(rounds_with_tools(&entries[3..]).is_empty());
    }

    fn tool(id: i64, call: &str, name: &str, error: bool) -> Entry {
        Entry {
            id: json!(id),
            kind: "pi.tool-result".into(),
            text: Some("输出".into()),
            parent: None,
            extra: HashMap::from([(
                "model".into(),
                json!([{
                    "role": "toolResult",
                    "toolCallId": call,
                    "toolName": name,
                    "isError": error,
                    "durationMs": 12
                }]),
            )]),
        }
    }

    /// Desk fork：继承段截到分叉点（含它），出口翻成老的在前。
    ///
    /// 引擎给的是**新的在前**（`/v1/sessions/:id/entries` 的顺序），这里判据是
    /// 「`id <= at` 的都在、`> at` 的一条都不在、顺序跟 `entries` 一致」。
    #[test]
    fn 继承段截到分叉点且老的在前() {
        let items = vec![
            e(json!(105), "pi.assistant", "更晚的"),
            e(json!(104), "pi.tool-result", "分叉点这条"),
            e(json!(101), "pi.user", "更早的"),
        ];
        let kept = inherited_upto(&items, 104);
        assert_eq!(
            kept.iter().map(|x| x.id.as_i64().unwrap()).collect::<Vec<_>>(),
            vec![101, 104],
            "含分叉点、不含它之后的，且翻成老的在前"
        );
        assert!(inherited_upto(&items, 0).is_empty(), "at 之前没东西就是空");
    }

    /// 一条被排除的目标：`contextExcluded: true` + 决定它的审计 id（引擎投影形状）。
    fn gray(id: i64, by: i64) -> Entry {
        with_projection(e(json!(id), "pi.assistant", "two"), true, Some(json!(by)))
    }

    /// 补上 `contextExcluded` / `contextExcludedBy` 两个投影键（引擎**总是**发这两个键）。
    fn with_projection(
        mut entry: Entry,
        excluded: bool,
        by: Option<serde_json::Value>,
    ) -> Entry {
        entry.extra.insert("contextExcluded".into(), json!(excluded));
        entry
            .extra
            .insert("contextExcludedBy".into(), by.unwrap_or(serde_json::Value::Null));
        entry
    }

    /// `entry_appended` 上的 `pi.context-edit` 原始 record：没有投影字段、
    /// `text` 空、`edits` 是完整数组（内核 `#168` 的帧形状）。
    fn audit(id: i64, edits: serde_json::Value) -> Entry {
        Entry {
            id: json!(id),
            kind: "pi.context-edit".into(),
            text: Some(String::new()),
            parent: None,
            extra: HashMap::from([("edits".into(), edits)]),
        }
    }

    fn last(kind: &str, text: &str) -> SessionLast {
        serde_json::from_value(json!({ "id": 9, "kind": kind, "text": text })).unwrap()
    }

    /// 判据 1：`entry_appended` 重放 / 分页与新数据重叠都按 durable id 幂等。
    #[test]
    fn 同一_entry_id_只留一条_后到的内容覆盖() {
        let mut entries = vec![e(json!(2), "pi.user", "问")];
        let report = merge(&mut entries, &[e(json!(2), "pi.user", "问（更新）")]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].text.as_deref(), Some("问（更新）"));
        assert_eq!((report.added, report.replaced), (0, 1));
    }

    /// 分页 prepend（更旧的页）按 id 插到前面，不按到达顺序、不重复。
    #[test]
    fn 分页_prepend_按_id_插到前面() {
        let mut entries = vec![e(json!(10), "pi.user", "新")];
        let report = merge(
            &mut entries,
            &[
                e(json!(3), "pi.user", "旧一"),
                e(json!(4), "pi.assistant", "旧答"),
                e(json!(10), "pi.user", "新"),
            ],
        );
        let ids: Vec<i64> = entries.iter().filter_map(|e| e.id.as_i64()).collect();
        assert_eq!(ids, vec![3, 4, 10]);
        assert_eq!(report.added, 2);
        assert_eq!(report.replaced, 1);
    }

    /// 乐观气泡对账：真实用户 entry 一到，同正文的 `id=null` 气泡撤掉，
    /// 屏幕上只留引擎那条（判据 1：不与乐观气泡重复）。
    #[test]
    fn 真实用户消息对账掉乐观气泡() {
        let mut entries = vec![e(serde_json::Value::Null, "pi.user", "同一句")];
        let report = merge(&mut entries, &[e(json!(7), "pi.user", "同一句")]);
        assert_eq!(report.optimistic_dropped, 1);
        assert_eq!(entries.len(), 1);
        assert!(!entries[0].id.is_null());
    }

    /// 另一条同正文的真实消息不会被误删：乐观气泡只撤一次。
    #[test]
    fn 对账只撤本地_null_气泡() {
        let mut entries = vec![
            e(serde_json::Value::Null, "pi.user", "同一句"),
            e(json!(7), "pi.user", "同一句"),
        ];
        merge(&mut entries, &[e(json!(8), "pi.user", "同一句")]);
        let nulls = entries.iter().filter(|e| e.id.is_null()).count();
        let reals = entries.iter().filter(|e| !e.id.is_null()).count();
        assert_eq!((nulls, reals), (0, 2));
    }

    /// `replace`：整份历史替换时，run 已收下的 submission 不再重插乐观气泡；
    /// 未接管的才补，且同正文不重复。
    #[test]
    fn 历史整份替换只补未被接管的乐观气泡() {
        let entries = vec![
            e(json!(11), "pi.user", "第一句"),
            e(json!(12), "pi.assistant", "答"),
        ];
        let optimistic = vec![(51, "第一句".to_string()), (52, "排队那句".to_string())];
        let placed = HashSet::from([51]);
        let out = replace(&entries, &optimistic, &placed);
        assert_eq!(out.len(), 3, "51 已 placed 不补；52 是排队，补一条");
        assert_eq!(
            out.iter().filter(|entry| entry.id.is_null()).count(),
            1,
            "只有未 placed 的 52 是乐观气泡"
        );
        assert_eq!(
            out.last().and_then(|entry| entry.text.as_deref()),
            Some("排队那句")
        );
    }

    /// 没 placed 但正文已经在历史里：也不补第二条。
    #[test]
    fn 乐观气泡同正文不重复插() {
        let entries = vec![e(json!(11), "pi.user", "同一句")];
        let out = replace(&entries, &[(51, "同一句".into())], &HashSet::new());
        assert_eq!(out.iter().filter(|entry| entry.id.is_null()).count(), 0);
    }

    /// 一条历史都没接管：未 placed 的排队输入补气泡（用户看得到「还没发出去」）。
    #[test]
    fn 未接管的乐观气泡照补() {
        let out = replace(&[], &[(51, "排队那句".into())], &HashSet::new());
        assert_eq!(out.len(), 1);
        assert!(out[0].id.is_null());
    }

    /// 判据 11：内部文档 / 任务 record 不是 entry，预览与聊天都不展示其载荷。
    #[test]
    fn 内部_record_不当聊天摘要() {
        for kind in ["pi.live", "pi.memo", "pi.signal", "pi.usage", "pi.ext"] {
            assert_eq!(classify(kind), Kind::Internal, "{kind}");
            assert_eq!(
                list_preview(Some(&last(kind, "{\"checkpoint\":\"secret\"}"))),
                ""
            );
            assert!(!chat_visible(&e(json!(1), kind, "secret")));
        }
    }

    /// 公开未知 kind 原样保留（协议是哑的，不能静默丢）。
    #[test]
    fn 未知公开_kind_照常展示() {
        assert_eq!(classify("pi.future"), Kind::Unknown);
        assert_eq!(
            list_preview(Some(&last("pi.future", "以后才有的条目"))),
            "以后才有的条目"
        );
    }

    /// 列表摘要：多 assistant / 工具 / reset / compaction 各说各的话，
    /// 压缩摘要的 `<summary>` 壳不冒充聊天正文。
    #[test]
    fn 列表摘要按_kind_说人话() {
        assert_eq!(
            list_preview(Some(&last("pi.assistant", "答完了"))),
            "答完了"
        );
        assert_eq!(
            list_preview(Some(&last("pi.tool-result", "[error] 找不到分支"))),
            "工具输出 · [error] 找不到分支"
        );
        assert_eq!(
            list_preview(Some(&last("pi.system", "你是一个助手"))),
            "系统提示已更新"
        );
        assert_eq!(
            list_preview(Some(&last("pi.reset", "handoff: 继续"))),
            "上下文已重置 · handoff: 继续"
        );
        assert_eq!(
            list_preview(Some(&last(
                "pi.compaction",
                "<summary>旧上下文摘要</summary>"
            ))),
            "上下文已压缩 · 旧上下文摘要"
        );
    }

    /// 判据 2：空正文的边界也有可读边界（reset 以前落 `_` 兜底只剩空串）。
    #[test]
    fn 空正文的边界也有可读边界() {
        assert_eq!(entry_preview("pi.reset", ""), "上下文已重置");
        assert_eq!(entry_preview("pi.compaction", ""), "上下文已压缩");
        assert_eq!(entry_preview("pi.system", ""), "系统提示已更新");
    }

    /// 工具身份从结果 entry 的 `model[0]` 读；嵌套调用靠 callId 两级身份认出来。
    #[test]
    fn 工具事实按_call_id_关联() {
        let fact = tool_fact(&tool(21, "call-1/a", "search", true)).unwrap();
        assert_eq!(fact.call_id.as_deref(), Some("call-1/a"));
        assert_eq!(fact.name.as_deref(), Some("search"));
        assert!(fact.is_error);
        assert!(fact.nested);
        assert_eq!(fact.duration_ms, Some(12));
        assert!(tool_fact(&e(json!(1), "pi.assistant", "不是工具")).is_none());
    }

    /// 判据 6：用户翻着旧账时，新条目 / 分页 prepend 不许把他甩到底部。
    #[test]
    fn 只有贴底才跟随新内容() {
        // offset=-900, max=-1000, viewport=100 → 贴底。
        assert!(follow_bottom(-900.0, -1000.0, 100.0));
        // 翻到上面：不跟随。
        assert!(!follow_bottom(-100.0, -1000.0, 100.0));
    }

    /// 去重：同一 id 只留一条（保留第一次出现的位置，内容用最后一份）。
    #[test]
    fn 去重按_id_留最后一份内容() {
        let out = dedupe(&[
            e(json!(1), "pi.user", "旧"),
            e(json!(2), "pi.assistant", "答"),
            e(json!(1), "pi.user", "新"),
        ]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].text.as_deref(), Some("新"));
        assert_eq!(out[1].kind, "pi.assistant");
    }

    /// Desk-A6R2（#94）判据 1：上下文排除走**既有** `entry_appended` 帧 ——
    /// 一帧到位，目标当场变灰（`contextExcluded` + 决定它的审计 id），
    /// 不需要第二次 `GET /v1/entries`。审计 entry 自己也进历史（审计可见）。
    #[test]
    fn 上下文编辑帧当场把目标标成已排除() {
        let mut entries = vec![
            e(json!(10), "pi.user", "one"),
            e(json!(11), "pi.assistant", "two"),
        ];
        let frame = audit(12, json!([{ "action": "omit", "target": 11 }]));
        let report = merge(&mut entries, &[frame]);
        let target = entries.iter().find(|x| x.id == json!(11)).unwrap();
        assert!(target.context_excluded(), "omit 之后目标在灰态里");
        assert_eq!(target.context_excluded_by(), Some(12), "谁排除的：审计 entry id");
        assert_eq!(report.added, 1, "审计 entry 自己进历史");
        assert!(
            entries.iter().any(|x| x.kind == "pi.context-edit"),
            "审计记录不许被当成噪音丢掉"
        );
        let audit = entries.iter().find(|x| x.kind == "pi.context-edit").unwrap();
        assert!(!chat_visible(audit), "审计记录不是聊天正文（空正文）");
    }

    /// restore 的帧同样是一帧到位：目标回到「在上下文里」，审计指针清空。
    #[test]
    fn restore_帧把灰态恢复() {
        let mut entries = vec![gray(11, 12)];
        let frame = audit(
            13,
            json!([{ "action": "replace", "target": 11, "messages": [] }]),
        );
        merge(&mut entries, &[frame]);
        let target = entries.iter().find(|x| x.id == json!(11)).unwrap();
        assert!(!target.context_excluded(), "restore 之后不再是灰的");
        assert_eq!(target.context_excluded_by(), None, "审计指针回到 null");
    }

    /// 判据 2 / 评审 SP-5：restore 会把 `contextExcludedBy` 清回 `null`（引擎投影形状），
    /// 但「最后一次审计是 13 号 restore」这件事留在本机水位 [`AUDITED_BY`] 上 ——
    /// 一条**迟到**的旧 `omit` 帧（`live.rs` 去重窗口 2048 帧以外重放）不许把刚恢复的
    /// 条目重新灰化；水位只挡旧的，**新的** `omit` 照常生效。
    #[test]
    fn restore_之后迟到的旧_omit_帧不再灰化() {
        let mut entries = vec![
            e(json!(10), "pi.user", "one"),
            e(json!(11), "pi.assistant", "two"),
        ];
        merge(
            &mut entries,
            &[audit(12, json!([{ "action": "omit", "target": 11 }]))],
        );
        merge(
            &mut entries,
            &[audit(
                13,
                json!([{ "action": "replace", "target": 11, "messages": [] }]),
            )],
        );
        let target = entries.iter().find(|x| x.id == json!(11)).unwrap();
        assert!(!target.context_excluded(), "restore 之后不再是灰的");
        assert_eq!(
            target.context_excluded_by(),
            None,
            "投影形状照引擎：没被排除时 contextExcludedBy 是 null"
        );
        assert_eq!(
            target.extra.get(AUDITED_BY).and_then(|v| v.as_i64()),
            Some(13),
            "水位留着：最后一次落到这条目标的是 13 号 restore"
        );

        // 12 号那条旧 omit 帧迟到重放（去重窗口外的重复帧拦不住，见 `live.rs`）。
        merge(
            &mut entries,
            &[audit(12, json!([{ "action": "omit", "target": 11 }]))],
        );
        let target = entries.iter().find(|x| x.id == json!(11)).unwrap();
        assert!(
            !target.context_excluded(),
            "restore 之后迟到的旧 omit 不许重新灰化（评审 SP-5）"
        );

        // 水位只挡旧的：14 号新 omit 照常生效。
        merge(
            &mut entries,
            &[audit(14, json!([{ "action": "omit", "target": 11 }]))],
        );
        let target = entries.iter().find(|x| x.id == json!(11)).unwrap();
        assert!(target.context_excluded(), "新的 omit 比水位新，必须生效");
        assert_eq!(target.context_excluded_by(), Some(14));
    }

    /// latest-wins：已经由**更新**的审计决定的灰态，不被迟到的旧审计改回来。
    #[test]
    fn 迟到的旧审计不能盖掉已生效的新编辑() {
        let mut entries = vec![gray(11, 13)];
        let stale = audit(12, json!([{ "action": "replace", "target": 11 }]));
        merge(&mut entries, &[stale]);
        let target = entries.iter().find(|x| x.id == json!(11)).unwrap();
        assert!(target.context_excluded(), "13 号排除还在，12 号的 restore 迟到不生效");
        assert_eq!(target.context_excluded_by(), Some(13));
    }

    /// 同一帧重放（同一个审计 entry）是幂等的：灰态与审计指针都不动。
    #[test]
    fn 同一条审计帧重放不改灰态() {
        let mut entries = vec![
            e(json!(10), "pi.user", "one"),
            e(json!(11), "pi.assistant", "two"),
        ];
        let frame = audit(12, json!([{ "action": "omit", "target": 11 }]));
        merge(&mut entries, std::slice::from_ref(&frame));
        let before = entries
            .iter()
            .find(|x| x.id == json!(11))
            .unwrap()
            .extra
            .clone();
        merge(&mut entries, &[frame]);
        let after = &entries.iter().find(|x| x.id == json!(11)).unwrap().extra;
        assert_eq!(&before, after, "重放不动目标一个字节");
    }

    /// 判据 2：重连 / resync 的快照**按 durable id 覆盖**（`merge`）时以引擎投影为准 ——
    /// 即使同一批里带着审计记录的 `edits`，目标的 `contextExcluded: false` 说了算。
    #[test]
    fn 快照的投影优先于本地推的灰态() {
        let mut entries = vec![gray(11, 12)];
        // 快照那一批：引擎投影说「回来了」，审计记录也在（带投影键 = 投影面）。
        let restored = with_projection(e(json!(11), "pi.assistant", "two"), false, None);
        let audit_frame = with_projection(
            audit(12, json!([{ "action": "omit", "target": 11 }])),
            false,
            None,
        );
        merge(&mut entries, &[restored, audit_frame]);
        let target = entries.iter().find(|x| x.id == json!(11)).unwrap();
        assert!(
            !target.context_excluded(),
            "快照是权威面：本地从 edits 推的灰态不许盖过引擎投影"
        );
        assert_eq!(target.context_excluded_by(), None);
        assert!(
            !target.extra.contains_key(AUDITED_BY),
            "本机水位也只是缓存：快照一到就被整条盖掉（它不是第二份真相）"
        );
    }

    /// 审计帧点名一条**不在本机历史里**的目标：不动别的条目、不凭空造目标。
    #[test]
    fn 目标不在历史里就只记审计() {
        let mut entries = vec![e(json!(10), "pi.user", "one")];
        merge(
            &mut entries,
            &[audit(12, json!([{ "action": "omit", "target": 999 }]))],
        );
        assert_eq!(entries.len(), 2, "只有审计 entry 长出来");
        assert!(entries.iter().all(|x| !x.context_excluded()));
        assert_eq!(entries.iter().find(|x| x.id == json!(10)).unwrap().extra, HashMap::new(), "没目标的帧不误伤");
    }

    /// `pi.context-edit` 是审计记录，不是聊天正文（#94 的归类决定）：
    /// 不进聊天区、不冒充聊天摘要，左栏列表退元信息行。
    #[test]
    fn 上下文编辑是审计记录不是聊天正文() {
        assert_eq!(classify("pi.context-edit"), Kind::ContextEdit);
        assert!(!chat_visible(&e(json!(1), "pi.context-edit", "")));
        assert_eq!(entry_preview("pi.context-edit", ""), "上下文条目有调整");
        assert_eq!(entry_preview("pi.context-edit", "不该露出来"), "上下文条目有调整");
    }

    /// 边界分类：reset 与 compaction 都是边界，但**不是**同一种。
    #[test]
    fn reset_和_compaction_是两种边界() {
        assert_eq!(classify("pi.reset").boundary(), Some(BoundaryKind::Reset));
        assert_eq!(
            classify("pi.compaction").boundary(),
            Some(BoundaryKind::Compaction)
        );
        assert_eq!(classify("pi.user").boundary(), None);
        assert_eq!(BoundaryKind::Reset.label(), "新上下文");
        assert_eq!(BoundaryKind::Compaction.label(), "上下文已压缩");
    }
}
