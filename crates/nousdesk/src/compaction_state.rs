//! Desk-A7（#86）：压缩（Compaction）的观察状态 —— **Desk 只观察，不发起、不结算**。
//!
//! 引擎（spec §8.7，D2 #151）拥有的语义，Desk 一概不造：
//! - 摘要、token 计数、`reserveTokens` / `keepRecentTokens` / `backgroundTokens`
//!   的校验与阈值判断 —— 全在引擎（票面：Desk 不自行计算当前上下文是否该压）；
//! - stale 结算（切点早于活动范围起点 → 切得最远者生效）—— 引擎判定，Desk
//!   只保证**不以较旧的数据覆盖较新的切点**（快照整份替换，见下）；
//! - 溢出 → 压缩 → 自动重试一次 —— 引擎负责，Desk 不把这串套进普通消息重试。
//!
//! Desk 只做三件事：
//! 1. **观察**：快照 `live.compactions`（进行中的三触发器）+ `compactionFailure`
//!    （保留到成功摘要产生）+ `context`（当前边界）；
//! 2. **呈现**：进行中 / 失败 / 四类收尾（成功 = 摘要 entry 落地且边界前移；
//!    失败 = failure 记录；取消与 stale = 运行离场且无摘要 —— Desk 不猜是哪一种，
//!    引擎判定，界面只呈现「没了」）；
//! 3. **手动入口**：能力门（`capability.rs` 的 `compaction_manual_enabled`），
//!    端点归插件（今天引擎 `manual: false` → 灰）。
//!
//! **快照是替换基线**：每次 snapshot 整份换掉进行中的运行与失败记录。迟到 /
//! 重放的旧帧不可能把已清掉的失败翻回来（判据：多在飞时旧结果不覆盖新切点）。

use nous_engine::sse::{Compaction, CompactionFailure, ContextBoundary};

/// 谁起的这次压缩（引擎字面量 `manual` / `threshold` / `overflow`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trigger {
    /// 用户 / 宿主显式要求（手动）。
    Manual,
    /// 过了上下文阈值。
    Threshold,
    /// 上下文溢出触发的压缩（引擎随后自动重试一次）。
    Overflow,
    /// 引擎说了个我们不认识的理由：原样留着，不猜成上面三样。
    Other(String),
}

impl Trigger {
    pub fn parse(text: &str) -> Self {
        match text {
            "manual" => Self::Manual,
            "threshold" => Self::Threshold,
            "overflow" => Self::Overflow,
            other => Self::Other(other.to_string()),
        }
    }

    /// 人话（卡 / 浮层 / 状态行共用）。
    pub fn label(&self) -> &'static str {
        match self {
            Self::Manual => "手动",
            Self::Threshold => "阈值",
            Self::Overflow => "溢出",
            Self::Other(_) => "压缩",
        }
    }

    /// 原样回引擎字面量（日志 / 诊断）。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "日志 / 诊断（demo/desk-a7-compaction 定案后消费）")
    )]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Manual => "manual",
            Self::Threshold => "threshold",
            Self::Overflow => "overflow",
            Self::Other(other) => other.as_str(),
        }
    }
}

/// 一次正在跑的压缩（`live.compactions[]` 一项）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionRun {
    pub task_id: Option<i64>,
    pub trigger: Trigger,
    pub attempt: Option<i64>,
    /// 有没有一次生成在等它（阻塞阈值压缩：失败 = 生成失败，**不发请求**）。
    pub blocking: bool,
    /// 下一次摘要尝试前的退避（`{ at, error }`）。
    pub retry: Option<CompactionRetry>,
}

/// `live.compactions[].retry`：下一次摘要尝试前的退避。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionRetry {
    /// 下次尝试时刻（epoch ms）。
    pub at: Option<i64>,
    pub error: Option<String>,
}

/// 上一次压缩失败（`compactionFailure`）——**保留到有一次成功摘要**。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionFailureView {
    pub task_id: Option<i64>,
    pub trigger: Trigger,
    /// 引擎给的错误原文（阻塞失败时生成以 `unanswered` + `model_error` +
    /// `Compaction failed: <error>` 结算 —— 那条提交上已经带着，这里不重写）。
    pub error: Option<String>,
}

