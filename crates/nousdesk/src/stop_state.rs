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
//! 五个状态（票面 Desk-A5 判据 1）：
//!
//! | 状态 | 含义 | 进入 |
//! |---|---|---|
//! | [`StopState::Idle`] | 可停止：没有停止在飞 | 初始 / 一轮新 send / 证据说 run 没了且没有在飞请求 |
//! | [`StopState::Requesting`] | 请求中：abort HTTP 在飞 | `begin` |
//! | [`StopState::Settling`] | abortRequested / 正在收尾：回执已到，等 durable 终态 | `on_receipt(Ok)` / 证据说任务带 `abortRequested` |
//! | [`StopState::Stopped`] | 已停止：durable 终态证据 | 证据说 `run` 不在场 |
//! | [`StopState::Failed`] | 停止失败（可重试） | `on_receipt(Err)` |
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
}

impl StopState {
    /// 用户点了停止。返回这次点击**有没有**新起一个停止过程（重复点击回 false）。
    ///
    /// Failed 期间的点击 = 重试（同一个停止过程再来一次，不新造语义）。
    pub fn begin(&mut self) -> bool {
        match self {
            // 已经在飞 / 已经在收尾 / 已经停了：再点是噪音，不重复发请求。
            StopState::Requesting | StopState::Settling | StopState::Stopped => false,
            StopState::Failed | StopState::Idle => {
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
    /// - `run_gone` = 快照说 `live.run` 不在场 —— 终态真相（A1 的 `run_settled`
    ///   同判据）；
    /// - `abort_requested` = 快照里有任务带 `abortRequested` —— 收尾中（重连 /
    ///   Desk 重启 / 引擎重启后恢复**同一个**停止过程，不新造语义）。
    pub fn observe_evidence(&mut self, run_gone: bool, abort_requested: bool) {
        match self {
            // 没在停止：run 没了就没事（新一轮自己说了算）；但快照带着
            // `abortRequested` 且 run 还在场 = Desk 重启 / 重连后恢复**同一个**
            // 停止过程（判据 6）—— 不新造语义，也不等用户再点一次。
            StopState::Idle => {
                if abort_requested && !run_gone {
                    *self = StopState::Settling;
                }
            }
            // 请求还在飞：证据先到（引擎很快）—— 按送达处理，继续等终态。
            StopState::Requesting => {
                if abort_requested {
                    *self = StopState::Settling;
                }
            }
            // 收尾中：run 没了 = 终态（判据 2：只有 durable task/submission 终态
            // 才结束停止态）。
            StopState::Settling => {
                if run_gone {
                    *self = StopState::Stopped;
                }
            }
            // 已停止 / 已失败：终态不再被证据改写。
            StopState::Stopped | StopState::Failed => {}
        }
    }

    /// 当前停止过程结束没有（UI 把按钮交回「发送」的判据之一）。
    ///
    /// 注意它**不**等于「回执到了」—— Settling 期间按钮仍要留着（正在收尾）。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "停止按钮状态渲染（demo/desk-a5-stop 定案后消费）")
    )]
    pub fn is_final(&self) -> bool {
        matches!(self, StopState::Stopped)
    }

    /// 输入区此刻该不该锁：停止在飞（Requesting / Settling）期间不许发新消息 ——
    /// 否则「停止还没完成就发下一条」会让队列语义说不清。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "Composer 发送门（demo/desk-a5-stop 定案后消费）")
    )]
    pub fn locks_input(&self) -> bool {
        matches!(self, StopState::Requesting | StopState::Settling)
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
        state.observe_evidence(true, false);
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
        state.observe_evidence(true, false);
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
        state.observe_evidence(true, false);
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
        state.observe_evidence(false, true);
        assert_eq!(state, StopState::Settling, "abortRequested 在场 = 还在收尾");
        // 引擎重启后 run 收场：终态。
        state.observe_evidence(true, false);
        assert_eq!(state, StopState::Stopped);

        // Desk 重启（状态从零开始）：快照直接带着证据 —— 同一个过程，不新造。
        let mut fresh = StopState::default();
        fresh.observe_evidence(false, true);
        assert_eq!(fresh, StopState::Settling, "重启后从快照恢复收尾中");
        fresh.observe_evidence(true, false);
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
            state.observe_evidence(false, true);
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
        state.observe_evidence(true, false);
        assert!(!state.locks_input(), "已停止解锁");
    }

    /// 没在停止时，**run 没了**的 evidence 不动状态（新一轮的 run 自己说了算；
    /// 停止态不复活）。`abortRequested` 的那一路走上面的恢复分支。
    #[test]
    fn run_gone_证据不动空闲态() {
        let mut state = StopState::default();
        state.observe_evidence(true, false);
        assert_eq!(state, StopState::Idle, "没有停止过程，run 没了也不造一个出来");
        state.observe_evidence(true, true);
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
}
