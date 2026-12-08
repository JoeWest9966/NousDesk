//! 静默幂等重试（Desk#61，demo 04-B）。
//!
//! **协议层保持哑**：`nous_engine::EngineClient::send_message` 一次调用就是一次 HTTP，
//! 循环不塞进去（否则 `Submission` 回执会被循环吞掉，发件箱 #59 的送达确认就没了来源）。
//! 该不该重发、退避多久、锚怎么生成、重试状态怎么被 UI 打断 —— 全在这一层：
//!
//! - 纯函数（[`backoff`] / [`should_retry`] / [`after_failure`] / [`anchor`]）单测钉死，不碰 GPUI；
//! - [`State`] 是 `Desktop` 的一个字段，只在 UI 线程读写；
//! - [`send_once`] 是「一次 `send_message` + 三分支」的唯一入口（`app.rs` 的两个循环共用）；
//! - 真正的循环在 `app.rs` 的 `spawn_send` / `outbox_pump` 里（需要 tokio 调用 + `cx.notify`）。
//!
//! 幂等靠引擎已有的 `requestId` 锚（`坑.md` 99）：重放同一个锚不会落第二条。
//! 所以一条消息的锚**只生成一次**，重试原样复用 —— 换了锚就是「再发一遍」。

use std::time::Duration;

use nous_engine::EngineError;

/// 同一个 `requestId` 最多重发几次（不含第一次）。退避：0.5s → 1s → 2s。
/// 合计 3.5 秒，短于看门狗最短的 8 秒「本轮没跑起来」，不会自己撞上另一条错误。
pub(crate) const MAX_RETRIES: u32 = 3;

/// 已经失败 `attempts_done` 次之后，再等多久才发下一次。`None` = 不再重试。
///
/// 数列照 demo 04-B 写：0.5s → 1s → 2s，第 4 次收手。
pub(crate) fn backoff(attempts_done: u32) -> Option<Duration> {
    match attempts_done {
        0 => Some(Duration::from_millis(500)),
        1 => Some(Duration::from_secs(1)),
        2 => Some(Duration::from_secs(2)),
        _ => None,
    }
}

/// 这一条错现在能不能重发：还有额度 **且** 错本身可重试（网络 / 5xx / 429）。
pub(crate) fn should_retry(err: &EngineError, attempts_done: u32) -> bool {
    attempts_done < MAX_RETRIES && backoff(attempts_done).is_some() && err.retryable()
}

/// 一次失败之后该干什么（Desk#61 的重试 × Desk#60 的发件箱，**唯一判定**）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AfterFailure {
    /// 还有额度、错也可重试：同一个锚等一会儿再发。
    Retry,
    /// 退避预算用完（网络错 / 5xx / 429）→ 进发件箱，等下一次连接跃迁再送。
    Queue,
    /// 请求本身错（4xx / 地址写错）：再试也是同一个答案，出红条。
    Fail,
}

/// 判据只有一条：**先走完退避预算，用完才入队**。
///
/// 网络错（`EngineError::Http`）也走满 0.5/1/2 秒三次 —— 以前「第一次就够不着引擎
/// 就直接入队」把 Desk#61 的「网络错重试」那半吃掉了（评审 2026-12-05）。人已经站在
/// 离线上的那种感受由状态区那一行说（`outbox::status_text`），不由「跳过退避」表达。
pub(crate) fn after_failure(err: &EngineError, attempts_done: u32) -> AfterFailure {
    if should_retry(err, attempts_done) {
        AfterFailure::Retry
    } else if err.retryable() {
        AfterFailure::Queue
    } else {
        AfterFailure::Fail
    }
}

/// 一次 `send_message` 的结局：**只有这三种**。
pub(crate) enum Outcome {
    /// 引擎收下了（正文走 SSE）。回执带 `submissionId` —— Desk-A5 起乐观气泡
    /// 凭这个 durable id 记账（abort 撤回排队输入时撤气泡，不靠正文匹配）。
    Delivered(nous_engine::types::Submission),
    /// 引擎回了一个错：网络错 / 5xx / 429 / 4xx 都在这里。
    Failed(EngineError),
    /// 任务没跑完（进程在退、runtime 停了、任务 panic）。**结果未知**：可能已经落进
    /// 引擎，也可能一个字都没发出去。**不许当成送达**（那是一句没发出去的话被记成
    /// 「已发送」），也不弹红条（没有证据说它失败）—— 见 `decisions.md` 那条不确定性。
    Unknown(String),
}

