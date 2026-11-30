//! 静默幂等重试（Desk#61，demo 04-B）。
//!
//! **协议层保持哑**：`nous_engine::EngineClient::send_message` 一次调用就是一次 HTTP，
//! 循环不塞进去（否则 `Submission` 回执会被循环吞掉，发件箱 #59 的送达确认就没了来源）。
//! 该不该重发、退避多久、锚怎么生成、重试状态怎么被 UI 打断 —— 全在这一层：
//!
//! - 纯函数（[`backoff`] / [`should_retry`] / [`anchor`]）单测钉死，不碰 GPUI；
//! - [`State`] 是 `Desktop` 的一个字段，只在 UI 线程读写；
//! - 真正的循环在 `app.rs` 的 `spawn_send` 里（需要 tokio 调用 + `cx.notify`）。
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

/// 幂等锚：`desk-{nanos}-{pid}`（形状照 `editor.rs` 的写端点锚）。
///
/// `nanos` 是单调推过的：同一纳秒里连调两次（时钟精度不够 / 并发）就把上一次 +1，
/// 所以**两次调用给出的一定不同** —— 用毫秒时间戳 + 正文长度那种会撞（撞了就丢消息，
/// 引擎当成重放直接回旧回执）。
pub(crate) fn anchor() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static LAST: AtomicU64 = AtomicU64::new(0);
    let mut n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    loop {
        let prev = LAST.load(Ordering::Relaxed);
        if n <= prev {
            n = prev + 1;
        }
        match LAST.compare_exchange_weak(prev, n, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(_) => continue,
        }
    }
    format!("desk-{n}-{}", std::process::id())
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}
