//! Desk-A5（#84）：停止（Stop）的本地状态机 —— **停止是请求，收据不是终态**。
//!
//! 旧 `stop_generation` 在请求**前**就置 `streaming=false`、放停止音，失败只写日志，
//! 随后立刻重拉历史。durable abort（#156 / Nous#135 A2）落地后这些全不成立：
//! `POST /v1/sessions/:id/abort` 的回执（`{status:"aborted"}`，甚至 409）只说明
//! **请求送达 / 那一刻没有活任务**，不说明所有 task 已终态 —— 慢 afterTool /
//! afterRun 会延长真实停止时间，终态真相只在 durable 记录里（快照 `live.run`
//! 缺席 / 终态 entry / task 离场）。
//!
//! 本模块是**纯状态机**：不碰 IO、不碰 GPUI。输入只有三种：
//! - [`StopState::begin`]：用户点了停止（唯一入口）；
//! - [`StopState::on_receipt`]：HTTP 回执（Ok = 送达、Conflict = 没活可停、
//!   Err = 真的失败）；
//! - [`StopState::observe_evidence`]：durable 证据（快照：`run` 在不在场、
//!   有没有任务带 `abortRequested`）。
//!
//! 六个状态（票面 Desk-A5 判据 1 + demo 方案 11 代定 ①）：
//!
//! | 状态 | 含义 | 进入 |
//! |---|---|---|
//! | [`StopState::Idle`] | 可停止：没有停止在飞 | 初始 / 一轮新 send / 证据说 run 没了且没有在飞请求 |
//! | [`StopState::Requesting`] | 请求中：abort HTTP 在飞 | `begin` |
//! | [`StopState::Settling`] | abortRequested / 正在收尾：回执已到，等 durable 终态 | `on_receipt(Ok)` / 证据说任务带 `abortRequested` |
//! | [`StopState::Stopped`] | 已停止：durable 终态证据 | 证据说 `run` 不在场 |
//! | [`StopState::Failed`] | 停止失败（可重试 / 可放弃） | `on_receipt(Err)` |
//! | [`StopState::Continuing`] | 放弃停止，run 继续（demo 方案 11 失败卡的第二个选择） | [`StopState::give_up`] |
//!
//! 三条铁律：
//!
//! 1. **回执不等于终态**：Ok 与 Conflict 都只推进到「等证据」，绝不直接写「已停止」。
//!    唯一能写「已停止」的是 durable 证据（`run` 不在场）。
//! 2. **重复点击不重复制造语义**：Requesting / Settling / Stopped 期间再点 = 无操作；
//!    Failed 期间再点 = 重试（回到 Requesting）。
//! 3. **SSE 断开不是停止成功**：本状态机不订阅传输层；断线期间状态原样保留，
//!    重连后的快照证据继续驱动它（Desk 重启同理 —— 证据在引擎盘上，不在本机布尔）。

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StopState {
    /// 可停止：没有停止在飞。
    #[default]
    Idle,
    /// 请求中：abort HTTP 在飞。
    Requesting,
    /// abortRequested / 正在收尾：回执已到，等 durable 终态证据。
    Settling,
    /// 已停止：durable 终态证据（快照说 `run` 不在场）。
    Stopped,
    /// 停止失败（网络 / HTTP）：真实可见、可重试。
    Failed,
    /// 放弃停止：run 继续跑，半截正文继续写（失败卡上的「让它跑完」）。
    /// 用户之后仍可以再按停止（`begin` 从 Continuing 回到 Requesting）。
    Continuing,
}

impl StopState {
    /// 用户点了停止。返回这次点击**有没有**新起一个停止过程（重复点击回 false）。
    ///
    /// Failed 期间的点击 = 重试（同一个停止过程再来一次，不新造语义）。
    pub fn begin(&mut self) -> bool {
        match self {
            // 已经在飞 / 已经在收尾 / 已经停了：再点是噪音，不重复发请求。
            StopState::Requesting | StopState::Settling | StopState::Stopped => false,
            StopState::Failed | StopState::Continuing | StopState::Idle => {
                *self = StopState::Requesting;
                true
            }
        }
    }

    /// HTTP 回执。`conflict` = 409（那一刻没有活任务 —— 引擎直读了任务表，
    /// 这本身就是 durable 证据：没有活工作可停）。`err` = 网络 / 5xx 等真失败。
    ///
    /// Ok 与 Conflict 都只推进到 [`StopState::Settling`] —— **回执不是终态证据**，
    /// 终态等 [`StopState::observe_evidence`]。
    pub fn on_receipt(&mut self, result: Receipt) {
        match result {
            Receipt::Ok | Receipt::Conflict => {
                if matches!(self, StopState::Requesting) {
                    *self = StopState::Settling;
                }
            }
            Receipt::Failed(_) => {
                if matches!(self, StopState::Requesting) {
                    *self = StopState::Failed;
                }
            }
        }
    }

