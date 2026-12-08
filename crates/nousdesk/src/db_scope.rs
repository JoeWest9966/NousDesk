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
}
