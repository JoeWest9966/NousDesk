//! 会话内跳转的**纯逻辑**：把一会话的 entries 切成「一轮一轮」，再按天分组。
//!
//! 这一层不碰 GPUI、不碰 HTTP，只吃 `Entry` + 引擎 snapshot 里带来的时间戳，
//! 所以能拿数字直接钉住单测。面板块那条左列叫「目录，不是清单」——
//! 这里也一样：**不产生任何状态、不存盘、不写回引擎**。
//!
//! 「一轮」= 一条 `pi.user` 到下一个 `pi.user` 之间夹的所有东西（回答、工具输出）。
//! 时间戳来自 SSE 首帧 `snapshot.entries[].model[].timestamp`；引擎没给就是 `None`，
//! 一律归到「更早」，**不拿文件时间、不拿当天日期冒充**。

use std::collections::HashMap;

use chrono::{Datelike as _, Local, TimeZone as _};
use nous_engine::types::Entry;

use crate::history::{BoundaryKind, Kind, classify, tool_fact};

/// 目录里的一行。
///
/// Desk-A10（#89）起不再假设「一个用户消息 = 一轮 = 一条回答」：
/// - `continue` 起的一轮**没有用户 entry**，用第一条公开 entry 当起点（`synthetic`）；
/// - 同一轮可以有多条 assistant（onYield / afterRun 之后继续）；
/// - `pi.system`（write 落地、系统提示变更）与未知公开 entry 都挂进当前轮，不丢；
/// - 工具数按 **durable callId** 数（同一条 `pi.tool-result` 重放不涨）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavRound {
    /// 第几轮（目录序号 - 1）。
    pub index: usize,
    /// 这一轮的第一条公开 entry 在 `entries` 里的下标（已翻正，旧的在前面）。
    pub entry_index: usize,
    /// 用户问了什么（已压成一行）；没有用户消息的轮次是「（续跑）」。
    pub text: String,
    /// 引擎给的时刻，epoch ms。**没有就是没有**。
    pub at: Option<i64>,
    /// 这一轮里不同的 `pi.tool-result` callId 数（没有 callId 时按 entry 数）。
    pub tools: usize,
    /// 这一轮里 assistant 条数（多段回答 / afterRun 续写都算）。
    pub assistants: usize,
    /// 这一轮里写入型 entry（`pi.system`：`write` 落地 / 系统提示变更）的条数。
    pub writes: usize,
    /// 这一轮里回答含代码围栏的条数。
    pub codes: usize,
    /// 这一轮在读水位之后（引擎没给水位就不标）。
    pub after_read: bool,
    /// Desk-A10（#89）：这一轮的上下文边界（reset 或 compaction）。两者语义不同：
    /// reset 开新上下文，compaction 只压缩旧上下文（旧 entry 仍在库里）。
    ///
    /// **边界只有一个判据**：A6 那条布尔 `reset` 已在 #99 删掉 —— 目录 chip / 灰段 /
    /// 导出都只读这个字段，不再有第二个能漂的布尔。
    pub boundary: Option<BoundaryKind>,
    /// 这一轮不是用户发起的（`continue` / 后台任务续写），没有用户消息可跳。
    pub synthetic: bool,
    /// Desk-A6R2（#94）：这一轮**整轮**都不在当前分支的模型上下文里时的成因。
    /// `None` = 至少有一条正文在上下文里（部分排除不算整轮灰）。
    pub gray: Option<GrayCause>,
    /// 连续灰段号：相邻、同成因的灰轮**共用一个号**（判据 3 的「合并」）。
    /// UI 画一条带，不画 N 块；不同成因 / 中间夹着非灰轮就换号。
    pub gray_segment: Option<usize>,
    /// 这一轮里被条目级排除的正文条目数（部分排除也数）。#95 用它标
    /// 「N 条已排除」，不靠 UI 再数一遍。reset 灰因不计在这里（两件事）。
    pub excluded: usize,
}

/// 灰段成因（Desk-A6R2 / #94 判据 3）。**两种不许混称**：
/// 它们表达的是两件不同的事，画法可以像，恢复方式完全不同。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrayCause {
    /// 在当前上下文起点（`snapshot.context.startEntryId`）**之前**：reset 开的
    /// 新上下文（compaction 也移动这个下界 —— 二者共用同一个边界概念，
    /// 这里不新增第二种边界）。恢复方式是从旧上下文 fork / 往回翻，不是「恢复条目」。
    Reset,
    /// 被**条目级排除**（`contextExcluded`）从当前分支的模型上下文里拿掉：
    /// 条目还在库里、还能读，用 `POST …/context/exclusions` 的 restore 恢复。
    /// **不是删除、不是归档**（#94 判据 6）。
    Excluded,
}

/// 一组（一天，或者「更早」）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavDay {
    pub label: String,
    pub rounds: Vec<NavRound>,
}

/// 主视图留最近几条。**这是 9 号方案的根本**：聊天区永远短。
pub const KEEP: usize = 12;