/// 一条**落地过**的压缩（`pi.compaction` entry 的观察记录）。
///
/// 引擎没有「压缩历史」查询端点，但摘要 entry 自己带着 `data.reason`、`model[].timestamp`
/// 与 `head` —— 这三样就是一条历史。Desk 只把**真的落地过**的 entry 记下来（不造演示数据），
/// 快照窗口滑走之后仍留在内存里（重启就没了，真相在盘上）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionRecord {
    /// 摘要 entry id。
    pub entry_id: i64,
    /// `data.reason`（`manual` / `threshold` / `overflow`）。
    pub trigger: Trigger,
    /// 摘要 entry 的 `model[0].timestamp`（epoch ms），引擎没给就是 `None`。
    pub at: Option<i64>,
    /// `head`：第一条原样保留的 entry。
    pub first_kept: Option<i64>,
}

/// 内存里留几条历史（够看清「最近压过几次」，不是账本）。
pub const HISTORY_KEEP: usize = 8;

/// 压缩观察的**当前视图**：进行中 + 失败 + 边界。UI 只读这一份。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompactionView {
    /// 进行中的压缩（快照顺序）。
    pub runs: Vec<CompactionRun>,
    /// 最近一次失败；摘要落地后清掉。
    pub failure: Option<CompactionFailureView>,
    /// 见过的最新摘要 entry id（`pi.compaction`）。失败清除与「摘要只出现
    /// 一次」的判据都从它读。
    pub last_summary_entry: Option<i64>,
    /// 当前上下文起点与 reset / compaction 边界（引擎已排好，Desk 不重排）。
    pub boundary: Option<ContextBoundary>,
    /// 当前活动上下文的占用与**生效**阈值（`live.contextUsage`，Nous#186）。
    /// 缺席 = 窗口未知 / 这一轮还没起过 —— 卡上就不画进度条，不拿 0 冒充。
    pub usage: Option<nous_engine::ContextUsage>,
    /// 落地过的压缩（新的在前，最多 [`HISTORY_KEEP`] 条）。只从**真 entry** 记，不造数据。
    pub history: Vec<CompactionRecord>,
}

impl CompactionView {
    /// 有没有压缩在进行中。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "状态条渲染（demo/desk-a7-compaction 定案后消费）")
    )]
    pub fn is_running(&self) -> bool {
        !self.runs.is_empty()
    }

    /// 这次压缩归哪次生成所有（阻塞阈值压缩：UI 对它失败的反应是**那条提交**
    /// 的 unanswered，而不是一条新的红条 —— 失败原文已在提交上）。
    /// 卡的 tone 也认它：阻塞比不阻塞更该被看见。
    pub fn blocking_run(&self) -> Option<&CompactionRun> {
        self.runs.iter().find(|run| run.blocking)
    }

    /// 阻塞压缩失败时那句人话（`Compaction failed: …` 的 Desk 侧呈现）。
    /// 原文照抄引擎，Desk 不加自己的话。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "提交原文呈现（demo/desk-a7-compaction 定案后消费）")
    )]
    pub fn blocking_failure_text(&self) -> Option<String> {
        let failure = self.failure.as_ref()?;
        let run = self.blocking_run()?;
        if run.trigger != failure.trigger {
            return None;
        }
        Some(format!(
            "{}压缩失败：{}",
            run.trigger.label(),
            failure.error.clone().unwrap_or_default()
        ))
    }
}

/// 一次快照归账。**整份替换**：进行中的运行、失败、边界全换成快照说的；
/// 只有 `last_summary_entry` 是**只增不减**的（见过摘要就是见过 —— 重放的
/// 旧帧不可能让「已清掉的失败」复活）。
#[derive(Debug, Clone, Default)]
pub struct CompactionState {
    view: CompactionView,
}

impl CompactionState {
    pub fn new() -> Self {
        Self::default()
    }