    /// durable 证据（快照归账后调用）。**唯一**能写「已停止」的入口。
    ///
    /// 输入是 [`crate::session_state::StopEvidence`]：
    /// - `run_live` = 快照说 `live.run` 在场；
    /// - `run_seen` / `snapshot_after_round` = 这份「不在场」是**看见它离场**还是
    ///   **手里基线太旧**（发送前读的）。后者不是证据（Desk-A5 真机：订阅快照早于发送，
    ///   `run` 整轮没进过状态 → `run_gone` 恒真 → 一帧就跳到「已停止」）；
    /// - `abort_requested` = 快照里有任务带 `abortRequested` —— 收尾中（重连 /
    ///   Desk 重启 / 引擎重启后恢复**同一个**停止过程，不新造语义）。
    pub fn observe_evidence(&mut self, evidence: crate::session_state::StopEvidence) {
        let run_left = evidence.run_left();
        match self {
            // 没在停止：run 没了就没事（新一轮自己说了算）；但快照带着
            // `abortRequested` 且 run 还在场 = Desk 重启 / 重连后恢复**同一个**
            // 停止过程（判据 6）—— 不新造语义，也不等用户再点一次。
            StopState::Idle => {
                if evidence.abort_requested && evidence.run_live {
                    *self = StopState::Settling;
                }
            }
            // 请求还在飞：证据先到（引擎很快）—— 按送达处理，继续等终态。
            StopState::Requesting => {
                if evidence.abort_requested {
                    *self = StopState::Settling;
                }
            }
            // 收尾中：只有**真的看见 run 离场**才是终态（判据 2：只有 durable
            // task/submission 终态才结束停止态）。基线没到就继续等 —— 宁可多等一帧
            // 快照，也不许写一个没有证据的「已停止」。
            StopState::Settling => {
                if run_left {
                    *self = StopState::Stopped;
                }
            }
            // 放弃停止（continuing）：run 还在 = 用户已经选了「让它跑完」，
            // 证据**不许**把状态拖回收尾中（那会让放弃悄悄变成继续停止）。
            // run 自然离场 = 这个停止过程结束，回到空闲（下一轮自己说了算）。
            StopState::Continuing => {
                if run_left {
                    *self = StopState::Idle;
                }
            }
            // 已停止是 durable 终态，但**不是永久的**：又出现 run = 新的一轮
            // （本机发送会 `reset_stop_ui`，但别的客户端 / 手机也能开了一轮）。
            // 这时上一个停止过程收场，回到空闲 —— 否则键会一直停在「发送」而 run 在跑，
            // 第一下点下去什么也不会停。
            StopState::Stopped => {
                if evidence.run_live {
                    *self = StopState::Idle;
                }
            }
            // 已失败：run 已经离场（自然跑完了 / 别人停了）—— 没东西可停，
            // 卡片不许永远盖在屏幕上。失败本身仍是可重试的，但那时 `begin` 无可停之
            // run，重试也只会得到 404，不如老实回到空闲。
            StopState::Failed => {
                if run_left {
                    *self = StopState::Idle;
                }
            }
        }
    }

    /// 失败卡上的第二个选择：**放弃停止**，run 继续跑（demo 方案 11 代定 ①）。
    ///
    /// 只有 [`StopState::Failed`] 能放弃 —— 请求中 / 收尾中时 aborts 已经在路上，
    /// 「放弃」只会自欺（引擎那边仍会停）。返回这次点击有没有生效。
    pub fn give_up(&mut self) -> bool {
        if matches!(self, StopState::Failed) {
            *self = StopState::Continuing;
            true
        } else {
            false
        }
    }

    /// 当前停止过程结束没有（UI 把按钮交回「发送」的判据之一）。
    ///
    /// 注意它**不**等于「回执到了」—— Settling 期间按钮仍要留着（正在收尾）。
    /// Continuing（放弃停止）也算结束：那颗键回到「■ 停止」，run 继续跑。
    ///
    /// **不能拿它当「键变发送」的判据**：continuing 时 run 还在跑（见 `KeyView::of`）。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "停止过程的收场判据（渲染层用 KeyView，不走这里）")
    )]
    pub fn is_final(&self) -> bool {
        matches!(self, StopState::Stopped | StopState::Continuing)
    }

    /// 输入区此刻该不该锁：停止在飞（Requesting / Settling）期间不许发新消息 ——
    /// 否则「停止还没完成就发下一条」会让队列语义说不清。
    pub fn locks_input(&self) -> bool {
        matches!(self, StopState::Requesting | StopState::Settling)
    }
}

/// 停止界面的语义色（渲染层自己映射到 `theme::Palette`）。
///
/// 放进纯模块是因为它是 demo 方案 11 的**契约**：五态文案与配色一一对应，
/// 渲染层只做 `Tone → 色槽` 这一层翻译，不再自己决定「这个状态该红还是黄」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// 默认（深色主按钮 / 普通文字）。
    Neutral,
    /// 警告 / 进行中。
    Warn,
    /// 成功 / 已停止。
    Ok,
    /// 失败。
    Bad,
    /// 灰色（停不了的对象）。
    Gray,
}