/// 主视图从哪个 entry 开始。
pub fn main_from(len: usize) -> usize {
    len.saturating_sub(KEEP)
}

/// 把「你问过的」按天分组。
///
/// `times` 是「entry id → epoch ms」，来自 SSE snapshot；查不到的就是 `None`。
/// `read_at` / `has_unread` 决定要不要画红点：**没未读就一个都不标**，
/// 水位的真相在引擎那边（见 `UnreadState`），客户端不数数。
///
/// `context_start` 是 `snapshot.context.startEntryId`（`None` = 从第一条起）；
/// 起点之前的轮整轮灰（[`GrayCause::Reset`]）。条目级排除（[`GrayCause::Excluded`]）
/// 直接从每条 entry 的 `contextExcluded` 投影读 —— **不存第二份排除表**。
pub fn build_nav(
    entries: &[Entry],
    times: &HashMap<String, i64>,
    read_at: Option<i64>,
    has_unread: bool,
    context_start: Option<i64>,
) -> Vec<NavDay> {
    // 一轮的构建器：`NavRound` 是输出形状，工具去重 / 计数在本地攒。
    struct Round {
        round: NavRound,
        tool_keys: Vec<String>,
        /// 这一轮里参与灰态判定的正文条目数（不含内部 / 审计 / 边界）。
        chat_entries: usize,
        /// 其中不在当前上下文里的条数。
        gray_entries: usize,
        /// 第一条灰条目的成因；`mixed` = 一轮里混了两种成因（整轮不算灰，换段）。
        first_gray: Option<GrayCause>,
        mixed: bool,
    }

    impl Round {
        fn new(
            index: usize,
            entry_index: usize,
            text: String,
            at: Option<i64>,
            boundary: Option<BoundaryKind>,
            synthetic: bool,
        ) -> Self {
            Self {
                round: NavRound {
                    index,
                    entry_index,
                    text,
                    at,
                    tools: 0,
                    assistants: 0,
                    writes: 0,
                    codes: 0,
                    after_read: false,
                    boundary,
                    synthetic,
                    gray: None,
                    gray_segment: None,
                    excluded: 0,
                },
                tool_keys: Vec::new(),
                chat_entries: 0,
                gray_entries: 0,
                first_gray: None,
                mixed: false,
            }
        }

        /// 记账一条**上下文正文**条目的灰态（#94）：整轮灰才给 `gray`，部分排除只报条数。
        ///
        /// 只给「模型看得到的正文」记账（user / assistant / tool-result）：
        /// `pi.system` 那种写入 record 挂在轮里是为了数「写 N」，它本身不在上下文里，
        /// 不该把整轮挡在「灰」外面 —— 2026-12-07 真机：8 条正文全排除 + 1 条 write
        /// record，目录里就一直是「⊘ 8」而不是一条灰带。
        fn account(&mut self, cause: Option<GrayCause>) {
            self.chat_entries += 1;
            let Some(cause) = cause else { return };
            self.gray_entries += 1;
            match self.first_gray {
                None => self.first_gray = Some(cause),
                Some(seen) if seen != cause => self.mixed = true,
                _ => {}
            }
            if cause == GrayCause::Excluded {
                self.round.excluded += 1;
            }
        }

        fn finish(self, read_at: Option<i64>, has_unread: bool) -> NavRound {
            let mut round = self.round;
            round.tools = self.tool_keys.len();
            round.after_read = has_unread
                && read_at.is_some()
                && round.at.is_some_and(|t| t > read_at.unwrap_or(i64::MAX));
            if self.chat_entries > 0 && self.gray_entries == self.chat_entries && !self.mixed {
                round.gray = self.first_gray;
            }
            round
        }
    }

    let mut rounds: Vec<NavRound> = Vec::new();
    let mut cur: Option<Round> = None;
    // reset / compaction 之后的第一条公开 entry：这一轮带边界标记。边界条目不占一轮
    // —— 它既不是用户消息也不是回答；边界信息落在「重新进场的那条」上。
    let mut pending: Option<BoundaryKind> = None;

    for (i, entry) in entries.iter().enumerate() {
        let kind = classify(&entry.kind);
        if matches!(kind, Kind::Internal | Kind::ContextEdit) {
            // 文档 / 任务 record 冒进了 entries：不是聊天，不切轮、不计数。
            // 审计记录（`pi.context-edit`）同理：灰态在目标条目上，这条自己不占轮。
            continue;
        }
        if let Some(boundary) = kind.boundary() {
            // 上下文边界：关掉当前轮，下一条公开 entry 带标记。
            pending = Some(boundary);
            if let Some(done) = cur.take() {
                rounds.push(done.finish(read_at, has_unread));
            }
            continue;
        }
        let id = entry_key(&entry.id);
        let at = times.get(&id).copied();
        let gray = gray_cause(entry, context_start);
        if kind == Kind::User {
            if let Some(done) = cur.take() {
                rounds.push(done.finish(read_at, has_unread));
            }
            let text = one_line(entry.text.as_deref().unwrap_or(""));
            // 空正文的用户消息也占一轮（引擎会给「有 entry 没内容」，坑.md 7）——
            // 目录里显示成「（空消息）」，别让它凭空消失。
            cur = Some(Round::new(
                rounds.len(),
                i,
                if text.is_empty() {
                    "（空消息）".into()
                } else {
                    text
                },
                at,
                pending.take(),
                false,
            ));
        } else if cur.is_none() {
            // 非用户 entry：没有当前轮就表明这是 `continue` / 后台续写起的一轮
            // （没有用户消息可挂）。目录里给它一行，而不是把这些 entry 整段吞掉。
            cur = Some(Round::new(
                rounds.len(),
                i,
                "（续跑）".into(),
                at,
                pending.take(),
                true,
            ));
        }
        let Some(round) = cur.as_mut() else {
            continue;
        };
        // 只有上下文正文才参与「整轮灰」的记账（见 `account` 的注释）。
        if is_context_body(kind) {
            round.account(gray);
        }
        match kind {
            Kind::User => {}
            Kind::Assistant => {
                round.round.assistants += 1;
                if entry.text.as_deref().is_some_and(|t| t.contains("```")) {
                    round.round.codes += 1;
                }
            }
            Kind::Tool => {
                // 工具按 durable callId 数：同一条结果 entry 重放不涨；
                // 没有 callId（老形状）才退化成按 entry 数。
                let key = tool_fact(entry)
                    .and_then(|fact| fact.call_id)
                    .unwrap_or_else(|| format!("entry:{i}"));
                if !round.tool_keys.contains(&key) {
                    round.tool_keys.push(key);
                }
            }
            // `write` 落地（不产生回答）与系统提示变更：挂进当前轮，算「写入」，
            // 不冒充用户消息、也不当成 assistant 回答。
            Kind::System => round.round.writes += 1,
            // 未知公开 kind：保留在轮里（没有独立计数），不丢事实。
            Kind::Unknown => {}
            Kind::Reset | Kind::Compaction | Kind::Internal | Kind::ContextEdit => {
                unreachable!()
            }
        }
    }
    if let Some(done) = cur {
        rounds.push(done.finish(read_at, has_unread));
    }

    // 判据 3：连续、同成因的灰轮共用一个段号；中间夹一条非灰轮就换段。
    let mut last_gray: Option<(GrayCause, usize)> = None;
    let mut next_segment = 0usize;
    for round in &mut rounds {
        match round.gray {
            Some(cause) => {
                let segment = match last_gray {
                    Some((seen, segment)) if seen == cause => segment,
                    _ => {
                        let segment = next_segment;
                        next_segment += 1;
                        segment
                    }
                };
                round.gray_segment = Some(segment);
                last_gray = Some((cause, segment));
            }
            None => last_gray = None,
        }
    }

    // 按时间顺序分组，相邻的同Label合成一组；「更早」永远排最前。
    let now = Local::now().timestamp_millis();
    let mut out: Vec<NavDay> = Vec::new();
    let mut earlier: Vec<NavRound> = Vec::new();
    for r in rounds {
        match r.at {
            None => earlier.push(r),
            Some(at) => {
                let label = day_label(Some(at), now);
                match out.last_mut() {
                    Some(g) if g.label == label => g.rounds.push(r),
                    _ => out.push(NavDay {
                        label,
                        rounds: vec![r],
                    }),
                }
            }
        }
    }
    if !earlier.is_empty() {
        out.insert(
            0,
            NavDay {
                label: "更早".into(),
                rounds: earlier,
            },
        );
    }
    out
}