    /// 快照归账（`live.compactions` / `compactionFailure` / `context` /
    /// 快照 entries 窗口里的 `pi.compaction`）。
    pub fn apply_snapshot(
        &mut self,
        live_compactions: &[Compaction],
        failure: Option<&CompactionFailure>,
        boundary: Option<&ContextBoundary>,
        usage: Option<&nous_engine::ContextUsage>,
        snapshot_entries: &[nous_engine::sse::SnapshotEntry],
    ) {
        // 快照 entries 窗口里的摘要 entry id（新的在前，取最大的）。
        let newest_summary = snapshot_entries
            .iter()
            .filter(|entry| entry.kind == "pi.compaction")
            .filter_map(|entry| entry.id.as_i64())
            .max();

        // 见过更新的摘要 → 失败清掉（引擎契约：保留到成功摘要产生）。
        // 已经见过摘要之后又来的 failure = 重放的旧帧，不许复活。
        // newest 为 None（这一帧没带 entries 窗口）不算「见过新摘要」。
        let seen_new_summary = match newest_summary {
            Some(id) => self.view.last_summary_entry.map_or(true, |old| id > old),
            None => false,
        };
        if seen_new_summary {
            self.view.last_summary_entry = newest_summary;
            self.view.failure = None;
        }

        self.view.runs = live_compactions
            .iter()
            .map(|compaction| CompactionRun {
                task_id: compaction.task_id,
                trigger: Trigger::parse(compaction.trigger.as_deref().unwrap_or_default()),
                attempt: compaction.attempt,
                blocking: compaction.blocking.unwrap_or(false),
                retry: compaction.retry.as_ref().map(|retry| CompactionRetry {
                    at: retry.at,
                    error: retry.error.clone(),
                }),
            })
            .collect();

        // 失败只在「还没见过摘要」时收（见过 = 引擎已清，重放帧不算数）。
        if self.view.last_summary_entry.is_none() {
            self.view.failure = failure.map(|failure| CompactionFailureView {
                task_id: failure.task_id,
                trigger: Trigger::parse(failure.trigger.as_deref().unwrap_or_default()),
                error: failure.error.clone(),
            });
        }

        // 历史：快照 entries 窗口里的每条 `pi.compaction` 都记一条（按 entry id 去重，
        // 新的在前，最多 HISTORY_KEEP 条）。窗口滑走之后已记下的仍留着。
        for entry in snapshot_entries
            .iter()
            .filter(|entry| entry.kind == "pi.compaction")
        {
            let Some(entry_id) = entry.id.as_i64() else {
                continue;
            };
            if self
                .view
                .history
                .iter()
                .any(|seen| seen.entry_id == entry_id)
            {
                continue;
            }
            let reason = entry
                .extra
                .get("data")
                .and_then(|data| data.get("reason"))
                .and_then(|reason| reason.as_str())
                .unwrap_or_default();
            let head = entry
                .extra
                .get("head")
                .and_then(|head| head.as_i64().or_else(|| head.as_str()?.parse().ok()));
            self.view.history.push(CompactionRecord {
                entry_id,
                trigger: Trigger::parse(reason),
                at: entry.timestamp(),
                first_kept: head,
            });
        }
        self.view.history.sort_by(|a, b| b.entry_id.cmp(&a.entry_id));
        self.view.history.truncate(HISTORY_KEEP);

        self.view.boundary = boundary.cloned();
        // 占用跟着快照整份换：压完引擎会把它刷小（同一次提交），Desk 不做插值、不做预测。
        self.view.usage = usage.cloned();
    }

    /// 历史加载（`GET /v1/entries` 分页到更老的页）里出现摘要 entry：
    /// 更新见过的最新摘要。清失败用（快照窗口没覆盖到时补这一刀）。
    pub fn observe_summary_entry(&mut self, entry_id: i64) {
        if self.view.last_summary_entry.map_or(true, |old| entry_id > old) {
            self.view.last_summary_entry = Some(entry_id);
            self.view.failure = None;
        }
    }