/// 输入区右下那颗键的完整视图（demo 方案 11 的五态）。
///
/// `send = true` 表示这颗键是「发送」（新 submission，A4 约定），
/// 否则是「停止 / 重试停止」。渲染层不许自己再判一次 —— 文案与行为同源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyView {
    pub label: String,
    pub tone: Tone,
    /// 键接不接点击（请求中 / 收尾中 = false；灰态不挂 handler）。
    pub enabled: bool,
    /// 键上那颗细 spinner（只在请求中转）。
    pub spinner: bool,
    pub send: bool,
}

impl KeyView {
    /// `run_visible` = run 还在场或正在生成（停止键的可见性判据）。
    /// `can_send` = 输入框里有字且没有面板挡着。
    pub fn of(
        state: StopState,
        run_visible: bool,
        can_send: bool,
        elapsed: Option<std::time::Duration>,
    ) -> Self {
        // 已停止（durable）/ 没有 run 可停 = 交回「发送」（A4 约定：新 submission）。
        // **continuing 不算** —— 用户选了「让它跑完」，那颗键要回到「■ 停止」，
        // 不然放弃之后就再也停不下来了（`is_final` 是「这次停止过程结束」，
        // 不是「这一轮结束了」）。
        let send = matches!(state, StopState::Stopped)
            || (matches!(state, StopState::Idle) && !run_visible);
        if send {
            return Self {
                label: "发送".into(),
                tone: Tone::Neutral,
                enabled: can_send,
                spinner: false,
                send: true,
            };
        }
        match state {
            StopState::Requesting => Self {
                label: "停止中".into(),
                tone: Tone::Warn,
                enabled: false,
                spinner: true,
                send: false,
            },
            StopState::Settling => Self {
                label: format!("收尾 {}", clock(elapsed.unwrap_or_default())),
                tone: Tone::Warn,
                enabled: false,
                spinner: false,
                send: false,
            },
            StopState::Failed => Self {
                label: "↻ 重试停止".into(),
                tone: Tone::Bad,
                enabled: true,
                spinner: false,
                send: false,
            },
            // Continuing：用户放弃了上一次停止，run 继续 —— 这颗键又能按。
            StopState::Continuing | StopState::Idle | StopState::Stopped => Self {
                label: "■ 停止".into(),
                tone: Tone::Neutral,
                enabled: true,
                spinner: false,
                send: false,
            },
        }
    }
}

/// `m:ss`（demo 的 `收尾 0:12`；计时只在收尾期间显示）。
pub fn clock(elapsed: std::time::Duration) -> String {
    let secs = elapsed.as_secs();
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// 摘要行（demo 方案 11 的「范围先行」）：常驻一行，点开才是三段归属。
///
/// 文案是纯函数：五态各自一句话，数据来自快照。渲染层不拼第二份。
///
/// `run_live` 只用于一个退化态：**这一轮在跑、但手里还没有带 `run` 的基线**
/// （订阅快照早于发送、老引擎轮内不补快照）—— 这时写「没有可停对象」是假的，
/// 要如实说「范围待同步」。
pub fn summary(scope: &Scope, state: StopState, run_live: bool) -> (Tone, String) {
    match state {
        StopState::Idle if scope.is_empty() && run_live => (
            Tone::Warn,
            "范围待同步 · 正在取这一轮的快照".to_string(),
        ),
        StopState::Idle => (Tone::Warn, scope.idle_line()),
        StopState::Requesting => {
            (Tone::Warn, format!("已发 · 范围锁定 {}", scope.targets()))
        }
        StopState::Settling => {
            (Tone::Warn, format!("收尾中 · 等 {} 离场", scope.targets()))
        }
        StopState::Stopped => (Tone::Ok, "已停止 · 没有可停对象了".into()),
        StopState::Failed => (Tone::Bad, "停止失败 · 重试或让它跑完".into()),
        StopState::Continuing => (Tone::Warn, "已继续跑 · 停止键可用".into()),
    }
}

/// 一条活任务的可读行（台账 / 三段归属共用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskLine {
    pub id: i64,
    pub kind: String,
    pub status: String,
}

impl TaskLine {
    /// `pi.afterRun · hooks` 这种一句话；缺字段就不编。
    pub fn detail(&self) -> String {
        match (self.kind.is_empty(), self.status.is_empty()) {
            (false, false) => format!("{} · {}", self.kind, self.status),
            (false, true) => self.kind.clone(),
            (true, false) => self.status.clone(),
            (true, true) => String::new(),
        }
    }
}

/// 一条排队输入（`pi.inbox`）：`onAbort` 决定停下之后去哪。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueLine {
    pub mode: String,
    pub text: String,
    /// `true` = `onAbort: keep`（留到下一轮）；`false` = withdraw（撤掉）。
    pub keep: bool,
}

impl QueueLine {
    pub fn policy(&self) -> &'static str {
        if self.keep { "keep" } else { "withdraw" }
    }
}