/// 一条补发该打到**哪个库**（Desk#106）。
///
/// 发件箱的决定是「发**所有**库」（`decisions.md`），所以每一条按自己入队时记下的
/// `db` 造一份客户端：`default` 走旧别名，其它库走 `/v1/databases/<db>/*`。
/// 幂等锚是 `(db, requestId)`：换库就是另一条消息，不能拿当前库的 client 一把梭。
pub(crate) fn outgoing_engine(
    base: &nous_engine::EngineClient,
    db: &str,
) -> nous_engine::EngineClient {
    match crate::db_scope::scoped(db) {
        Some(db) => base.with_db(db),
        None => base.with_scope(None),
    }
}

/// 发一次：`handle.spawn(engine.send_message(..)).await` + 三分支。
///
/// `spawn_send`（单条发送 + 重试）与 `outbox_pump`（发件箱按序补发）**共用这一份**：
/// 同一个锚原样传进去、同一份错误分类、同一份忙时策略（Desk-A4），两边不会各自漂。
pub(crate) async fn send_once(
    handle: tokio::runtime::Handle,
    engine: std::sync::Arc<nous_engine::EngineClient>,
    session: i64,
    text: String,
    anchor: String,
    when_busy: Option<String>,
    on_abort: Option<String>,
) -> Outcome {
    match handle
        .spawn(async move {
            engine
                .send_message(
                    session,
                    &text,
                    &anchor,
                    when_busy.as_deref(),
                    on_abort.as_deref(),
                )
                .await
        })
        .await
    {
        Ok(Ok(submission)) => Outcome::Delivered(submission),
        Ok(Err(e)) => Outcome::Failed(e),
        Err(e) => Outcome::Unknown(e.to_string()),
    }
}

/// 幂等锚：`desk-{nanos}-{pid}`（形状照 `editor.rs` 的写端点锚）。
///
/// `nanos` 来自 [`crate::local_store::unique_nanos`]（单调推过，同纳秒也不撞）——
/// 撞了就丢消息：引擎当重放直接回旧回执。
pub(crate) fn anchor() -> String {
    format!("desk-{}-{}", crate::local_store::unique_nanos(), std::process::id())
}

/// 重试状态（`Desktop` 的字段，只在 UI 线程读写）。
///
/// `token` 是这一轮的身份证：每次「新发一条 / 停止 / 换会话」都换一个，
/// 退避中的 tokio 任务拿着旧 token 回来一看对不上就**静默退场** ——
/// 跟 SSE 常连循环靠 `stream_for` 认身份是同一个套路。
#[derive(Debug, Default)]
pub(crate) struct State {
    token: u64,
    session: Option<i64>,
    /// 本轮已经开始第几次重试（0 = 还没重试过）。
    attempt: u32,
}

impl State {
    /// 开一轮（新发一条 / 重发一条）：换 token、清次数，返回新 token 交给发送任务。
    pub(crate) fn begin(&mut self, session: Option<i64>) -> u64 {
        self.token = self.token.wrapping_add(1);
        self.session = session;
        self.attempt = 0;
        self.token
    }

    /// 记一次「已决定重试」。`token` 对不上 = 这一轮已经作废，返回 false。
    pub(crate) fn note(&mut self, token: u64, attempt: u32) -> bool {
        if !self.alive(token) {
            return false;
        }
        self.attempt = attempt;
        true
    }

    /// 这一轮还能不能继续（用户没按停止、没换会话、没又发一条新的）。
    pub(crate) fn alive(&self, token: u64) -> bool {
        self.token == token && self.session.is_some()
    }

    /// 收摊：退避结束 / 送达 / 彻底失败 / 停止 / 换会话都走这里。
    /// 会话置 `None` 就等于「谁都别再回来写了」。
    pub(crate) fn idle(&mut self) {
        self.session = None;
        self.attempt = 0;
    }