/// 这条 entry 在不在当前分支的模型上下文里；不在就给成因（#94）。
///
/// 两种成因分开：起点之前（[`GrayCause::Reset`]）与条目级排除
/// （[`GrayCause::Excluded`]）。**不新增第二个边界概念** —— 起点就是引擎
/// `snapshot.context.startEntryId` 那一个下界（reset / compaction 共用）。
/// #95 起也由 `context_edit.rs` 复用（目录勾选 / 气泡灰标 / 可恢复集合都得跟
/// 这里判同一个成因），所以是 `pub(crate)` —— **判定只有这一份**。
/// 这条 entry 是不是**模型看得到的上下文正文**（user / assistant / tool-result）。
///
/// 目录「整轮灰」的记账只认这类：`pi.system` 写入 record、审计 / 内部 record 都
/// 不是模型上下文的一部分，它们在场不该把一轮挡成「部分排除」。
pub(crate) fn is_context_body(kind: Kind) -> bool {
    matches!(kind, Kind::User | Kind::Assistant | Kind::Tool)
}

pub(crate) fn gray_cause(entry: &Entry, context_start: Option<i64>) -> Option<GrayCause> {
    if let (Some(start), Some(id)) = (context_start, entry.id.as_i64())
        && id < start
    {
        return Some(GrayCause::Reset);
    }
    entry.context_excluded().then_some(GrayCause::Excluded)
}