/// 这一次停止**会停什么 / 停不了什么**（demo 方案 11 的三段归属）。
///
/// **范围由引擎回答**：`run` / `run.afterRun` / `tasks[]` 都来自快照，
/// Desk 不遍历父子任务算级联（`decisions.md` Desk-A5 第 5 条）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scope {
    /// 当前 run 的身份（`live.run.taskId`）。
    pub run_id: Option<i64>,
    /// `run.afterRun.tasks` —— 随这一轮一起停的后台任务 id。
    pub after_run: Vec<i64>,
    /// 跑完之后的任务（快照里带 kind / status 的那几条）。
    pub after_run_lines: Vec<TaskLine>,
    /// 这一轮里的工具任务（`pi.tool` 等，随 run）。
    pub tools: Vec<TaskLine>,
    /// 后台常驻任务（`background: true`）：run 停不掉它们。
    pub background: Vec<TaskLine>,
    /// `pi.inbox` 的排队输入（引擎序）。
    pub queue: Vec<QueueLine>,
}

impl Scope {
    /// 从快照归好账的会话状态派生。纯函数，不碰 IO / GPUI。
    pub fn from_state(state: &crate::session_state::SessionState) -> Self {
        let mut scope = Self::default();
        let run = state.run.as_ref();
        scope.run_id = run.and_then(|run| run.task_id);
        if let Some(run) = run {
            scope.after_run = run.after_run.clone();
        }
        for task in &state.tasks {
            // run 自己不是「随 run 停的任务」，不重复列。
            if scope.run_id == Some(task.id) {
                continue;
            }
            let line = TaskLine {
                id: task.id,
                kind: task.kind.clone().unwrap_or_default(),
                status: task.status.clone().unwrap_or_default(),
            };
            if task.background == Some(true) {
                scope.background.push(line);
                continue;
            }
            let after_run = scope.after_run.contains(&task.id)
                || task
                    .kind
                    .as_deref()
                    .is_some_and(|kind| kind.contains("afterRun"));
            if after_run {
                scope.after_run_lines.push(line);
            } else {
                scope.tools.push(line);
            }
        }
        // `run.afterRun.tasks` 里有、活任务表里还没出现的 id：按声明补一行，不猜状态。
        for id in &scope.after_run {
            if !scope.after_run_lines.iter().any(|line| line.id == *id) {
                scope.after_run_lines.push(TaskLine {
                    id: *id,
                    kind: "pi.afterRun".into(),
                    status: String::new(),
                });
            }
        }
        scope.queue = state
            .inbox_queue()
            .into_iter()
            .map(|(item, _)| QueueLine {
                mode: item.mode().to_string(),
                text: queued_text(&item),
                keep: item.on_abort() == Some("keep"),
            })
            .collect();
        scope
    }

    /// 有没有任何可停 / 待停的对象（决定摘要行与台账入口在不在场）。
    pub fn is_empty(&self) -> bool {
        self.run_id.is_none()
            && self.after_run.is_empty()
            && self.after_run_lines.is_empty()
            && self.tools.is_empty()
            && self.background.is_empty()
            && self.queue.is_empty()
    }

    /// `run 70 + task 701`（摘要行「范围锁定 / 等 … 离场」用）。
    pub fn targets(&self) -> String {
        let mut out = match self.run_id {
            Some(run) => format!("run {run}"),
            None => "这一轮".to_string(),
        };
        for id in &self.after_run {
            out.push_str(&format!(" + task {id}"));
        }
        out
    }

    /// 空闲态的摘要行：`会停 run 70 + task 701 · 停不了 task 88 · 排队 2 条`。
    pub fn idle_line(&self) -> String {
        let mut out = match self.run_id {
            Some(run) => format!("会停 run {run}"),
            None => "没有可停对象".to_string(),
        };
        for id in &self.after_run {
            out.push_str(&format!(" + task {id}"));
        }
        if !self.background.is_empty() {
            let ids: Vec<String> = self
                .background
                .iter()
                .map(|line| format!("task {}", line.id))
                .collect();
            out.push_str(&format!(" · 停不了 {}", ids.join(" / ")));
        }
        if !self.queue.is_empty() {
            out.push_str(&format!(" · 排队 {} 条", self.queue.len()));
        }
        out
    }
}

/// 排队输入的正文预览（`content` 可能是字符串 / 文本块数组 / 对象）。
fn queued_text(item: &nous_engine::InboxItem) -> String {
    use nous_engine::InboxItem;
    let value = match item {
        InboxItem::Steer(input) | InboxItem::FollowUp(input) => &input.content,
        InboxItem::Write(_) => return "（写入）".to_string(),
        InboxItem::Other { .. } => return "（未知排队项）".to_string(),
    };
    let text = match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| block.get("text").and_then(|text| text.as_str()))
            .collect::<Vec<_>>()
            .join(""),
        serde_json::Value::Object(map) => map
            .get("text")
            .and_then(|text| text.as_str())
            .unwrap_or_default()
            .to_string(),
        other => other.to_string(),
    };
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > 48 {
        format!("{}…", text.chars().take(48).collect::<String>())
    } else {
        text
    }
}

