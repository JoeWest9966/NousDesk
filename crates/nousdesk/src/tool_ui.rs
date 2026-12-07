//! Desk-A2（#81）：工具时间线的**呈现口径**（demo `desk-a2-tools` 方案 12 落地）。
//!
//! 方案 12 = 折叠时一张 05 式聚合卡（状态分段条 + 调用 chip + park 提示），展开时
//! 11 式左侧时间轴的完整工具树（竖排状态钢印 / 实参 / 诊断 / 子调用子刻度）。
//!
//! 这个模块**只有纯函数**：状态 → 类别与标签、耗时文案、park 事实的说法、父子分组。
//! 一棵元素树在 `app.rs`（`tools_round` / `tools_timeline` / `tool_plate`），它只消费
//! 这里的结果 —— 口径要能被单测钉住，画法不需要。
//!
//! 三条不编：
//! 1. **状态只认引擎字面量**（`live.rs` 的约定），认不出的状态原样显示、不判成功。
//! 2. **耗时只认两份证据**：嵌套的 `summary.durationMs`、顶层结果 entry 的
//!    `durationMs`（`history::tool_fact`）；两个都没有就是「—」，不按墙钟猜。
//! 3. **时刻只格式化不改状态**：park 的 `until` 用本地时钟显示，过了也不改相位。

use crate::live::ToolRun;

/// 一个调用在界面上的类别（决定方点 / 钢印 / 分段条的颜色）。
///
/// 和 demo 的 `ST[].cls` 一一对应：`run` / `park` / `done` / `bad`；`Other` 是
/// 「引擎给了我们不认识的状态」—— 中性灰，**不并进任何一种结局**。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Run,
    Park,
    Done,
    Bad,
    Other,
}

/// 一次调用的显示状态。九态 + 未知兜底（对应 demo `ST` 那九条）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolState {
    Running,
    Sleeping,
    Waiting,
    Approval,
    Done,
    Blocked,
    Interrupted,
    Aborted,
    InvalidPark,
    /// 引擎给的新状态：原样显示（大写钢印），不判成功也不判失败。
    Other(String),
}

impl ToolState {
    /// 引擎的状态字面量 → 显示状态。
    ///
    /// 顺序有讲究：**先认字面量，再看失败证据**。`interrupted` / `aborted` 的输出
    /// 本来就带 `[error]` 前缀，先看 `is_error()` 会把它们并成「被拦」，三种失败
    /// 就分不出来了（票面要求每种失败有自己的原因）。
    pub fn of(run: &ToolRun) -> Self {
        match run.status.as_str() {
            "sleeping" => Self::Sleeping,
            "waiting" => Self::Waiting,
            "approval" => Self::Approval,
            // 终态槽也带 `entry` + 结果正文：`[error]` 前缀 / `isError` 是失败的证据。
            "done" => {
                if run.is_error() {
                    Self::Blocked
                } else {
                    Self::Done
                }
            }
            "blocked" => Self::Blocked,
            "interrupted" => Self::Interrupted,
            "aborted" => Self::Aborted,
            "invalid_park" => Self::InvalidPark,
            // `running` 的卡收到失败诊断时没有终态槽，`live.rs` 会把它记成 error。
            "pending" | "running" | "error" | "" => {
                if run.is_error() {
                    Self::Blocked
                } else {
                    Self::Running
                }
            }
            other => {
                if run.is_error() {
                    Self::Blocked
                } else {
                    Self::Other(other.to_string())
                }
            }
        }
    }

    pub fn tone(&self) -> Tone {
        match self {
            Self::Running => Tone::Run,
            Self::Sleeping | Self::Waiting | Self::Approval => Tone::Park,
            Self::Done => Tone::Done,
            Self::Blocked | Self::Interrupted | Self::Aborted | Self::InvalidPark => Tone::Bad,
            Self::Other(_) => Tone::Other,
        }
    }

