//! 库维度（Desk#106）在 Desktop 侧的两小块**纯逻辑**：
//!
//! 1. [`scoped`]：当前库要不要显式 scoped。`default` 走旧别名（引擎把它绑默认库，
//!    逐字节等价）；能力门（Desk#107）落地前，老引擎没有 `/v1/databases/*`，
//!    默认库显式 scoped 只会 404 —— 而 404 长得像「库不存在」。
//! 2. [`StreamKey`]：一条 SSE 流的身份。原来只比 `i64`，切库回来同一条会话 id 会被
//!    `if stream_for == Some(id) { return }` 挡住，流永远不重连（探索 §9 风险 3）。
//!    身份必须是 `(db, id)`：**同库同 id 才不许重复起流**。
//!
//! 这两块都不碰 IO、不认业务字段 —— 目的就是能在 CI 里单测（本机不跑 Rust 编译）。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// 当前库要不要显式打 `/v1/databases/<db>/...`。
///
/// `None` = 旧别名（引擎绑 `default`）。这是**客户端显式状态**：`db` 来自
/// `Desktop.db`（Desk#105 起落进本地状态），不从响应里猜。
pub(crate) fn scoped(db: &str) -> Option<&str> {
    (db != crate::local_store::DEFAULT_DB).then_some(db)
}

/// 一条 SSE 流的身份：`(库, 会话)`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StreamKey {
    db: String,
    session: i64,
}

impl StreamKey {
    pub(crate) fn new(db: &str, session: i64) -> Self {
        Self {
            db: db.to_string(),
            session,
        }
    }

    /// 这条流是不是当前库的（未读「正在看的那条」只认本库）。
    pub(crate) fn in_db(&self, db: &str) -> bool {
        self.db == db
    }

    pub(crate) fn session(&self) -> i64 {
        self.session
    }
}

/// 一条读流任务的**取消令牌**（Desk#106）。
///
/// 切库 / 换会话时，光把 `stream_for` 置空不够：旧读流任务正阻塞在 `stream.next()` 上，
/// 要等静默上限（60s / 900s）才醒，这期间旧库的帧还在被消费、旧连接一直占着。
/// 拿一个令牌在 `tokio::select!` 里和读一起等，`cancel()` 一置就把旧任务立刻唤醒退场。
#[derive(Clone, Default)]
pub(crate) struct StreamCancel(Arc<AtomicBool>);

impl StreamCancel {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// 取消：幂等，可多次调。
    pub(crate) fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// 给 `tokio::select!` 用：取消即返回。只在读流任务里等，20ms 的轮询代价可忽略。
    pub(crate) async fn cancelled(&self) {
        while !self.is_cancelled() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
}

// ── scoped 客户端：把「六处同形的 `match db_scope::scoped(..)`」收成一处 ──
//
// `EngineClient` / `PinClient` / `StatsClient` / `TriggerClient` 的 `with_db` / `with_scope`
// 形状一致：`default` 走旧别名（不显式 scoped），别的库才显式打 `/v1/databases/<db>/*`。
// 用一个薄 trait 把这层分派收成一个函数，调用点只剩一行 `scoped_client(base, db)`。

/// 能按库派生的客户端。
pub(crate) trait ScopedClient: Sized {
    fn scoped_to(&self, db: &str) -> Self;
    fn unscoped(&self) -> Self;
}

macro_rules! impl_scoped_client {
    ($($ty:ty),* $(,)?) => {$(
        impl ScopedClient for $ty {
            fn scoped_to(&self, db: &str) -> Self {
                self.with_db(db)
            }
            fn unscoped(&self) -> Self {
                self.with_scope(None)
            }
        }
    )*};
}

impl_scoped_client!(
    nous_engine::EngineClient,
    nous_engine::PinClient,
    nous_engine::StatsClient,
    nous_engine::TriggerClient,
);

/// 按库把客户端切到 `db`：`default` 回旧别名（`unscoped`），别的库显式 scoped。
/// 口径唯一，所有调用点共用这一句。
pub(crate) fn scoped_client<C: ScopedClient>(base: C, db: &str) -> C {
    match scoped(db) {
        Some(name) => base.scoped_to(name),
        None => base.unscoped(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 默认库走旧别名：老引擎没有 scoped 路由，能力门（#107）落地前不许显式打。
    #[test]
    fn the_default_database_stays_on_the_alias_route() {
        assert_eq!(scoped(crate::local_store::DEFAULT_DB), None);
        assert_eq!(scoped("work"), Some("work"));
        assert_eq!(scoped("db-1"), Some("db-1"));
    }

    /// 同一条会话 id 在别的库是**另一条流**：切库必须断旧连新。
    /// 这条哨兵防「切回来同一 id 被 `stream_for == Some(id)` 挡住」。
    #[test]
    fn the_same_id_in_another_database_is_a_different_stream() {
        let a = StreamKey::new("default", 7);
        let b = StreamKey::new("work", 7);
        assert_ne!(a, b, "库变了就不算同一条流");
        assert!(a.in_db("default"));
        assert!(!a.in_db("work"));
        assert_eq!(a.session(), 7);
    }

    /// 同库同 id 才是同一条流：不重复起流（原语义保住）。
    #[test]
    fn the_same_database_and_session_is_the_same_stream() {
        assert_eq!(StreamKey::new("work", 7), StreamKey::new("work", 7));
        assert_ne!(StreamKey::new("work", 7), StreamKey::new("work", 8));
    }

    /// 切库 / 换会话要**立刻**停旧读流，不等它静默超时（60s / 900s）。
    ///
    /// 负向哨兵：把 `cancel.cancelled()` 从读循环的 `select!` 里拿掉，这条就会挂到 2s 超时
    /// （那个 sleep 是 1 小时，取消不叫醒它永远不返回）。
    #[tokio::test]
    async fn a_cancelled_stream_wakes_and_exits_immediately() {
        let cancel = StreamCancel::new();
        let c2 = cancel.clone();
        // 模拟读循环：没有取消就一直挂在一次「很久的读」上。
        let task = tokio::spawn(async move {
            tokio::select! {
                _ = c2.cancelled() => {
                    // 取消：立刻退场。
                }
                _ = tokio::time::sleep(std::time::Duration::from_secs(3600)) => {
                    // 没有取消的话会挂在这里。
                }
            }
        });
        assert!(!cancel.is_cancelled());
        cancel.cancel();
        let joined = tokio::time::timeout(std::time::Duration::from_secs(2), task).await;
        assert!(joined.is_ok(), "取消后读循环必须尽快退场，别等静默超时");
        assert!(joined.unwrap().is_ok(), "任务正常结束，不是 panic");
    }

    /// 取消是幂等的，且一份令牌被取消不会误伤另一份（别的库 / 会话的流）。
    #[test]
    fn cancelling_one_stream_does_not_cancel_another() {
        let a = StreamCancel::new();
        let b = StreamCancel::new();
        a.cancel();
        a.cancel();
        assert!(a.is_cancelled());
        assert!(!b.is_cancelled(), "另一个库 / 会话的流不受牵连");
        b.cancel();
        assert!(b.is_cancelled());
    }
}