/// 当前活跃这一轮从哪条 entry 起 —— 起点取最后一条用户消息；没有用户消息
/// （`continue` 起头）就退到最后一次上下文边界；都没有就从第一条起。
///
/// 主视图裁剪用它（`Desktop::sync_nav_floor` → `main_from_floor`）：
/// **不许把最后一轮切一半**，切一半的后果是那轮的工具有卡「凭空消失」（2026-12-18 真机）。
pub fn active_floor(entries: &[Entry]) -> Option<usize> {
    entries
        .iter()
        .rposition(|entry| entry.kind == "pi.user")
        .or_else(|| {
            entries
                .iter()
                .rposition(|entry| matches!(classify(&entry.kind), Kind::Reset | Kind::Compaction))
        })
        .or_else(|| (!entries.is_empty()).then_some(0))
}

/// 主视图起点：默认只留最近 `KEEP` 条，但**活跃轮次的下限优先**
/// （更早的靠往上滚 / 点目录里那一轮展开）。
pub fn main_from_floor(len: usize, floor: Option<usize>) -> usize {
    match floor {
        Some(floor) => main_from(len).min(floor),
        None => main_from(len),
    }
}

/// 这一刻在哪一组。`None` = 「更早」，**不是**今天。
pub fn day_label(at: Option<i64>, now: i64) -> String {
    let Some(ms) = at else { return "更早".into() };
    let (Some(t), Some(n)) = (
        Local.timestamp_millis_opt(ms).single(),
        Local.timestamp_millis_opt(now).single(),
    ) else {
        return "更早".into();
    };
    let days = (n.date_naive() - t.date_naive()).num_days();
    match days {
        0 => "今天".into(),
        1 => "昨天".into(),
        d if (2..7).contains(&d) => format!("{d} 天前"),
        _ if t.year() == n.year() => format!("{}月{}日", t.month(), t.day()),
        _ => format!("{}/{}/{}", t.year(), t.month(), t.day()),
    }
}

/// 目录里两行截断的话。换行/多余空白压成一个空格。
pub fn one_line(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect()
}

/// entry id 的形状是 `serde_json::Value`（引擎有数字也有字符串的可能），统一成字符串。
pub fn entry_key(id: &serde_json::Value) -> String {
    match id {
        serde_json::Value::String(s) => s.clone(),
        _ => id.to_string(),
    }
}

/// 浮窗里给的一行摘要：这轮的第一句回答。
pub fn answer_preview(entries: &[Entry], round: &NavRound, groups: &[NavDay]) -> Option<String> {
    let end = groups
        .iter()
        .flat_map(|g| g.rounds.iter())
        .find(|r| r.index == round.index + 1)
        .map(|r| r.entry_index)
        .unwrap_or(entries.len());
    let text = entries[round.entry_index..end]
        .iter()
        .find(|e| e.kind == "pi.assistant")
        .and_then(|e| e.text.as_deref())
        .unwrap_or("");
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    if line.is_empty() {
        None
    } else {
        Some(one_line(strip_md(line)))
    }
}