    /// 竖排钢印那一列的字（短、全大写，照 demo 的 `ST[].short`）。
    pub fn badge(&self) -> String {
        match self {
            Self::Running => "RUN".into(),
            Self::Sleeping => "SLEEP".into(),
            Self::Waiting => "WAIT".into(),
            Self::Approval => "APPR".into(),
            Self::Done => "DONE".into(),
            Self::Blocked => "BLOCK".into(),
            Self::Interrupted => "INTR".into(),
            Self::Aborted => "ABRT".into(),
            Self::InvalidPark => "BAD".into(),
            Self::Other(raw) => raw.to_uppercase(),
        }
    }

    /// 人话（给无障碍标题 / 日志；卡片上靠颜色和钢印）。
    pub fn zh(&self) -> String {
        match self {
            Self::Running => "运行中".into(),
            Self::Sleeping => "睡眠".into(),
            Self::Waiting => "等待".into(),
            Self::Approval => "等审批".into(),
            Self::Done => "完成".into(),
            Self::Blocked => "被拦".into(),
            Self::Interrupted => "中断".into(),
            Self::Aborted => "已中止".into(),
            Self::InvalidPark => "违规 park".into(),
            Self::Other(raw) => raw.clone(),
        }
    }
}

/// 一轮的账：总数 / 嵌套数 / 四条状态各几条（聚合卡的分段条与图例）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Summary {
    pub total: usize,
    pub nested: usize,
    pub done: usize,
    pub run: usize,
    pub park: usize,
    pub bad: usize,
    /// 认不出的状态：**不进分段条**（不假装它是这四类之一），但算总数。
    pub other: usize,
}

impl Summary {
    /// 分段条上那一段的宽度比例（0.0..=1.0）。`total == 0` 时给 0。
    pub fn ratio(&self, tone: Tone) -> f32 {
        if self.total == 0 {
            return 0.0;
        }
        let n = match tone {
            Tone::Done => self.done,
            Tone::Run => self.run,
            Tone::Park => self.park,
            Tone::Bad => self.bad,
            Tone::Other => self.other,
        };
        n as f32 / self.total as f32
    }
}

pub fn summary(tools: &[ToolRun]) -> Summary {
    let mut out = Summary {
        total: tools.len(),
        ..Default::default()
    };
    for run in tools {
        if run.is_nested() {
            out.nested += 1;
        }
        match ToolState::of(run).tone() {
            Tone::Done => out.done += 1,
            Tone::Run => out.run += 1,
            Tone::Park => out.park += 1,
            Tone::Bad => out.bad += 1,
            Tone::Other => out.other += 1,
        }
    }
    out
}

/// 一组：顶层调用 + 挂在它下面的嵌套调用。
///
/// 扁平表按 `parent_call_id` 建父子（`decisions.md` Desk-A2 判据 3）：父先于子、
/// 任务 id 递增，所以**保持到达序**就是创建序，不重排。
pub struct Group<'a> {
    pub run: &'a ToolRun,
    pub kids: Vec<&'a ToolRun>,
}

/// 按父子分组。
///
/// **父已经不在场的嵌套照样出组**（快照里父已收场、子还在场，`live.rs` 会保留这张卡）——
/// 藏掉它等于让用户以为没调用过；它排到末尾，缩进不画（没有父就没有刻度）。
pub fn groups(tools: &[ToolRun]) -> Vec<Group<'_>> {
    let mut out: Vec<Group<'_>> = tools
        .iter()
        .filter(|run| !run.is_nested())
        .map(|run| Group {
            run,
            kids: Vec::new(),
        })
        .collect();
    for run in tools.iter().filter(|run| run.is_nested()) {
        let parent = run.parent_call_id.as_deref();
        // 只认一级：父是嵌套调用时（两级以上）不在 `out` 的顶层里，落到末尾那支。
        match parent.and_then(|id| out.iter_mut().find(|group| group.run.id == id)) {
            Some(group) => group.kids.push(run),
            None => out.push(Group {
                run,
                kids: Vec::new(),
            }),
        }
    }
    out
}