/// abort 的 HTTP 回执分类。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Receipt {
    /// 200 `{status:"aborted"}`：请求送达（≠ task 已终态）。
    Ok,
    /// 409：那一刻没有活任务（引擎直读任务表 —— durable 证据：没有活工作可停）。
    Conflict,
    /// 网络 / 5xx / 其它 HTTP 失败：可重试。
    Failed(String),
}

/// abort 的 HTTP **错误**分类（200 的成功不分类 —— 那就是送达）。**纯函数**：
/// 不碰 IO。
///
/// - `status == 409`：引擎直读任务表回「没有活任务」—— durable 证据，不是失败
///   （重发也拿同一个答案）；
/// - 其余（网络 / 5xx / 4xx）：真失败，可重试（网络类值得原样重发，
///   复用 `EngineError::retryable` 的口径）。
pub fn classify_err(e: &nous_engine::EngineError) -> Receipt {
    match e {
        nous_engine::EngineError::Engine { status: 409, .. } => Receipt::Conflict,
        _ => Receipt::Failed(e.to_string()),
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;

    /// 常规证据：这一轮已经见过 run（`run_seen = true`），「run 不在场」就是真离场。
    /// 「从没见过 run」的旧基线场景在专门用例里显式构造。
    fn ev(run_live: bool, abort_requested: bool) -> crate::session_state::StopEvidence {
        crate::session_state::StopEvidence {
            run_live,
            run_seen: true,
            snapshot_after_round: false,
            abort_requested,
        }
    }

    /// 判据 1：Ok 回执**不等于**已停止 —— 只推进到「正在收尾」，终态等 durable 证据。
    #[test]
    fn 回执_ok_只推进到收尾_不写已停止() {
        let mut state = StopState::default();
        assert!(state.begin());
        assert_eq!(state, StopState::Requesting);
        state.on_receipt(Receipt::Ok);
        assert_eq!(state, StopState::Settling, "回执不是终态证据");
        assert!(!state.is_final(), "还没拿到 durable 终态");
        // 终态证据（run 不在场）才写「已停止」。
        state.observe_evidence(ev(false, false));
        assert_eq!(state, StopState::Stopped);
        assert!(state.is_final());
    }

    /// 判据 1：409 也不是「已停止」的谎报 —— 但它是引擎直读任务表的 durable
    /// 证据（没有活工作可停），推进到收尾；下一份快照（run 不在场）落终态。
    #[test]
    fn 回执_409_推进到收尾_等快照终态() {
        let mut state = StopState::default();
        state.begin();
        state.on_receipt(Receipt::Conflict);
        assert_eq!(state, StopState::Settling, "409 = 没活可停，等快照确认");
        state.observe_evidence(ev(false, false));
        assert_eq!(state, StopState::Stopped);
    }

    /// 判据 7：失败真实可见（状态 Failed）且可重试 —— 重试回到请求中，
    /// 不新造语义。
    #[test]
    fn 失败可见且可重试() {
        let mut state = StopState::default();
        state.begin();
        state.on_receipt(Receipt::Failed("网络断了".into()));
        assert_eq!(state, StopState::Failed);
        assert!(state.begin(), "失败期间再点 = 重试");
        assert_eq!(state, StopState::Requesting, "同一个停止过程再来一次");
    }

    /// 判据 6：重复点击 Stop 不重复制造语义 —— 请求中 / 收尾中 / 已停止期间
    /// 再点都是无操作。
    #[test]
    fn 重复点击不重复发请求() {
        let mut state = StopState::default();
        assert!(state.begin());
        assert!(!state.begin(), "请求中再点 = 噪音");
        state.on_receipt(Receipt::Ok);
        assert!(!state.begin(), "收尾中再点 = 噪音");
        state.observe_evidence(ev(false, false));
        assert!(!state.begin(), "已停止再点 = 噪音");
    }

    /// 判据 6：断线重连 / Desk 重启 / 引擎重启 —— 从快照证据恢复**同一个**
    /// 停止过程：任务带 `abortRequested` → 收尾中；run 不在场 → 已停止。
    #[test]
    fn 从快照恢复同一个停止过程() {
        // 收尾中断了：任务还带着 abortRequested，run 还在 —— 恢复成收尾中。
        let mut state = StopState::default();
        state.begin();
        state.on_receipt(Receipt::Ok);
        state.observe_evidence(ev(true, true));
        assert_eq!(state, StopState::Settling, "abortRequested 在场 = 还在收尾");
        // 引擎重启后 run 收场：终态。
        state.observe_evidence(ev(false, false));
        assert_eq!(state, StopState::Stopped);

        // Desk 重启（状态从零开始）：快照直接带着证据 —— 同一个过程，不新造。
        let mut fresh = StopState::default();
        fresh.observe_evidence(ev(true, true));
        assert_eq!(fresh, StopState::Settling, "重启后从快照恢复收尾中");
        fresh.observe_evidence(ev(false, false));
        assert_eq!(fresh, StopState::Stopped);
    }

    /// 判据 2：普通 SSE 断开不是停止成功 —— 状态机不订阅传输层：证据没来
    /// 就停在收尾中，绝不凭本地布尔宣称成功。
    #[test]
    fn 断流不改停止态() {
        let mut state = StopState::default();
        state.begin();
        state.on_receipt(Receipt::Ok);
        // 传输层断开（没有 observe_evidence 调用）：状态原样。
        assert_eq!(state, StopState::Settling);
        assert!(!state.is_final(), "SSE 断开不是停止成功");
    }

    /// 判据 4：等 afterTool / afterRun / 子任务时如实显示收尾 —— run 还在场
    /// 就不写终态（即使回执早就到了）。
    #[test]
    fn run_还在场就不写终态() {
        let mut state = StopState::default();
        state.begin();
        state.on_receipt(Receipt::Ok);
        for _ in 0..5 {
            state.observe_evidence(ev(true, true));
        }
        assert_eq!(state, StopState::Settling, "慢收尾不许提前宣称已停止");
    }

    /// 收尾期间输入区锁着（停止没完成不许发下一条）；终态后交回。
    #[test]
    fn 收尾期间锁输入() {
        let mut state = StopState::default();
        assert!(!state.locks_input(), "空闲不锁");
        state.begin();
        assert!(state.locks_input(), "请求中锁");
        state.on_receipt(Receipt::Ok);
        assert!(state.locks_input(), "收尾中锁");
        state.observe_evidence(ev(false, false));
        assert!(!state.locks_input(), "已停止解锁");
    }

    /// 没在停止时，**run 没了**的 evidence 不动状态（新一轮的 run 自己说了算；
    /// 停止态不复活）。`abortRequested` 的那一路走上面的恢复分支。
    #[test]
    fn run_gone_证据不动空闲态() {
        let mut state = StopState::default();
        state.observe_evidence(ev(false, false));
        assert_eq!(state, StopState::Idle, "没有停止过程，run 没了也不造一个出来");
        state.observe_evidence(ev(false, true));
        assert_eq!(state, StopState::Idle, "run 都没了，abortRequested 也不复活");
    }

    /// 失败后收到迟到的 Ok（重试请求与上一次回执赛跑）：回执只对请求中生效，
    /// 不把失败态改回收尾（那会让失败悄悄消失）。
    #[test]
    fn 失败后迟到回执不改状态() {
        let mut state = StopState::default();
        state.begin();
        state.on_receipt(Receipt::Failed("炸了".into()));
        state.on_receipt(Receipt::Ok);
        assert_eq!(state, StopState::Failed, "迟到回执不许吞掉失败");
        state.begin();
        state.on_receipt(Receipt::Ok);
        assert_eq!(state, StopState::Settling, "重试后回执照旧生效");
    }

    /// HTTP 错误 → Receipt：409 = 没活可停（durable 证据，不是失败）、其余 = 真失败；
    /// 200 的成功是送达（调用点直接给 `Receipt::Ok`）。
    #[test]
    fn http错误分类() {
        use nous_engine::EngineError;
        assert_eq!(
            classify_err(&EngineError::Engine {
                status: 409,
                message: "session has no running task to abort".into(),
                body: None,
            }),
            Receipt::Conflict,
            "409 是引擎直读任务表的答案，不是失败"
        );
        assert_eq!(
            classify_err(&EngineError::Engine {
                status: 500,
                message: "boom".into(),
                body: None,
            }),
            Receipt::Failed("引擎 500：boom".into())
        );
        // 网络错（连不上）也是 Failed —— 值得原样重发（`retryable` 同口径）。
        // 这里不构造真的 reqwest 错误（要 IO），用 503 钉同一条分类路径。
        assert!(matches!(
            classify_err(&EngineError::Engine {
                status: 503,
                message: "unavailable".into(),
                body: None,
            }),
            Receipt::Failed(_)
        ));
    }

    /// demo 方案 11 代定 ①：失败卡上的「让它跑完」= continuing（放弃停止，run 继续）。
    /// run 还在时证据不许把状态拖回收尾中；run 自然离场才回空闲。
    #[test]
    fn 放弃停止进入_continuing_且不被证据改回() {
        let mut state = StopState::default();
        state.begin();
        state.on_receipt(Receipt::Failed("502".into()));
        assert_eq!(state, StopState::Failed);
        assert!(state.give_up(), "失败后可以放弃停止");
        assert_eq!(state, StopState::Continuing);
        // run 还活着（还带着上一次的 abortRequested）：状态留在 continuing。
        state.observe_evidence(ev(true, true));
        assert_eq!(state, StopState::Continuing, "放弃不许被证据改回收尾中");
        assert!(state.is_final(), "放弃也是这次停止过程的终点");
        assert!(!state.locks_input(), "放弃后输入区不锁（run 继续跑）");
        // 放弃之后仍可以再按停止（不是死路）。
        assert!(state.begin(), "continuing 期间再点 = 新一轮停止请求");
        assert_eq!(state, StopState::Requesting);
        // run 自然离场 = 这个停止过程结束。
        let mut done = StopState::Continuing;
        done.observe_evidence(ev(false, false));
        assert_eq!(done, StopState::Idle, "run 离场后回到空闲");
    }

    /// 只有失败态能放弃：请求中 / 收尾中时 abort 已经在路上，放弃只是自欺。
    #[test]
    fn 只有失败态能放弃() {
        for mut state in [
            StopState::Idle,
            StopState::Requesting,
            StopState::Settling,
            StopState::Stopped,
        ] {
            assert!(!state.give_up(), "{state:?} 不该能放弃");
        }
    }

    /// demo 方案 11 的五态键：文案 / 色调 / 可点 / spinner / 是发送还是停止。
    /// （demo 自测 `key-label` / `key-back-to-send` / `spinner-off-in-settling` 的 Rust 版。）
    #[test]
    fn 键的五态文案与门() {
        let secs = std::time::Duration::from_secs(12);
        let idle = KeyView::of(StopState::Idle, true, true, None);
        assert_eq!(idle.label, "■ 停止");
        assert_eq!(idle.tone, Tone::Neutral);
        assert!(idle.enabled && !idle.send && !idle.spinner);

        let requesting = KeyView::of(StopState::Requesting, true, true, None);
        assert_eq!(requesting.label, "停止中");
        assert_eq!(requesting.tone, Tone::Warn);
        assert!(!requesting.enabled, "请求中再点 = 不许二发");
        assert!(requesting.spinner, "请求中挂 spinner");

        let settling = KeyView::of(StopState::Settling, true, true, Some(secs));
        assert_eq!(settling.label, "收尾 0:12");
        assert!(!settling.enabled);
        assert!(!settling.spinner, "收尾不转 spinner（demo spinner-off-in-settling）");

        let stopped = KeyView::of(StopState::Stopped, true, true, None);
        assert_eq!(stopped.label, "发送", "已停止后交回发送（A4 新 submission）");
        assert!(stopped.send);

        let failed = KeyView::of(StopState::Failed, true, true, None);
        assert_eq!(failed.label, "↻ 重试停止");
        assert_eq!(failed.tone, Tone::Bad);
        assert!(failed.enabled, "失败可重试");

        let continuing = KeyView::of(StopState::Continuing, true, true, None);
        assert_eq!(continuing.label, "■ 停止");
        assert!(continuing.enabled, "放弃后停止键又能按");
        assert!(
            !continuing.send,
            "放弃停止时 run 还在跑，键不许变成「发送」（不然再也停不下来）"
        );

        // 没有 run 可停 = 发送；有没有字决定灰不灰。
        let no_run = KeyView::of(StopState::Idle, false, false, None);
        assert!(no_run.send && !no_run.enabled);
    }

    /// 收尾计时是 `m:ss`（demo 的 `收尾 0:12`）。
    #[test]
    fn 收尾计时_m_ss() {
        assert_eq!(clock(std::time::Duration::from_secs(0)), "0:00");
        assert_eq!(clock(std::time::Duration::from_secs(12)), "0:12");
        assert_eq!(clock(std::time::Duration::from_secs(72)), "1:12");
    }

    /// demo 方案 11「范围先行」：摘要行逐字对照 demo 方案 11 的空闲态。
    #[test]
    fn 摘要行_范围先行() {
        let scope = Scope {
            run_id: Some(70),
            after_run: vec![701],
            after_run_lines: vec![TaskLine {
                id: 701,
                kind: "pi.afterRun".into(),
                status: "hooks".into(),
            }],
            tools: vec![TaskLine {
                id: 71,
                kind: "pi.tool".into(),
                status: "wait ci.done".into(),
            }],
            background: vec![TaskLine {
                id: 88,
                kind: "background".into(),
                status: "running".into(),
            }],
            queue: vec![
                QueueLine {
                    mode: "followUp".into(),
                    text: "再跑一次 --only pin".into(),
                    keep: false,
                },
                QueueLine {
                    mode: "steer".into(),
                    text: "顺便看一眼 409 那条".into(),
                    keep: true,
                },
            ],
        };
        assert_eq!(
            scope.idle_line(),
            "会停 run 70 + task 701 · 停不了 task 88 · 排队 2 条"
        );
        assert_eq!(scope.targets(), "run 70 + task 701");
        assert!(!scope.is_empty());

        let (tone, text) = summary(&scope, StopState::Idle, false);
        assert_eq!(tone, Tone::Warn);
        assert_eq!(text, scope.idle_line());
        assert_eq!(
            summary(&scope, StopState::Settling, false).1,
            "收尾中 · 等 run 70 + task 701 离场"
        );
        assert_eq!(
            summary(&scope, StopState::Requesting, false).1,
            "已发 · 范围锁定 run 70 + task 701"
        );
        assert_eq!(summary(&scope, StopState::Stopped, false).0, Tone::Ok);
        assert_eq!(summary(&scope, StopState::Failed, false).0, Tone::Bad);
        assert_eq!(
            summary(&scope, StopState::Continuing, false).1,
            "已继续跑 · 停止键可用"
        );
        assert!(Scope::default().is_empty());
        assert_eq!(Scope::default().idle_line(), "没有可停对象");
        // 退化态：这一轮在跑、但基线里还没有 run —— 不许写「没有可停对象」。
        assert_eq!(
            summary(&Scope::default(), StopState::Idle, true).1,
            "范围待同步 · 正在取这一轮的快照"
        );
    }

    /// 范围从快照派生：run / afterRun / 工具 / 后台各归各的，后台任务**不**混进
    /// 「随 run 停」那一组（demo 的 g2 / g3 分家；Desk 不遍历父子算级联）。
    #[test]
    fn 范围从快照派生_后台不混进随run() {
        use crate::session_state::{GenerationPhase, RunState, SessionState, TaskState};
        let mut state = SessionState::new(0);
        state.run = Some(RunState {
            task_id: Some(70),
            phase: GenerationPhase::AfterRun,
            inputs: vec![],
            after_run: vec![701],
            yielded: false,
        });
        state.tasks = vec![
            TaskState {
                id: 70,
                kind: Some("pi.agent".into()),
                status: Some("running".into()),
                ..Default::default()
            },
            TaskState {
                id: 701,
                kind: Some("pi.afterRun".into()),
                status: Some("running".into()),
                abort_requested: true,
                ..Default::default()
            },
            TaskState {
                id: 71,
                kind: Some("pi.tool".into()),
                status: Some("waiting".into()),
                ..Default::default()
            },
            TaskState {
                id: 88,
                kind: Some("background".into()),
                background: Some(true),
                status: Some("running".into()),
                ..Default::default()
            },
        ];
        let scope = Scope::from_state(&state);
        assert_eq!(scope.run_id, Some(70));
        assert_eq!(scope.after_run, vec![701]);
        assert_eq!(
            scope.after_run_lines.iter().map(|l| l.id).collect::<Vec<_>>(),
            vec![701]
        );
        assert_eq!(scope.tools.iter().map(|l| l.id).collect::<Vec<_>>(), vec![71]);
        assert_eq!(
            scope.background.iter().map(|l| l.id).collect::<Vec<_>>(),
            vec![88],
            "background 只进灰组"
        );
        // run 自己不重复列成任务。
        assert!(!scope.tools.iter().any(|line| line.id == 70));
        assert_eq!(scope.after_run_lines[0].detail(), "pi.afterRun · running");
    }

    /// 已停止不是永久态：又出现 run = 新一轮（本机发送会重置，但别的客户端
    /// / 手机也能开一轮）—— 回到空闲，不然键一直停在「发送」而 run 在跑。
    #[test]
    fn 已停止后新run出现回空闲() {
        let mut state = StopState::default();
        state.begin();
        state.on_receipt(Receipt::Ok);
        state.observe_evidence(ev(false, false));
        assert_eq!(state, StopState::Stopped);
        // 同一份快照重放（run 仍不在）—— 保持已停止，不来回抽。
        state.observe_evidence(ev(false, false));
        assert_eq!(state, StopState::Stopped);
        // 又出现 run：上一段收场，回到空闲（键就是「停止」）。
        state.observe_evidence(ev(true, false));
        assert_eq!(state, StopState::Idle);
        assert!(KeyView::of(state, true, true, None).label == "■ 停止");
    }

    /// Desk-A5 真机回归：**从没见过 run 的基线不能当「已停止」**。
    ///
    /// 订阅那帧快照是发送之前算的（`run = null`），老引擎轮内又不补快照 ——
    /// `run_live = false` 但 `run_seen = false`、也没有「发送之后的新快照」。
    /// 这不是离场证据，状态必须停在收尾中（等一次主动重连 / 引擎补帧）。
    #[test]
    fn 没见过run的旧基线不许写已停止() {
        let mut state = StopState::default();
        state.begin();
        state.on_receipt(Receipt::Ok);
        let stale = crate::session_state::StopEvidence {
            run_live: false,
            run_seen: false,
            snapshot_after_round: false,
            abort_requested: false,
        };
        state.observe_evidence(stale);
        assert_eq!(state, StopState::Settling, "基线太旧不是终态证据");
        // 发送之后收到过一帧新快照（引擎补帧 / 主动重连），run 仍不在 = 真离场。
        let fresh = crate::session_state::StopEvidence {
            snapshot_after_round: true,
            ..stale
        };
        state.observe_evidence(fresh);
        assert_eq!(state, StopState::Stopped);
    }

    /// 失败后 run 自然离场：冻结卡收掉（不能永远盖在屏幕上、挡住聊天）。
    #[test]
    fn 失败后run离场回空闲() {
        let mut state = StopState::default();
        state.begin();
        state.on_receipt(Receipt::Failed("502".into()));
        assert_eq!(state, StopState::Failed);
        // run 还在：失败态保留（卡片 + 重试有意义）。
        state.observe_evidence(ev(true, false));
        assert_eq!(state, StopState::Failed);
        // run 离场：没东西可停，回到空闲。
        state.observe_evidence(ev(false, false));
        assert_eq!(state, StopState::Idle);
    }
}