    /// 当前视图（整份克隆）。
    pub fn view(&self) -> &CompactionView {
        &self.view
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use nous_engine::sse::SnapshotEntry;

    fn entry(id: i64, kind: &str) -> SnapshotEntry {
        SnapshotEntry {
            id: serde_json::json!(id),
            kind: kind.into(),
            model: Vec::new(),
            extra: HashMap::new(),
        }
    }

    /// 一条真形状的 `pi.compaction` entry：`data.reason` + `head` + `model[0].timestamp`。
    fn summary_entry(id: i64, reason: &str, head: i64, at: i64) -> SnapshotEntry {
        let mut extra = HashMap::new();
        extra.insert("data".to_string(), serde_json::json!({ "reason": reason }));
        extra.insert("head".to_string(), serde_json::json!(head));
        SnapshotEntry {
            id: serde_json::json!(id),
            kind: "pi.compaction".into(),
            model: vec![serde_json::json!({ "role": "user", "timestamp": at })],
            extra,
        }
    }

    #[test]
    fn 压缩历史从真_entry_归账_快照滑走也留着() {
        let mut state = CompactionState::new();
        state.apply_snapshot(
            &[],
            None,
            None,
            None,
            &[summary_entry(20, "threshold", 10, 1_700_000_000_000), summary_entry(12, "manual", 5, 1_699_000_000_000)],
        );
        let history = state.view().history.clone();
        assert_eq!(history.len(), 2, "两条真 entry = 两条历史");
        assert_eq!(history[0].entry_id, 20, "新的在前");
        assert_eq!(history[0].trigger, Trigger::Threshold);
        assert_eq!(history[0].first_kept, Some(10));
        assert_eq!(history[0].at, Some(1_700_000_000_000));
        assert_eq!(history[1].trigger, Trigger::Manual);

        // 同一份快照重放：不重复记。
        state.apply_snapshot(
            &[],
            None,
            None,
            None,
            &[summary_entry(20, "threshold", 10, 1_700_000_000_000)],
        );
        assert_eq!(state.view().history.len(), 2, "按 entry id 去重");

        // 快照窗口滑走（entries 为空）：已记下的仍留着。
        state.apply_snapshot(&[], None, None, None, &[]);
        assert_eq!(state.view().history.len(), 2, "历史不跟着快照窗口缩");
    }

    fn compaction(
        task_id: i64,
        trigger: &str,
        attempt: Option<i64>,
    ) -> Compaction {
        Compaction {
            task_id: Some(task_id),
            trigger: Some(trigger.into()),
            attempt,
            ..Default::default()
        }
    }

    #[test]
    fn 三触发器各认各的() {
        assert_eq!(Trigger::parse("manual"), Trigger::Manual);
        assert_eq!(Trigger::parse("threshold"), Trigger::Threshold);
        assert_eq!(Trigger::parse("overflow"), Trigger::Overflow);
        // 不认识的原样留着，不猜。
        assert_eq!(Trigger::parse("mystery"), Trigger::Other("mystery".into()));
        assert_eq!(Trigger::Manual.label(), "手动");
        assert_eq!(Trigger::Overflow.as_str(), "overflow");
    }

    #[test]
    fn 进行中的压缩带触发器与退避() {
        let mut state = CompactionState::new();
        let compactions = vec![compaction(80, "threshold", Some(1))];
        state.apply_snapshot(&compactions, None, None, None, &[]);
        let view = state.view();
        assert!(view.is_running());
        assert_eq!(view.runs.len(), 1);
        assert_eq!(view.runs[0].trigger, Trigger::Threshold);
        assert_eq!(view.runs[0].attempt, Some(1));
        assert!(!view.runs[0].blocking, "没给就不编");
    }

    #[test]
    fn 阻塞压缩与退避原样呈现() {
        let compactions = vec![Compaction {
            task_id: Some(90),
            trigger: Some("overflow".into()),
            attempt: Some(2),
            blocking: Some(true),
            retry: Some(nous_engine::sse::CompactionRetry {
                at: Some(1700000010000),
                error: Some("context too long".into()),
            }),
            ..Default::default()
        }];
        let mut state = CompactionState::new();
        state.apply_snapshot(&compactions, None, None, None, &[]);
        let run = state.view().blocking_run().expect("阻塞压缩");
        assert!(run.blocking);
        assert_eq!(run.retry.as_ref().unwrap().at, Some(1700000010000));
    }

    #[test]
    fn 失败保留到摘要落地() {
        let failure = CompactionFailure {
            task_id: Some(81),
            trigger: Some("overflow".into()),
            error: Some("context too long".into()),
            ..Default::default()
        };
        let mut state = CompactionState::new();
        // 没有摘要 entry：失败在。
        state.apply_snapshot(&[], Some(&failure), None, None, &[]);
        assert!(state.view().failure.is_some(), "失败保留");

        // 摘要 entry 落地（快照窗口里有 pi.compaction）：失败清掉。
        state.apply_snapshot(&[], Some(&failure), None, None, &[entry(20, "pi.compaction")]);
        assert!(state.view().failure.is_none(), "摘要产生 → 失败清掉");
        assert_eq!(state.view().last_summary_entry, Some(20));
    }

    #[test]
    fn 旧帧不能把已清的失败复活() {
        let failure = CompactionFailure {
            task_id: Some(81),
            trigger: Some("overflow".into()),
            error: Some("context too long".into()),
            ..Default::default()
        };
        let mut state = CompactionState::new();
        // 摘要落地。
        state.apply_snapshot(&[], Some(&failure), None, None, &[entry(20, "pi.compaction")]);
        assert!(state.view().failure.is_none());

        // 重放 / 迟到的旧快照还带着 failure：不许翻回来（判据：旧结果
        // 不覆盖新切点）。
        state.apply_snapshot(&[], Some(&failure), None, None, &[]);
        assert!(
            state.view().failure.is_none(),
            "见过摘要之后，failure 只能缺席"
        );
    }

    #[test]
    fn 历史加载补一刀清失败() {
        let failure = CompactionFailure {
            task_id: Some(81),
            trigger: Some("overflow".into()),
            error: Some("context too long".into()),
            ..Default::default()
        };
        let mut state = CompactionState::new();
        state.apply_snapshot(&[], Some(&failure), None, None, &[]);
        assert!(state.view().failure.is_some());

        // 摘要在快照窗口之外（更老的页）：历史加载递进来。
        state.observe_summary_entry(20);
        assert!(state.view().failure.is_none());
        // 更早的摘要不倒退。
        state.observe_summary_entry(10);
        assert_eq!(state.view().last_summary_entry, Some(20));
    }

    #[test]
    fn 多在飞时各认各的切点() {
        // 两个压缩在飞（阈值 + 溢出重试）：两条都在，状态条并列显示。
        let compactions = vec![
            compaction(80, "threshold", Some(1)),
            compaction(81, "overflow", Some(2)),
        ];
        let mut state = CompactionState::new();
        state.apply_snapshot(&compactions, None, None, None, &[]);
        assert_eq!(state.view().runs.len(), 2);
        assert_eq!(state.view().runs[0].trigger, Trigger::Threshold);
        assert_eq!(state.view().runs[1].trigger, Trigger::Overflow);

        // 其中一个收场（快照整份替换）：只剩另一个。
        state.apply_snapshot(&[compaction(81, "overflow", Some(2))], None, None, None, &[]);
        assert_eq!(state.view().runs.len(), 1);
        assert_eq!(state.view().runs[0].task_id, Some(81));
    }

    #[test]
    fn 重启重连后状态仍在() {
        // Desk 重启 / SSE 重连：快照整份恢复进行中 + 失败 + 边界。
        let failure = CompactionFailure {
            task_id: Some(81),
            trigger: Some("overflow".into()),
            error: Some("context too long".into()),
            ..Default::default()
        };
        let mut state = CompactionState::new();
        state.apply_snapshot(
            &[compaction(80, "threshold", Some(1))],
            Some(&failure),
            Some(&ContextBoundary::default()),
            None,
            &[],
        );
        // 模拟重连：新 Live / 新 CompactionState 从这份快照重建。
        let mut rebuilt = CompactionState::new();
        rebuilt.apply_snapshot(
            &[compaction(80, "threshold", Some(1))],
            Some(&failure),
            Some(&ContextBoundary::default()),
            None,
            &[],
        );
        assert!(rebuilt.view().is_running());
        assert!(rebuilt.view().failure.is_some());
        assert_eq!(rebuilt.view().runs[0].task_id, Some(80));
    }

    #[test]
    fn 阻塞失败的人话照抄引擎() {
        let compactions = vec![Compaction {
            task_id: Some(90),
            trigger: Some("threshold".into()),
            attempt: Some(1),
            blocking: Some(true),
            ..Default::default()
        }];
        let failure = CompactionFailure {
            task_id: Some(90),
            trigger: Some("threshold".into()),
            error: Some("context too long".into()),
            ..Default::default()
        };
        let mut state = CompactionState::new();
        state.apply_snapshot(&compactions, Some(&failure), None, None, &[]);
        assert_eq!(
            state.view().blocking_failure_text().as_deref(),
            Some("阈值压缩失败：context too long")
        );

        // trigger 对不上（失败是溢出的、阻塞是阈值的）→ 不冒充。
        let failure = CompactionFailure {
            task_id: Some(91),
            trigger: Some("overflow".into()),
            error: Some("nope".into()),
            ..Default::default()
        };
        let mut state = CompactionState::new();
        state.apply_snapshot(&compactions, Some(&failure), None, None, &[]);
        assert!(state.view().blocking_failure_text().is_none());
    }

    #[test]
    fn 没配过就是没有() {
        let mut state = CompactionState::new();
        state.apply_snapshot(&[], None, None, None, &[]);
        let view = state.view();
        assert!(!view.is_running());
        assert!(view.failure.is_none());
        assert!(view.last_summary_entry.is_none());
        assert!(view.boundary.is_none());
    }
}