/// 耗时文案（照 demo `dur`）：`0 ms` / `900 ms` / `4.8 s` / `1:02`。
///
/// 没有证据 = `—`（**不按墙钟编**）。
pub fn dur_text(ms: Option<u64>) -> String {
    match ms {
        None => "—".into(),
        Some(0) => "0 ms".into(),
        Some(ms) if ms < 1_000 => format!("{ms} ms"),
        Some(ms) if ms < 10_000 => {
            let seconds = format!("{:.1}", ms as f64 / 1000.0);
            format!("{} s", seconds.trim_end_matches(".0"))
        }
        Some(ms) => {
            let seconds = (ms + 500) / 1000;
            format!("{}:{:02}", seconds / 60, seconds % 60)
        }
    }
}

/// 这次调用跑了多久：嵌套自己带 `summary.durationMs`；顶层从结果 entry 补
/// （`decisions.md` Desk-A2 判据 7「`durationMs` 含整段 park；顶层从结果 entry 补」）。
pub fn duration_ms(run: &ToolRun, entry: Option<&crate::history::ToolFact>) -> Option<u64> {
    run.duration_ms().or_else(|| {
        entry
            .and_then(|fact| fact.duration_ms)
            .and_then(|ms| u64::try_from(ms).ok())
    })
}

/// epoch ms → 本地时钟 `HH:MM:SS`。**只格式化，不改状态**（`decisions.md` Desk-A2 判据 7）。
pub fn clock(epoch_ms: i64) -> String {
    use chrono::{Local, TimeZone as _};
    match Local.timestamp_millis_opt(epoch_ms).single() {
        Some(t) => t.format("%H:%M:%S").to_string(),
        None => "—".to_string(),
    }
}