    /// 已经重试到第几次。0 = 没在重试（UI 靠它决定画不画脉冲和「↻」）。
    pub(crate) fn attempt(&self) -> u32 {
        self.attempt
    }

    /// 「↻ 重试中」在不在场。
    pub(crate) fn active(&self) -> bool {
        self.session.is_some() && self.attempt > 0
    }

    /// 这一轮的**提交还在路上**（`begin` 之后、回执处理之前）。
    ///
    /// 跟 [`Self::active`] 分家：那是「↻ 重试中」（`attempt > 0`），这是「回执还没回来」。
    /// 秒回看门狗靠它分辨两件长得一模一样、处理却相反的事：
    /// - 订阅时就已经答完（没有在路上提交）→ 2 秒就可以判「本轮已收场」；
    /// - 我们刚发出去、引擎已经在答题（回执晚到）→ **不许**判收场，
    ///   否则刚画好的回答会被清掉、界面停在「生成中」（坑 243）。
    pub(crate) fn in_flight(&self) -> bool {
        self.session.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Desk#106：每条补发按**条目自己的库**路由。`default` 回到旧别名，
    /// 别的库拿 scoped 客户端；`(db, requestId)` 才是一对完整的幂等锚。
    #[test]
    fn outbox_items_are_routed_to_the_database_they_were_queued_in() {
        let base = nous_engine::EngineClient::with_token(
            "http://192.0.2.7:4789",
            std::time::Duration::from_secs(1),
            None,
        )
        .expect("不发请求");
        assert_eq!(base.db_id(), None);
        let default_item = outgoing_engine(&base, crate::local_store::DEFAULT_DB);
        assert_eq!(default_item.db_id(), None, "默认库走旧别名，不显式 scoped");
        let work_item = outgoing_engine(&base, "work");
        assert_eq!(work_item.db_id(), Some("work"));
        // 从当前库的客户端出发也一样：目标库由条目决定，不由眼前这个客户端决定。
        let from_work = base.with_db("work");
        assert_eq!(
            outgoing_engine(&from_work, "default").db_id(),
            None,
            "别的库里的条目不能跟着当前库发出去"
        );
        assert_eq!(outgoing_engine(&from_work, "db-2").db_id(), Some("db-2"));
    }

    fn engine(status: u16) -> EngineError {
        EngineError::Engine {
            status,
            message: String::new(),
            body: None,
        }
    }

    /// 退避数列就是票面那一行：0.5s → 1s → 2s，第 4 次收手。
    #[test]
    fn backoff_is_half_a_second_then_doubling_then_stop() {
        assert_eq!(
            (0..MAX_RETRIES).map(|i| backoff(i).unwrap()).collect::<Vec<_>>(),
            vec![
                Duration::from_millis(500),
                Duration::from_secs(1),
                Duration::from_secs(2),
            ]
        );
        assert_eq!(backoff(MAX_RETRIES), None, "3 次之后必须收手");
        assert_eq!(backoff(9), None);
    }

    /// 该不该重试：可重试的错 × 还有额度；4xx 一次都不重试。
    #[test]
    fn only_retryable_errors_within_budget_are_retried() {
        for status in [500, 502, 503, 504, 429] {
            assert!(should_retry(&engine(status), 0), "{status} 该重试");
            assert!(should_retry(&engine(status), MAX_RETRIES - 1), "{status} 第 3 次还能试");
            assert!(
                !should_retry(&engine(status), MAX_RETRIES),
                "{status} 用完了 3 次就该出红条"
            );
        }
        for status in [200, 400, 401, 404, 409, 422] {
            assert!(!should_retry(&engine(status), 0), "{status} 一次都不该重试");
        }
    }

    /// 评审 2026-12-05（#61 的网络错那半）：**网络错也先走完退避预算**，
    /// 预算用完才入队。以前「第一次就够不着引擎 → 直接入队」把这条吃掉了。
    /// 5xx / 429 同理：先重试，用完再入队；4xx 一次都不重试，直接红条。
    #[test]
    fn engine_status_errors_retry_before_they_queue() {
        for status in [500, 502, 503, 504, 429] {
            for done in 0..MAX_RETRIES {
                assert_eq!(
                    after_failure(&engine(status), done),
                    AfterFailure::Retry,
                    "{status} 第 {done} 次之后还该退避重试"
                );
            }
            assert_eq!(
                after_failure(&engine(status), MAX_RETRIES),
                AfterFailure::Queue,
                "{status} 退避用完了才入队"
            );
        }
        for status in [400, 401, 404, 409, 422] {
            assert_eq!(
                after_failure(&engine(status), 0),
                AfterFailure::Fail,
                "{status} 直接红条"
            );
        }
    }

    /// **网络错**（`EngineError::Http`）也走同一条判据：先三次退避，用完才入队。
    ///
    /// `reqwest::Error` 没有公开构造函数，所以朝一个没人听的端口真发一次请求
    /// （`127.0.0.1:1` 立刻 `Connection refused`，不碰外网）。这条是评审
    /// 2026-12-05 点名的「网络错那半被 #60 吃掉」的哨兵。
    #[tokio::test]
    async fn an_http_error_retries_first_and_queues_only_after_the_budget() {
        let client = nous_engine::EngineClient::new(
            "http://127.0.0.1:1",
            std::time::Duration::from_secs(2),
        )
        .expect("客户端建得起来");
        let err = client
            .send_message(1, "喂", "desk-1-1", None, None)
            .await
            .expect_err("没人听的端口必须报网络错");
        assert!(matches!(err, EngineError::Http(_)), "该是网络错，实际 {err:?}");
        for done in 0..MAX_RETRIES {
            assert_eq!(
                after_failure(&err, done),
                AfterFailure::Retry,
                "网络错第 {done} 次之后还该退避重试"
            );
        }
        assert_eq!(
            after_failure(&err, MAX_RETRIES),
            AfterFailure::Queue,
            "退避预算用完了才入队"
        );
    }

    /// 同一毫秒（更狠：同一微秒）里连开两条，锚也必须不同 ——
    /// 撞锚 = 引擎当重放，第二条消息直接丢。
    #[test]
    fn anchors_are_unique_even_back_to_back() {
        let seen: std::collections::HashSet<String> = (0..2000).map(|_| anchor()).collect();
        assert_eq!(seen.len(), 2000, "锚撞了：{seen:?}");
    }

    /// 锚的形状照 `editor.rs`：`desk-{nanos}-{pid}`，三段、数字、本进程。
    #[test]
    fn anchor_shape_is_desk_nanos_pid() {
        let a = anchor();
        let parts: Vec<&str> = a.split('-').collect();
        assert_eq!(parts.len(), 3, "形状不对：{a}");
        assert_eq!(parts[0], "desk");
        parts[1].parse::<u64>().expect("nanos 该是数字");
        assert_eq!(parts[2], std::process::id().to_string());
    }

    /// token 就是「这一轮还算不算数」：换一轮 / 停了 / 换了会话之后，
    /// 退避中的旧任务回来看必须是 false（否则它会把红条写到别人身上）。
    #[test]
    fn a_stale_token_can_no_longer_touch_the_round() {
        let mut st = State::default();
        let first = st.begin(Some(7));
        assert!(st.alive(first));
        assert!(!st.active(), "刚发出去还没重试过，不该画「↻」");
        assert!(st.in_flight(), "提交在路上：回执还没回来");

        assert!(st.note(first, 1), "第一次退避该记得住");
        assert!(st.active(), "重试中要画「↻」");
        assert_eq!(st.attempt(), 1);

        // 又发了一条（或换了会话）：旧 token 立刻作废。
        let second = st.begin(Some(8));
        assert!(!st.alive(first), "旧任务必须自己退场");
        assert!(!st.note(first, 2), "旧任务不许改新一轮的次数");
        assert!(!st.active());
        assert!(st.alive(second));

        // 用户按停止 / 换会话：idle 之后谁都不算数（token 不变也认）。
        st.idle();
        assert!(!st.alive(second));
        assert!(!st.active());
        assert!(!st.in_flight(), "回执处理完 / 收摊之后就没有在路上的提交了");
    }
}