/// 预览只要纯文字：粗体星号、行内反引号、列表前缀都去掉。
fn strip_md(s: &str) -> &str {
    let s = s.trim_start_matches(['#', '>', '-', '*', ' ']);
    let s = s.trim_end_matches('*');
    s
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;

    /// 主视图裁剪的下限：最后一条用户消息（最后一轮的起点）。
    #[test]
    fn 主视图下限_是最后一条用户消息() {
        let user = |id: i64| Entry {
            id: serde_json::json!(id),
            kind: "pi.user".into(),
            text: Some("问".into()),
            parent: None,
            extra: Default::default(),
        };
        let mut tool = user(3);
        tool.kind = "pi.tool-result".into();
        let entries = vec![user(1), tool.clone(), user(2), tool];
        assert_eq!(active_floor(&entries), Some(2));
        // 没有用户消息（continue 起头）→ 没有下限，KEEP 照旧。
        let mut t2 = user(1);
        t2.kind = "pi.tool-result".into();
        assert_eq!(active_floor(&[t2]), Some(0));
    }
    use serde_json::json;

    fn e(id: i64, kind: &str, text: &str) -> Entry {
        Entry {
            id: json!(id),
            kind: kind.into(),
            text: if text.is_empty() {
                None
            } else {
                Some(text.into())
            },
            parent: None,
            extra: HashMap::new(),
        }
    }

    /// Desk-A6（#85）判据 9：目录轮次能表达边界 —— reset 之后的第一问带
    /// `boundary = Reset` 标记（目录里画边界标记）；reset 条目本身不占一轮。
    /// compaction 的边界是同一字段的另一个值（#99），不是「不标」。
    #[test]
    fn reset_之后的第一问带边界标记() {
        let es = vec![
            e(1, "pi.user", "旧对话"),
            e(2, "pi.assistant", "旧回答"),
            e(3, "pi.reset", "handoff: 继续"),
            e(4, "pi.user", "新对话"),
            e(5, "pi.assistant", "新回答"),
        ];
        let days = build_nav(&es, &HashMap::new(), None, false, None);
        let mut all: Vec<_> = days.iter().flat_map(|g| g.rounds.iter()).collect();
        all.sort_by_key(|r| r.index);
        assert_eq!(all.len(), 2, "reset 不额外占一轮");
        assert_eq!(all[0].boundary, None, "旧上下文那轮不带标记");
        assert_eq!(
            all[1].boundary,
            Some(BoundaryKind::Reset),
            "reset 之后的第一问带边界标记"
        );
        assert_eq!(all[1].text, "新对话");
        assert_eq!(all[1].entry_index, 3, "跳转到新上下文那轮的用户消息（0 起）");
    }

    /// 无交接说明的 reset（正文空）同样切轮 —— 空正文不吞边界。
    #[test]
    fn 无交接说明的_reset_也切轮() {
        let es = vec![e(1, "pi.user", "旧"), e(2, "pi.reset", ""), e(3, "pi.user", "新")];
        let days = build_nav(&es, &HashMap::new(), None, false, None);
        let mut all: Vec<_> = days.iter().flat_map(|g| g.rounds.iter()).collect();
        all.sort_by_key(|r| r.index);
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].boundary, Some(BoundaryKind::Reset));
    }

    /// 三轮、两个工具、一个代码块、一条没时间 —— 切得对不对。
    #[test]
    fn 轮次按_user_切_标记按内容数() {
        let es = vec![
            e(1, "pi.user", "第一句"),
            e(2, "pi.assistant", "回答"),
            e(3, "pi.tool-result", "输出"),
            e(4, "pi.user", "第二句\n带换行"),
            e(5, "pi.assistant", "```rust\nfn a(){}\n```"),
            e(6, "pi.user", "第三句"),
        ];
        let times = HashMap::from([
            ("1".into(), 1_700_000_000_000),
            ("4".into(), 1_700_000_000_001),
        ]);
        let days = build_nav(&es, &times, Some(1_700_000_000_000), true, None);
        // 没时间的第三轮被排到最前（「更早」组），所以按轮次号找，不按下标。
        let mut all: Vec<_> = days.iter().flat_map(|g| g.rounds.iter()).collect();
        all.sort_by_key(|r| r.index);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].text, "第一句");
        assert_eq!(all[0].tools, 1);
        assert_eq!(all[1].text, "第二句 带换行");
        assert_eq!(all[1].codes, 1);
        assert_eq!(all[2].at, None);
    }

    /// 没给时间戳的归「更早」，且排最前 —— **不许算成今天**。
    #[test]
    fn 没时间就归更早_不编日期() {
        let now = Local::now().timestamp_millis();
        let es = vec![e(1, "pi.user", "老"), e(2, "pi.user", "新")];
        let times = HashMap::from([("2".into(), now)]);
        let days = build_nav(&es, &times, None, false, None);
        assert_eq!(days[0].label, "更早");
        assert_eq!(days[1].label, "今天");
        assert_eq!(day_label(None, now), "更早");
        assert_eq!(day_label(Some(now - 86_400_000), now), "昨天");
    }

    /// 没有未读就一个红点都不标；水位是引擎给的，客户端不数数。
    #[test]
    fn 没未读不标红点() {
        let es = vec![e(1, "pi.user", "问"), e(2, "pi.assistant", "答")];
        let times = HashMap::from([("1".into(), 1_700_000_000_000)]);
        let a = build_nav(&es, &times, Some(1), false, None);
        assert!(a.iter().all(|g| g.rounds.iter().all(|r| !r.after_read)));
        let b = build_nav(&es, &times, Some(1), true, None);
        assert!(b[0].rounds[0].after_read);
        let c = build_nav(&es, &times, None, true, None);
        assert!(!c[0].rounds[0].after_read, "没水位就别猜");
    }

    /// 主视图永远只留最近 KEEP 条。
    #[test]
    fn 主视图起点() {
        assert_eq!(main_from(3), 0);
        assert_eq!(main_from(12), 0);
        assert_eq!(main_from(96), 84);
    }

    #[test]
    fn 空正文的用户消息仍占一轮() {
        let es = vec![e(1, "pi.user", ""), e(2, "pi.assistant", "答")];
        let days = build_nav(&es, &HashMap::new(), None, false, None);
        assert_eq!(days[0].rounds[0].text, "（空消息）");
    }

    #[test]
    fn 浮窗摘要取回答首行() {
        let es = vec![
            e(1, "pi.user", "问"),
            e(2, "pi.assistant", "**结论**：能上。\n第二行"),
            e(3, "pi.user", "再问"),
        ];
        let days = build_nav(&es, &HashMap::new(), None, false, None);
        let mut all: Vec<_> = days.iter().flat_map(|g| g.rounds.iter()).collect();
        all.sort_by_key(|r| r.index);
        let p = answer_preview(&es, all[0], &days).unwrap();
        assert!(p.contains("结论"), "{p:?}");
    }

    fn tool(id: i64, call: &str) -> Entry {
        Entry {
            id: json!(id),
            kind: "pi.tool-result".into(),
            text: Some("输出".into()),
            parent: None,
            extra: HashMap::from([(
                "model".into(),
                json!([{ "role": "toolResult", "toolCallId": call, "toolName": "bash" }]),
            )]),
        }
    }

    /// 判据：同一 run 两个 assistant + 三个工具 + afterRun 的顺序在目录里是一轮，
    /// 两段回答都数、工具按 durable callId 去重。
    #[test]
    fn 一轮可以有多条_assistant_和多个工具() {
        let es = vec![
            e(1, "pi.user", "做两件事"),
            e(2, "pi.assistant", "第一段"),
            tool(3, "call-a"),
            e(4, "pi.tool-result", "老形状没有 callId"),
            e(5, "pi.assistant", "第二段"),
            tool(6, "call-b"),
            tool(7, "call-a"), // 同一 callId 的结果重放：不涨
        ];
        let days = build_nav(&es, &HashMap::new(), None, false, None);
        let all: Vec<_> = days.iter().flat_map(|g| g.rounds.iter()).collect();
        assert_eq!(all.len(), 1, "afterRun / 多段回答都属于同一轮");
        assert_eq!(all[0].assistants, 2);
        assert_eq!(all[0].tools, 3, "call-a / call-b / 无 callId 的老形状");
        assert_eq!(all[0].text, "做两件事");
    }

    /// `continue`（没有用户 entry）起的 run 也要在目录里有一行：
    /// 不能因为找不到 `pi.user` 就把整轮历史吞掉。
    #[test]
    fn 没有用户消息的续跑也占一轮() {
        let es = vec![
            e(1, "pi.assistant", "后台续写的回答"),
            tool(2, "call-a"),
            e(3, "pi.user", "下一问"),
        ];
        let days = build_nav(&es, &HashMap::new(), None, false, None);
        let mut all: Vec<_> = days.iter().flat_map(|g| g.rounds.iter()).collect();
        all.sort_by_key(|r| r.index);
        assert_eq!(all.len(), 2);
        assert!(all[0].synthetic);
        assert_eq!(all[0].text, "（续跑）");
        assert_eq!(all[0].entry_index, 0);
        assert_eq!(all[0].assistants, 1);
        assert_eq!(all[0].tools, 1);
        assert!(!all[1].synthetic);
    }

    /// `write`（落一条 `pi.system`、不产生回答）挂在当前轮里，不自己占一轮。
    #[test]
    fn write_落地不冒充用户或回答() {
        let es = vec![
            e(1, "pi.user", "问"),
            e(2, "pi.assistant", "答"),
            e(3, "pi.system", "系统提示已更新"),
            e(4, "pi.user", "再问"),
        ];
        let days = build_nav(&es, &HashMap::new(), None, false, None);
        let mut all: Vec<_> = days.iter().flat_map(|g| g.rounds.iter()).collect();
        all.sort_by_key(|r| r.index);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].writes, 1);
        assert_eq!(all[0].assistants, 1);
        assert_eq!(all[1].writes, 0);
    }

    /// compaction 是上下文边界：摘要 entry 不占一轮，下一条用户消息带
    /// `boundary=Compaction`（与 reset 区分）。
    #[test]
    fn compaction_是边界_但不是_reset() {
        let es = vec![
            e(1, "pi.user", "旧上下文"),
            e(2, "pi.assistant", "旧回答"),
            e(3, "pi.compaction", "<summary>旧上下文摘要</summary>"),
            e(4, "pi.user", "压缩后第一问"),
        ];
        let days = build_nav(&es, &HashMap::new(), None, false, None);
        let mut all: Vec<_> = days.iter().flat_map(|g| g.rounds.iter()).collect();
        all.sort_by_key(|r| r.index);
        assert_eq!(all.len(), 2, "摘要 entry 不额外占一轮");
        assert_eq!(all[1].boundary, Some(BoundaryKind::Compaction));
        assert_eq!(all[1].entry_index, 3);
    }

    /// 内部文档 / 任务 record 冒进 entries：不切轮、不计数、不占一轮。
    #[test]
    fn 内部_record_不进目录() {
        let es = vec![
            e(1, "pi.user", "问"),
            e(2, "pi.live", "{\"checkpoint\":{\"phase\":\"tools\"}}"),
            e(3, "pi.memo", "secret"),
            e(4, "pi.assistant", "答"),
        ];
        let days = build_nav(&es, &HashMap::new(), None, false, None);
        let all: Vec<_> = days.iter().flat_map(|g| g.rounds.iter()).collect();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].assistants, 1);
        assert_eq!(all[0].text, "问");
    }

    /// 一条不在当前上下文里的目标（引擎投影形状：`contextExcluded` + 谁排除的）。
    fn gray(mut entry: Entry, by: i64) -> Entry {
        entry
            .extra
            .insert("contextExcluded".into(), serde_json::Value::Bool(true));
        entry
            .extra
            .insert("contextExcludedBy".into(), json!(by));
        entry
    }

    fn rounds_of(days: &[NavDay]) -> Vec<&NavRound> {
        let mut all: Vec<_> = days.iter().flat_map(|g| g.rounds.iter()).collect();
        all.sort_by_key(|r| r.index);
        all
    }

    /// Desk-A6R2（#94）判据 3：连续被排除的条目按 entry 顺序合并成**一个灰段** ——
    /// 三个整轮都灰，共享同一个 `gray_segment`，目录画一条带而不是三块。
    #[test]
    fn 连续排除段合并成一个灰段() {
        let es = vec![
            gray(e(1, "pi.user", "一"), 50),
            gray(e(2, "pi.assistant", "答一"), 50),
            gray(e(3, "pi.user", "二"), 50),
            gray(e(4, "pi.assistant", "答二"), 50),
            gray(e(5, "pi.user", "三"), 50),
            gray(e(6, "pi.assistant", "答三"), 50),
        ];
        let days = build_nav(&es, &HashMap::new(), None, false, None);
        let all = rounds_of(&days);
        assert_eq!(all.len(), 3);
        for round in &all {
            assert_eq!(round.gray, Some(GrayCause::Excluded), "整轮都排除 = 灰轮");
            assert_eq!(round.gray_segment, Some(0), "连续灰轮共用一个段号");
        }
        assert_eq!(all[0].excluded, 2, "这一轮有 2 条被排除的正文条目");
    }

    /// 判据 3：reset 灰段沿用 `context.startEntryId` —— 起点之前的轮整轮灰；
    /// 起点那条及其之后不灰（排除集合与起点是两件事）。
    #[test]
    fn 起点之前的轮是_reset_灰因() {
        let es = vec![
            e(1, "pi.user", "旧一"),
            e(2, "pi.assistant", "旧答一"),
            e(3, "pi.user", "旧二"),
            e(4, "pi.assistant", "旧答二"),
            e(5, "pi.user", "新上下文第一问"),
            e(6, "pi.assistant", "新答"),
        ];
        let days = build_nav(&es, &HashMap::new(), None, false, Some(5));
        let all = rounds_of(&days);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].gray, Some(GrayCause::Reset));
        assert_eq!(all[1].gray, Some(GrayCause::Reset));
        assert_eq!(all[0].gray_segment, all[1].gray_segment, "同一段旧上下文合并");
        assert_eq!(all[2].gray, None, "起点那轮在新上下文里");
        assert_eq!(all[2].excluded, 0);
    }

    /// 判据 3：两种灰因**不许合并** —— 相邻的「起点之前」与「条目级排除」
    /// 是两个段，`gray` 也不同。
    #[test]
    fn reset_灰段与挑选灰段分开标记() {
        let es = vec![
            e(1, "pi.user", "旧一"),
            e(2, "pi.assistant", "旧答一"),
            gray(e(3, "pi.user", "二"), 50),
            gray(e(4, "pi.assistant", "答二"), 50),
        ];
        let days = build_nav(&es, &HashMap::new(), None, false, Some(3));
        let all = rounds_of(&days);
        assert_eq!(all[0].gray, Some(GrayCause::Reset));
        assert_eq!(all[1].gray, Some(GrayCause::Excluded));
        assert_ne!(
            all[0].gray_segment, all[1].gray_segment,
            "成因不同就是两个灰段，不许并成一条"
        );
    }

    /// 部分排除的轮**不算整轮灰**（不能把整轮都画灰），但排除条数要报出来 ——
    /// #95 画「N 条已排除」用它，不靠 UI 再数一遍。
    #[test]
    fn 部分排除只报条数不整轮灰() {
        let es = vec![
            e(1, "pi.user", "问"),
            gray(e(2, "pi.assistant", "答"), 50),
            e(3, "pi.user", "再问"),
            e(4, "pi.assistant", "再答"),
        ];
        let days = build_nav(&es, &HashMap::new(), None, false, None);
        let all = rounds_of(&days);
        assert_eq!(all[0].gray, None, "还有一条在上下文里");
        assert_eq!(all[0].excluded, 1);
        assert_eq!(all[0].gray_segment, None);
        assert_eq!(all[1].excluded, 0);
    }

    /// 判据：restore 之后灰段消失（重建目录 = 读当前投影，没有第二份排除表）。
    #[test]
    fn restore_后灰段消失() {
        let mut es = vec![
            gray(e(1, "pi.user", "问"), 50),
            gray(e(2, "pi.assistant", "答"), 50),
        ];
        let before = build_nav(&es, &HashMap::new(), None, false, None);
        assert_eq!(rounds_of(&before)[0].gray, Some(GrayCause::Excluded));
        for entry in &mut es {
            entry
                .extra
                .insert("contextExcluded".into(), serde_json::Value::Bool(false));
            entry
                .extra
                .insert("contextExcludedBy".into(), serde_json::Value::Null);
        }
        let after = build_nav(&es, &HashMap::new(), None, false, None);
        assert_eq!(rounds_of(&after)[0].gray, None);
        assert_eq!(rounds_of(&after)[0].excluded, 0);
    }

    /// `pi.context-edit` 是审计记录：不占轮、不切轮、不进计数。
    #[test]
    fn 上下文编辑不占一轮() {
        let audit = Entry {
            id: json!(3),
            kind: "pi.context-edit".into(),
            text: Some(String::new()),
            parent: None,
            extra: HashMap::from([(
                "edits".into(),
                json!([{ "action": "omit", "target": 2 }]),
            )]),
        };
        let es = vec![e(1, "pi.user", "问"), e(2, "pi.assistant", "答"), audit, e(4, "pi.user", "再问")];
        let days = build_nav(&es, &HashMap::new(), None, false, None);
        let all = rounds_of(&days);
        assert_eq!(all.len(), 2, "审计记录不额外占一轮");
        assert_eq!(all[0].text, "问");
        assert_eq!(all[0].assistants, 1);
    }

    /// 判据 5：KEEP=12 的裁剪不许藏掉当前活跃 run 的起点；
    /// 目录跳转用的 entry_index 仍是真实下标。
    #[test]
    fn 活跃轮次把主视图下限往前推() {
        let mut es = vec![e(1, "pi.user", "活跃轮起点")];
        for id in 2..=30 {
            es.push(e(id, "pi.assistant", "中间输出"));
        }
        let floor = active_floor(&es).unwrap();
        assert_eq!(floor, 0);
        assert_eq!(main_from_floor(es.len(), Some(floor)), 0);
        assert_eq!(main_from_floor(es.len(), None), main_from(es.len()));
        // continue 起的一轮没有用户消息：下限落到上下文边界那条。
        let mut after: Vec<Entry> = (2..=21)
            .map(|id| e(id, "pi.assistant", "中间输出"))
            .collect();
        let boundary_at = after.len();
        after.push(e(100, "pi.compaction", "<summary>摘要</summary>"));
        after.push(e(101, "pi.assistant", "压缩后续写"));
        let floor = active_floor(&after).unwrap();
        assert_eq!(floor, boundary_at);
        assert_eq!(main_from_floor(40, Some(floor)), 20);
        assert!(main_from_floor(40, Some(floor)) < main_from(40));
    }

    /// 判据 3（#99）：`continue` 起的一轮（「（续跑）」）没有用户消息可跳 ——
    /// 起点必须落在**一条可见的公开 entry**（压缩后的第一段回答）上。
    /// 空正文的用户消息轮次起点不可见，跳转由 `nearest_visible` 往后找回答；
    /// 这里钉「续跑这轮本来就有东西可跳」，不是每轮都靠兜底。
    #[test]
    fn 续跑轮次的起点是可跳转的可见_entry() {
        let es = vec![
            e(1, "pi.compaction", ""),
            e(2, "pi.assistant", "压缩后续写"),
            e(3, "pi.assistant", "afterRun 又一段"),
        ];
        let days = build_nav(&es, &HashMap::new(), None, false, None);
        let all: Vec<_> = days.iter().flat_map(|g| g.rounds.iter()).collect();
        assert_eq!(all.len(), 1, "续跑不按 assistant 再切轮");
        assert!(all[0].synthetic);
        assert_eq!(all[0].text, "（续跑）");
        assert_eq!(all[0].entry_index, 1, "起点是压缩后的第一条公开 entry");
        assert_eq!(all[0].assistants, 2);
        assert!(
            crate::history::chat_visible(&es[all[0].entry_index]),
            "目录点的那个 entry 在聊天里画得出来"
        );
    }

    /// 2026-12-07 真机形状：一整轮正文全被排除，但这一轮里还挂着一条
    /// `pi.system`（`write` 落地 record）—— **它不该把整轮挡在灰外面**。
    #[test]
    fn 写入_record_不挡整轮灰() {
        let es = vec![
            gray(e(1, "pi.user", "问"), 50),
            gray(e(2, "pi.assistant", "答"), 50),
            e(3, "pi.system", "write 落地"),
        ];
        let days = build_nav(&es, &HashMap::new(), None, false, None);
        let all = rounds_of(&days);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].gray, Some(GrayCause::Excluded), "正文全排除 = 灰轮");
        assert_eq!(all[0].gray_segment, Some(0), "于是它进灰带");
        assert_eq!(all[0].excluded, 2, "排除条数只数正文");
        assert_eq!(all[0].writes, 1, "write 照旧数进「写 N」");
    }
}