/// `signal=key, signal=key`。
pub fn signals_text(signals: &[(String, String)]) -> String {
    signals
        .iter()
        .map(|(signal, key)| format!("{signal}={key}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// park 的那一行（参数位置）：sleeping / waiting / approval 各有各的写法。
///
/// 没有 park 事实就返回 `None` —— 参数那行会退回实参 JSON。
pub fn park_line(run: &ToolRun) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(deadline) = run.park_deadline {
        parts.push(format!("until {}", clock(deadline)));
    }
    if !run.park_signals.is_empty() {
        parts.push(format!("signals {}", signals_text(&run.park_signals)));
    }
    if !run.park_on.is_empty() {
        let policy = run.park_policy.as_deref().unwrap_or("any");
        parts.push(format!(
            "waiting on {} · policy={policy}",
            run.park_on
                .iter()
                .map(|id| format!("#{id}"))
                .collect::<Vec<_>>()
                .join(",")
        ));
    }
    if let Some(phase) = &run.park_phase {
        parts.push(format!("checkpoint {{\"phase\":\"{phase}\"}}"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" · "))
    }
}

/// 卡片正文下面那句「这次调用怎么了」。
pub fn meta_line(run: &ToolRun, entry: Option<&crate::history::ToolFact>) -> String {
    let dur = dur_text(duration_ms(run, entry));
    match ToolState::of(run) {
        ToolState::Sleeping | ToolState::Waiting => match park_line(run) {
            // 没输出是合法态；没有 park 事实就直说在等，不编 deadline。
            None => "睡眠 · 无输出（合法）".into(),
            Some(line) => line,
        },
        // demo 的 p-note：checkpoint 行 + 「等审批表单」（Desk-A3 的入口不在本票）。
        ToolState::Approval => match park_line(run) {
            None => "等审批".into(),
            Some(line) => format!("{line} · 等审批表单"),
        },
        ToolState::Running => format!("{} 行 · 输出增长", line_count(&run.output)),
        ToolState::Done => {
            let mut text = if dur == "—" {
                format!("{} B", run.output.len())
            } else {
                format!("{dur} · {} B", run.output.len())
            };
            if run.truncated {
                text.push_str(" · 正文封顶");
            }
            text
        }
        ToolState::Blocked
        | ToolState::Interrupted
        | ToolState::Aborted
        | ToolState::InvalidPark => error_text(run).unwrap_or(dur),
        ToolState::Other(raw) => format!("{raw} · {dur}"),
    }
}

/// 失败原因那句话：诊断码优先，其次嵌套 summary 的 error，最后 `[error]` 前缀正文。
///
/// 口径只有一份在 `live.rs::ToolRun::error_text`（那条有单测钉着），这里只把它
/// 压成一行（chip / meta 行里不适合多行）。
pub fn error_text(run: &ToolRun) -> Option<String> {
    run.error_text()
        .map(|text| text.lines().next().unwrap_or_default().to_string())
}

/// 诊断码（chip / 只读读数用）。没有码就退第一个错误级诊断的文案。
pub fn diag_code(run: &ToolRun) -> Option<String> {
    let diagnostic = run.diagnostics.iter().find(|d| d.is_error())?;
    match &diagnostic.code {
        Some(code) => Some(code.clone()),
        None => Some(diagnostic.message.clone()),
    }
}

/// chip 尾巴：失败的给诊断码（一眼看出是哪一种坏），其余给耗时。
/// 11a 摘要卡不再用（失败码进了 chips 行、耗时进了面包屑）；单测还在验它，
/// 留着当工具状态的参考实现。
#[allow(dead_code)]
pub fn chip_suffix(run: &ToolRun, entry: Option<&crate::history::ToolFact>) -> String {
    if matches!(ToolState::of(run).tone(), Tone::Bad) {
        return diag_code(run)
            .or_else(|| error_text(run))
            .unwrap_or_else(|| "失败".to_string());
    }
    dur_text(duration_ms(run, entry))
}

/// 聚合卡底部那条 park 提示（`⏸ wait 睡到 14:32:00 · 等 ci.done=ci-1`）。
///
/// 只给还停在 park 的调用；已经完成的 park 不在卡上再念一遍。
/// 11a 摘要卡没带这行（decisions 反悔点：需要时加回卡脚上方）；单测还在验它。
#[allow(dead_code)]
pub fn park_note(run: &ToolRun) -> Option<String> {
    let state = ToolState::of(run);
    let fact = park_line(run);
    match state {
        ToolState::Sleeping => Some(format!(
            "⏸ {} {}",
            run.name,
            fact.unwrap_or_else(|| "睡眠".into())
        )),
        ToolState::Waiting => Some(format!(
            "⏸ {} {}",
            run.name,
            fact.unwrap_or_else(|| "等待".into())
        )),
        ToolState::Approval => Some(format!(
            "⏸ {} 等审批（phase={}）",
            run.name,
            run.park_phase.as_deref().unwrap_or("approval")
        )),
        _ => None,
    }
}

/// 实参（实际执行参数）的 JSON 一行。没有就给 `None`，让调用方退回 park 行。
pub fn args_text(run: &ToolRun) -> Option<String> {
    run.arguments.as_ref().map(|value| match value {
        serde_json::Value::String(text) => text.clone(),
        other => serde_json::to_string(other).unwrap_or_else(|_| other.to_string()),
    })
}

/// 模型原参数 ≠ 实际执行参数（`beforeTool` 改写）—— 两行对照要显示。
pub fn args_rewritten(run: &ToolRun) -> bool {
    match (&run.model_arguments, &run.arguments) {
        (Some(model), Some(actual)) => model != actual,
        _ => false,
    }
}

pub fn json_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => serde_json::to_string(other).unwrap_or_else(|_| other.to_string()),
    }
}

/// 截断那行（正文封顶的事实，不藏）。
pub fn truncation_text(run: &ToolRun) -> Option<String> {
    if !run.truncated {
        return None;
    }
    let mut text = format!(
        "正文封顶（{} KB）· 后续增量不再累加",
        crate::live::MAX_TOOL_OUTPUT / 1024
    );
    match (run.dropped_bytes, run.dropped_lines) {
        (Some(bytes), Some(lines)) => text.push_str(&format!(" · dropped {bytes} B / {lines} 行")),
        (Some(bytes), None) => text.push_str(&format!(" · dropped {bytes} B")),
        (None, Some(lines)) => text.push_str(&format!(" · dropped {lines} 行")),
        (None, None) => {}
    }
    if let Some(entry) = run.entry {
        text.push_str(&format!(" · 完整输出在 entry #{entry}"));
    }
    Some(text)
}

