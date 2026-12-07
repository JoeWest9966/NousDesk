//! 未读缓存的**库维度包装**（Desk#105）。
//!
//! 未读的真相在引擎：`GET /v1/unread` 回一张 `Unread(HashMap<String, UnreadState>)`
//! 平铺表（`nous_engine::types`），客户端只是抄下来画红点。**协议是哑的**：`Unread`
//! 那种引擎类型不能改（不能把一个 `db` 字段塞进 `UnreadState`，那是协议形状）。
//!
//! 但不同库的会话 id 会重复（每库 root=1、自己的 next_id），一张全局 `Unread` 装两个库
//! 的同 id 会话一定会串。所以这里在 Desktop 侧包一层：**库 id → 引擎原样的 `Unread`**。
//! 一个库一份 map，`(dbId, id)` 查，谁也不碰谁。
//!
//! 边界：**不落盘**（未读是引擎真相，本地不持久化，重启重拉就是），**不自己加减水位**
//! （照抄引擎回执，见 `Unread::apply`）。这里只是把「哪个库的 map」分开存。

use std::collections::HashMap;

use nous_engine::types::{ReadReceipt, Unread, UnreadState};

/// 库 id → 那个库的未读表（引擎 `Unread` 原样）。
#[derive(Clone, Debug, Default)]
pub(crate) struct UnreadByDb {
    dbs: HashMap<String, Unread>,
}

impl UnreadByDb {
    /// 某库某会话的未读状态（引擎 `UnreadState`）。没有这个库 / 这条会话 → `None`。
    pub(crate) fn of(&self, db: &str, id: i64) -> Option<&UnreadState> {
        self.dbs.get(db).and_then(|u| u.of(id))
    }

    /// 某库某会话的未读条数。没在表里的算 0（引擎说「覆盖所有会话」，别在上面押命）。
    pub(crate) fn count(&self, db: &str, id: i64) -> u64 {
        self.of(db, id).map(|s| s.unread).unwrap_or(0)
    }

    /// 轮询拿回某库的整张表，换掉旧的。返回**内容有没有变** —— 只有变了才 `cx.notify()`。
    pub(crate) fn replace(&mut self, db: &str, next: Unread) -> bool {
        match self.dbs.get(db) {
            Some(old) if *old == next => false,
            _ => {
                self.dbs.insert(db.to_string(), next);
                true
            }
        }
    }

    /// 把 `POST /v1/read/:id` 的回执落进**那个库**的表里（照抄引擎给的数，不自己减）。
    pub(crate) fn apply(&mut self, db: &str, r: &ReadReceipt) {
        self.dbs.entry(db.to_string()).or_default().apply(r);
    }
}

#[cfg(test)]
mod tests {
    use super::UnreadByDb;
    use nous_engine::types::{ReadReceipt, Unread, UnreadState};
    use std::collections::HashMap;

    fn unread(pairs: &[(i64, u64)]) -> Unread {
        Unread(
            pairs
                .iter()
                .map(|(id, n)| {
                    (
                        id.to_string(),
                        UnreadState {
                            unread: *n,
                            read_at: None,
                            extra: HashMap::new(),
                        },
                    )
                })
                .collect(),
        )
    }

    /// 两库同 id 会话：一个库多少未读，另一个库照样是它自己的数，互不串。
    #[test]
    fn 两库同id未读不串() {
        let mut cache = UnreadByDb::default();
        cache.replace("default", unread(&[(5, 3)]));
        cache.replace("work", unread(&[(5, 9)]));
        assert_eq!(cache.count("default", 5), 3);
        assert_eq!(cache.count("work", 5), 9);
        // 只在一个库里出现的会话，另一个库回 0，不会继承过来。
        cache.replace("work", unread(&[(5, 9), (7, 2)]));
        assert_eq!(cache.count("default", 7), 0);
        assert_eq!(cache.count("work", 7), 2);
    }

    /// `replace` 只有内容变了才回 true（否则每 3 秒轮询都会白白重画一次）。
    #[test]
    fn 内容没变不通知() {
        let mut cache = UnreadByDb::default();
        assert!(cache.replace("default", unread(&[(1, 2)])), "第一次写入算变了");
        assert!(!cache.replace("default", unread(&[(1, 2)])), "一样的内容不算变");
        assert!(cache.replace("default", unread(&[(1, 3)])), "未读涨了算变");
        // 换另一个库不影响第一个库。
        assert!(cache.replace("work", unread(&[(1, 2)])));
        assert_eq!(cache.count("default", 1), 3);
    }

    /// 标已读回执只落到指定库的那张表。
    #[test]
    fn 已读回执按库落() {
        let mut cache = UnreadByDb::default();
        cache.replace("default", unread(&[(1, 4)]));
        cache.replace("work", unread(&[(1, 4)]));
        cache.apply(
            "default",
            &ReadReceipt {
                id: 1,
                read_at: Some(1_700_000_000_000),
                unread: 0,
                extra: HashMap::new(),
            },
        );
        assert_eq!(cache.count("default", 1), 0, "默认库标已读了");
        assert_eq!(cache.count("work", 1), 4, "工作库不受影响");
    }
}