/// 只给读数栏用的短身份：`call-1/a` → `1/a`（去前缀、保留父子关系）。
pub fn short_call_id(id: &str) -> String {
    if let Some((parent, child)) = id.split_once('/') {
        return format!("{}/{}", short_call_id(parent), child);
    }
    match id.strip_prefix("call-") {
        Some(rest) if !rest.is_empty() => rest.to_string(),
        _ => id.to_string(),
    }
}

pub fn line_count(text: &str) -> usize {
    text.lines().count().max(1)
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use nous_engine::sse::{NestedToolSummary, ToolDiagnostic};

    fn run(id: &str, status: &str) -> ToolRun {
        ToolRun {
            id: id.into(),
            name: "bash".into(),
            status: status.into(),
            ..Default::default()
        }
    }

    fn nested(id: &str, parent: &str, status: &str) -> ToolRun {
        ToolRun {
            parent_call_id: Some(parent.into()),
            ..run(id, status)
        }
    }

    /// demo 的九态（方案 12 的逐态对照表）：字面量 → 类别，一条都不许并。
    #[test]
    fn 九种状态各归各的类别() {
        for (status, tone) in [
            ("running", Tone::Run),
            ("sleeping", Tone::Park),
            ("waiting", Tone::Park),
            ("approval", Tone::Park),
            ("done", Tone::Done),
            ("blocked", Tone::Bad),
            ("interrupted", Tone::Bad),
            ("aborted", Tone::Bad),
            ("invalid_park", Tone::Bad),
        ] {
            let card = run("call-1", status);
            assert_eq!(ToolState::of(&card).tone(), tone, "status={status}");
        }
    }

    /// `interrupted` / `aborted` 的输出本身带 `[error]` 前缀 —— 不能因此被并成
    /// 「被拦」（三种失败有各自的说法）。
    #[test]
    fn 带错误前缀的中断不被并成被拦() {
        let card = ToolRun {
            output: "[error] 这一调用被用户中止（Stop）".into(),
            ..run("call-abort", "aborted")
        };
        assert_eq!(ToolState::of(&card), ToolState::Aborted);
        let card = ToolRun {
            output: "[error] 工具在执行中被中断".into(),
            ..run("call-int", "interrupted")
        };
        assert_eq!(ToolState::of(&card), ToolState::Interrupted);
    }

    /// `done` 的槽带了错误证据 = 这张卡失败（`decisions.md` 判据 6）。
    #[test]
    fn done_带错误证据算失败() {
        let card = ToolRun {
            summary: Some(NestedToolSummary {
                is_error: true,
                ..Default::default()
            }),
            ..run("call-1", "done")
        };
        assert_eq!(ToolState::of(&card).tone(), Tone::Bad);
    }

    /// 认不出的状态：原样显示、中性色、**不判成功**，也不进分段条的四类。
    #[test]
    fn 未知状态降级显示不判成功() {
        let card = run("call-1", "quantum");
        assert_eq!(ToolState::of(&card), ToolState::Other("quantum".into()));
        assert_eq!(ToolState::of(&card).tone(), Tone::Other);
        assert_eq!(ToolState::of(&card).badge(), "QUANTUM");
        let account = summary(&[card]);
        assert_eq!(account.total, 1);
        assert_eq!(account.other, 1);
        assert_eq!(account.done + account.run + account.park + account.bad, 0);
    }

    /// 耗时文案照 demo：0 / 毫秒 / 秒 / 分秒；没有证据是「—」，不按墙钟编。
    #[test]
    fn 耗时文案() {
        assert_eq!(dur_text(None), "—");
        assert_eq!(dur_text(Some(0)), "0 ms");
        assert_eq!(dur_text(Some(900)), "900 ms");
        assert_eq!(dur_text(Some(3_000)), "3 s");
        assert_eq!(dur_text(Some(4_800)), "4.8 s");
        assert_eq!(dur_text(Some(62_400)), "1:02");
    }

    /// 顶层耗时从结果 entry 的 `durationMs` 补；嵌套用自己的 `summary`。
    #[test]
    fn 顶层耗时从结果_entry_补() {
        let top = run("call-1", "done");
        let fact = crate::history::ToolFact {
            call_id: Some("call-1".into()),
            name: Some("bash".into()),
            is_error: false,
            duration_ms: Some(62_400),
            nested: false,
        };
        assert_eq!(duration_ms(&top, Some(&fact)), Some(62_400));
        assert_eq!(duration_ms(&top, None), None, "没有 entry 就不编");
        let child = ToolRun {
            summary: Some(NestedToolSummary {
                duration_ms: Some(3_000),
                ..Default::default()
            }),
            ..nested("call-1/a", "call-1", "done")
        };
        assert_eq!(duration_ms(&child, None), Some(3_000));
    }

    /// park 三种：sleeping 有 deadline + signal，waiting 有依赖与 policy，
    /// approval 有相位。**没输出是合法态**，文案不能写成失败。
    #[test]
    fn park_三种各有各的说法() {
        let sleeping = ToolRun {
            status: "sleeping".into(),
            park_deadline: Some(1_765_346_520_000),
            park_signals: vec![("ci.done".into(), "ci-1".into())],
            ..run("call-sleep", "sleeping")
        };
        let note = park_note(&sleeping).expect("sleeping 要有一行");
        assert!(note.starts_with("⏸ bash until "), "{note}");
        assert!(note.contains("signals ci.done=ci-1"), "{note}");

        let waiting = ToolRun {
            park_on: vec![74],
            park_policy: Some("any".into()),
            ..run("call-join", "waiting")
        };
        let line = park_line(&waiting).expect("waiting 的参数行是依赖");
        assert_eq!(line, "waiting on #74 · policy=any");
        assert!(park_note(&waiting).unwrap().contains("waiting on #74"));

        let approval = ToolRun {
            park_phase: Some("approval".into()),
            ..run("call-approve", "approval")
        };
        assert_eq!(
            park_note(&approval).unwrap(),
            "⏸ bash 等审批（phase=approval）"
        );
        assert!(park_line(&approval).unwrap().contains("phase\":\"approval"));
    }

    /// park 的 deadline 只格式化，不改状态：过了截止时间也只是显示那个时刻。
    #[test]
    fn deadline_只格式化() {
        let millis = 1_765_346_520_000;
        assert_eq!(clock(millis).len(), 8, "HH:MM:SS");
        let card = ToolRun {
            park_deadline: Some(millis),
            ..run("call-sleep", "sleeping")
        };
        assert_eq!(ToolState::of(&card), ToolState::Sleeping);
    }

    /// 父子按 `parent_call_id` 分组；父已收场的嵌套**照样出组**（不藏）。
    #[test]
    fn 父子分组与孤儿() {
        let tools = vec![
            run("call-1", "running"),
            nested("call-1/a", "call-1", "done"),
            nested("call-1/b", "call-1", "running"),
            run("call-sleep", "sleeping"),
            nested("call-gone/x", "call-gone", "done"),
        ];
        let grouped = groups(&tools);
        assert_eq!(grouped.len(), 3, "两个顶层 + 一个孤儿父");
        assert_eq!(grouped[0].run.id, "call-1");
        assert_eq!(
            grouped[0]
                .kids
                .iter()
                .map(|k| k.id.as_str())
                .collect::<Vec<_>>(),
            vec!["call-1/a", "call-1/b"],
            "子按到达序（创建序）"
        );
        assert_eq!(grouped[1].run.id, "call-sleep");
        assert_eq!(
            grouped[2].run.id, "call-gone/x",
            "父不在场的嵌套排末尾，不消失"
        );
    }

    /// 一轮的账：完成 / 运行 / 等待 / 需处理各几条 + 嵌套数。
    #[test]
    fn 本轮汇总() {
        let tools = vec![
            run("call-1", "running"),
            nested("call-1/a", "call-1", "done"),
            run("call-sleep", "sleeping"),
            run("call-gate", "blocked"),
            run("call-done", "done"),
        ];
        let account = summary(&tools);
        assert_eq!(account.total, 5);
        assert_eq!(account.nested, 1);
        assert_eq!(
            (account.done, account.run, account.park, account.bad),
            (2, 1, 1, 1)
        );
        assert!((account.ratio(Tone::Done) - 0.4).abs() < 1e-6);
        assert_eq!(summary(&[]).ratio(Tone::Bad), 0.0, "空轮不除零");
    }

    /// 只读读数栏的短身份：去 `call-` 前缀、保留父子。
    #[test]
    fn 短身份() {
        assert_eq!(short_call_id("call-1"), "1");
        assert_eq!(short_call_id("call-1/a"), "1/a");
        assert_eq!(short_call_id("gate"), "gate");
    }

    /// 失败原因带诊断码（fail-closed gate / invalid_park 都走这条）。
    #[test]
    fn 失败原因带诊断码() {
        let card = ToolRun {
            diagnostics: vec![ToolDiagnostic {
                severity: "error".into(),
                message: "审批扩展不可用（fail-closed）".into(),
                code: Some("gate_unavailable".into()),
                ..Default::default()
            }],
            ..run("call-gate", "blocked")
        };
        assert_eq!(
            error_text(&card).as_deref(),
            Some("[gate_unavailable] 审批扩展不可用（fail-closed）")
        );
        assert_eq!(diag_code(&card).as_deref(), Some("gate_unavailable"));
        assert_eq!(chip_suffix(&card, None), "gate_unavailable");
    }

    /// 实参对照：改写过的（模型参数 ≠ 实参）才出两行。
    #[test]
    fn 参数对照只在改写时出现() {
        let same = ToolRun {
            model_arguments: Some(serde_json::json!({ "q": "x" })),
            arguments: Some(serde_json::json!({ "q": "x" })),
            ..run("call-1", "done")
        };
        assert!(!args_rewritten(&same));
        let rewritten = ToolRun {
            arguments: Some(serde_json::json!({ "q": "x", "limit": 5 })),
            ..same
        };
        assert!(args_rewritten(&rewritten));
        assert_eq!(
            args_text(&rewritten).as_deref(),
            // `serde_json` 开了 `preserve_order`：键序按插入序，不按字典序。
            Some("{\"q\":\"x\",\"limit\":5}")
        );
    }

    /// 截断是可见的事实：封顶 + 丢了多少 + 完整输出在哪。
    #[test]
    fn 截断可见() {
        let card = ToolRun {
            truncated: true,
            dropped_bytes: Some(4096),
            dropped_lines: Some(12),
            entry: Some(918),
            ..run("call-long", "done")
        };
        let text = truncation_text(&card).expect("截断要有那行");
        assert!(text.contains("正文封顶"), "{text}");
        assert!(text.contains("dropped 4096 B / 12 行"), "{text}");
        assert!(text.contains("entry #918"), "{text}");
        assert!(truncation_text(&run("call-1", "done")).is_none());
    }

    /// 卡片说明行（demo 的 `p-note`）：park 念实话、审批带「等审批表单」、
    /// 完成的给「耗时 · 体积」，运行中的数行数 —— 不按墙钟编耗时。
    #[test]
    fn 卡片说明行() {
        let sleep = ToolRun {
            park_deadline: Some(1_765_346_520_000),
            park_signals: vec![("ci.done".into(), "ci-1".into())],
            ..run("call-sleep", "sleeping")
        };
        let line = meta_line(&sleep, None);
        assert!(line.starts_with("until "), "{line}");
        assert!(line.contains("signals ci.done=ci-1"), "{line}");

        let approve = ToolRun {
            park_phase: Some("approval".into()),
            ..run("call-approve", "approval")
        };
        assert_eq!(
            meta_line(&approve, None),
            "checkpoint {\"phase\":\"approval\"} · 等审批表单"
        );

        let done = ToolRun {
            output: "abc".into(),
            ..run("call-1", "done")
        };
        assert_eq!(meta_line(&done, None), "3 B", "没耗时证据就不编");

        let live = ToolRun {
            output: "a\nb\nc\n".into(),
            ..run("call-2", "running")
        };
        assert_eq!(meta_line(&live, None), "3 行 · 输出增长");
    }
}
